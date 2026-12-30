//! MP4 edits are local and use fixed staging names. Keep the original download
//! resumable until the edited file has passed validation and been published.
use super::{Tools, capture, capture_with};
use crate::{
    model::{Live, Status},
    quality::{self, Quality},
    work,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::Command,
    time::timeout,
};

mod captions;

pub(super) const NO_SUBTITLE: &str =
    "The selected subtitle track is unavailable. Check the available subtitles and try again.";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    pub automatic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
}

impl Options {
    pub fn validate(&self, selection: Option<&str>) -> Result<()> {
        ensure!(
            matches!(
                selection.map(quality::parse_quality).transpose()?,
                Some(Quality::Best | Quality::Height(_))
            ),
            "Choose MP4 video to trim or embed subtitles"
        );
        if let Some(code) = &self.subtitle {
            ensure!(quality::subtitle_code(code), "Choose one subtitle language");
        } else {
            ensure!(!self.automatic, "Choose an automatic subtitle language");
            ensure!(self.trimming(), "Choose a trim range or subtitle track");
        }
        let start = self.start_ms.unwrap_or_default();
        ensure!(
            self.end_ms.is_none_or(|end| end > start),
            "The end time must be after the start time"
        );
        // Keep times within the representable range of FFmpeg's microseconds.
        ensure!(
            self.end_ms.unwrap_or(start) <= i64::MAX as u64 / 1000,
            "Invalid trim time"
        );
        Ok(())
    }

    fn trimming(&self) -> bool {
        self.start_ms.unwrap_or_default() > 0 || self.end_ms.is_some()
    }

    pub(super) fn configure(&self, cmd: &mut Command, folder: &Path) -> Result<()> {
        let Some(code) = self.subtitle.as_deref() else {
            return Ok(());
        };
        // A previous attempt may have stopped after downloading a track.
        // Require fresh confirmation from this run before using it.
        for ext in ["vtt", "srt"] {
            clear(&folder.join(format!("captions.{code}.{ext}")))?;
            clear(&folder.join(format!("captions.{code}.{ext}.part")))?;
        }
        if self.automatic {
            cmd.args(["--write-auto-subs", "--no-write-subs"]);
        } else {
            cmd.args(["--write-subs", "--no-write-auto-subs"]);
        }
        cmd.args([
            "--sub-langs",
            code,
            "--sub-format",
            "vtt/srt",
            "--output",
            "subtitle:captions.%(ext)s",
            "--print",
            // A hyphen inside the field path is parsed as subtraction by
            // yt-dlp. Read the single selected extension without the key.
            "before_dl:RILL_SUBFORMAT:%(requested_subtitles.:.ext)j",
        ]);
        Ok(())
    }
}

/// A cancelled edit can leave an incomplete output. Only replace an ordinary
/// staging file. FFmpeg is also run with -n so it cannot overwrite a new file.
fn clear(path: &Path) -> Result<()> {
    if work::regular(path)? {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn timestamp(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

// A second, local pass must not add to the network byte counters. FFmpeg
// reports the output timestamp in microseconds, including for a nonzero cut.
async fn edit_progress(
    stdout: impl AsyncRead + Unpin,
    live: &Live,
    action: &str,
    duration_ms: u64,
) -> std::io::Result<()> {
    let mut output = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let n = (&mut output).take(4096).read_line(&mut line).await?;
        if n == 0 {
            return Ok(());
        }
        if n == 4096 {
            return Err(std::io::Error::other("Unexpected video progress output"));
        }
        if let Some(us) = line
            .trim_end()
            .strip_prefix("out_time_us=")
            .and_then(|s| s.parse::<u64>().ok())
        {
            let percent = (us / (duration_ms * 10)).min(99);
            live.update(|job| job.note = Some(format!("{action} · {percent}%")));
        }
    }
}

struct Movie {
    duration: u64,
    width: u64,
    height: u64,
    fps: f64,
    high_depth: bool,
    audio: bool,
    subtitles: bool,
}

impl Movie {
    fn range(&self, options: &Options) -> Result<(u64, u64)> {
        let start = options.start_ms.unwrap_or_default();
        let mut end = options.end_ms.unwrap_or(self.duration);
        // The quality dialog rounds durations up to a whole second. Accept
        // that endpoint only, then trim and align cues to the real file end.
        if end > self.duration && end - self.duration < 1000 && end.is_multiple_of(1000) {
            end = self.duration;
        }
        ensure!(
            start < end && end <= self.duration,
            "Choose a trim range within the video"
        );
        Ok((start, end))
    }

    fn encoder(&self, cmd: &mut Command) {
        // Trimming by stream copy can start on an earlier keyframe. Decode
        // from the nearest keyframe and encode only the requested interval.
        cmd.args([
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
        ]);
        if self.high_depth || self.width.max(self.height) > 4096 {
            let format = if self.high_depth {
                "yuv420p10le"
            } else {
                "yuv420p"
            };
            cmd.args([
                "-c:v",
                "libsvtav1",
                "-preset",
                "10",
                "-crf",
                "21",
                "-pix_fmt",
                format,
            ]);
        } else {
            let pixels_per_second = (self.width * self.height) as f64 * self.fps;
            let bitrate = (pixels_per_second * 0.16).clamp(500_000.0, 100_000_000.0);
            cmd.args([
                "-c:v",
                if cfg!(windows) {
                    "libopenh264"
                } else {
                    "libx264"
                },
                "-profile:v",
                "high",
                "-pix_fmt",
                "yuv420p",
                "-b:v",
            ])
            .arg((bitrate as u64).to_string());
        }
    }
}

impl Tools {
    fn local(&self, program: &str, folder: &Path) -> Command {
        let mut cmd = self.helper(program);
        cmd.current_dir(folder)
            .args(["-hide_banner", "-v", "error"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    async fn movie(&self, path: &Path) -> Result<Movie> {
        ensure!(
            work::regular(path)? && path.metadata()?.len() > 0,
            "Missing video file"
        );
        let mut cmd = self.local(
            "ffprobe.exe",
            path.parent().context("Missing movie folder")?,
        );
        cmd.args([
            "-protocol_whitelist", "file", "-f", "mov", "-show_entries",
            "format=duration:stream=codec_type,codec_name,width,height,duration,avg_frame_rate,nb_frames,pix_fmt",
            "-of", "json",
        ]).arg(path);
        let output = timeout(Duration::from_secs(30), capture(&mut cmd))
            .await
            .context("The video check timed out")?
            .context("Could not read this MP4 video")?;
        let info: serde_json::Value = serde_json::from_slice(&output)?;
        let streams = info["streams"].as_array().context("Missing MP4 streams")?;
        let video = streams
            .iter()
            .find(|s| s["codec_type"] == "video")
            .context("The file has no video track")?;
        let dimension = |field: &str| video[field].as_u64().filter(|n| (1..=16384).contains(n));
        let duration = [&video["duration"], &info["format"]["duration"]]
            .iter()
            .filter_map(|s| s.as_str()?.parse::<f64>().ok())
            .find(|d| d.is_finite() && *d > 0.0 && *d <= (i64::MAX / 1_000_000) as f64)
            .context("Could not determine the video duration")?;
        let fps = video["avg_frame_rate"]
            .as_str()
            .and_then(|s| s.split_once('/'))
            .and_then(|(n, d)| Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok()?))
            .filter(|f| (0.1..=240.0).contains(f))
            .unwrap_or(30.0);
        Ok(Movie {
            duration: (duration * 1000.0).ceil() as u64,
            width: dimension("width").context("Invalid video width")?,
            height: dimension("height").context("Invalid video height")?,
            fps,
            high_depth: video["pix_fmt"]
                .as_str()
                .is_some_and(|s| s.contains("10") || s.contains("12")),
            audio: streams.iter().any(|s| s["codec_type"] == "audio"),
            subtitles: streams.iter().any(|s| {
                s["codec_type"] == "subtitle"
                    && s["codec_name"] == "mov_text"
                    && s["nb_frames"]
                        .as_str()
                        .is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0))
            }),
        })
    }

    pub(super) async fn edit(
        &self,
        input: &Path,
        options: &Options,
        sub_format: Option<&str>,
        live: &Live,
    ) -> Result<PathBuf> {
        ensure!(
            input.file_name().is_some_and(|f| f == "asset.mp4"),
            "MP4 video is required for edits"
        );
        let folder = input.parent().context("Missing edit folder")?;
        let action = match (options.trimming(), options.subtitle.is_some()) {
            (true, true) => "Trimming video and embedding subtitles",
            (true, false) => "Trimming video",
            _ => "Embedding subtitles",
        };
        live.update(|job| {
            job.status = Status::Verifying;
            job.connections = 0;
            job.speed = 0;
            job.eta = None;
            job.note = Some(action.into());
        });
        let source = self.movie(input).await?;
        let (start, end) = source.range(options)?;
        let out = folder.join("edited.mp4");
        clear(&out)?;
        let mut cmd = self.local("ffmpeg.exe", folder);
        cmd.args([
            "-nostdin",
            "-n",
            "-stats_period",
            "1",
            "-progress",
            "pipe:1",
        ]);
        if start > 0 {
            cmd.arg("-ss").arg(timestamp(start));
        }
        cmd.args(["-protocol_whitelist", "file", "-f", "mov", "-i"])
            .arg(input);
        if let Some(code) = options.subtitle.as_deref() {
            let captions = self
                .align_subtitles(folder, code, sub_format, start, end)
                .await?;
            cmd.args(["-protocol_whitelist", "file", "-f", "srt", "-i"])
                .arg(captions);
        }
        cmd.args(["-map", "0:v:0", "-map", "0:a:0?"]);
        if let Some(code) = options.subtitle.as_deref() {
            cmd.args(["-map", "1:s:0", "-c:s", "mov_text", "-metadata:s:s:0"])
                .arg(format!("handler_name={code}"));
        }
        if options.trimming() {
            cmd.args(["-map_metadata", "-1", "-map_chapters", "-1", "-t"])
                .arg(timestamp(end - start));
            source.encoder(&mut cmd);
        } else {
            cmd.args(["-c:v", "copy", "-c:a", "copy"]);
        }
        cmd.args(["-movflags", "+faststart"]).arg(&out);
        let limit = Duration::from_secs(180 + (end - start) / 50);
        let edit = capture_with(&mut cmd, |stdout| {
            edit_progress(stdout, live, action, end - start)
        });
        timeout(limit, edit)
            .await
            .context("The video edit timed out. Try a shorter clip.")?
            .context("Could not create the edited MP4. Check free space and try again.")?;
        live.update(|job| job.note = Some("Checking the edited video".into()));
        let result = self.movie(&out).await?;
        ensure!(
            !source.audio || result.audio,
            "The edited video is missing its audio track"
        );
        ensure!(
            options.subtitle.is_none() || result.subtitles,
            "The subtitles could not be embedded"
        );
        let tolerance = (1500.0 / source.fps).ceil().max(80.0) as u64;
        ensure!(
            result.duration.abs_diff(end - start) <= tolerance,
            "The edited video duration did not match the requested range"
        );
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Add, Job, Settings};
    use std::fs;

    #[test]
    fn trim_range_accepts_only_the_displayed_rounded_end() -> Result<()> {
        let movie = Movie {
            duration: 211_600,
            width: 320,
            height: 180,
            fps: 30.0,
            high_depth: false,
            audio: true,
            subtitles: false,
        };
        let options = |start_ms, end_ms| Options {
            start_ms: Some(start_ms),
            end_ms: Some(end_ms),
            ..Options::default()
        };
        assert_eq!(movie.range(&options(1, 211_599))?, (1, 211_599));
        assert_eq!(movie.range(&options(1, 211_600))?, (1, 211_600));
        assert_eq!(movie.range(&options(1, 212_000))?, (1, 211_600));
        for end in [211_601, 212_001, 213_000, u64::MAX] {
            assert!(movie.range(&options(1, end)).is_err());
        }
        for start in [211_600, 211_999, 212_000] {
            assert!(movie.range(&options(start, 212_000)).is_err());
        }
        let whole = Movie {
            duration: 211_000,
            ..movie
        };
        assert!(whole.range(&options(1, 212_000)).is_err());
        Ok(())
    }

    #[test]
    fn media_options_are_strict_and_survive_queue_storage() -> Result<()> {
        let options = Options {
            subtitle: Some("en-orig".into()),
            automatic: true,
            start_ms: Some(200),
            end_ms: Some(1600),
        };
        options.validate(Some("height:720"))?;
        for choice in [None, Some("audio"), Some("gif"), Some("height:0")] {
            assert!(options.validate(choice).is_err());
        }
        for bad in [
            r#"{}"#,
            r#"{"end_ms":0}"#,
            r#"{"start_ms":0}"#,
            r#"{"start_ms":50,"end_ms":50}"#,
            r#"{"start_ms":50,"end_ms":5}"#,
            r#"{"start_ms":18446744073709551615}"#,
            r#"{"automatic":true,"start_ms":10}"#,
            r#"{"subtitle":"all"}"#,
            r#"{"subtitle":"../en"}"#,
            r#"{"subtitle":"en.*"}"#,
        ] {
            assert!(
                serde_json::from_str::<Options>(bad)?
                    .validate(Some("best"))
                    .is_err(),
                "{bad}"
            );
        }
        for bad in [
            r#"{"start_ms":-10}"#,
            r#"{"start_ms":1.5}"#,
            r#"{"output":"../out"}"#,
        ] {
            assert!(serde_json::from_str::<Options>(bad).is_err());
        }
        let settings = Settings::default();
        let mut request = Add {
            urls: "https://example.org/a.mp4".into(),
            media: Some(options.clone()),
            ..Default::default()
        };
        assert!(request.clone().prepare(&settings).is_err());
        request.urls = "https://www.youtube.com/playlist?list=PL123".into();
        assert!(request.clone().prepare(&settings).is_err());
        request.urls = "https://youtu.be/abCD12_34-x".into();
        let job = request.prepare(&settings)?.remove(0);
        let mut saved: Job = serde_json::from_slice(&serde_json::to_vec(&job)?)?;
        saved.validate_saved()?;
        assert_eq!(saved.media, Some(options));
        saved.quality = Some("audio".into());
        assert!(saved.validate_saved().is_err());
        Ok(())
    }

    #[test]
    fn stale_output_cleanup_rejects_hard_links() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let keep = folder.path().join("keep");
        let output = folder.path().join("edited.mp4");
        fs::write(&keep, b"keep")?;
        fs::hard_link(&keep, &output)?;
        assert!(clear(&output).is_err());
        assert_eq!(fs::read(&keep)?, b"keep");
        Ok(())
    }

    #[tokio::test]
    async fn local_progress_leaves_network_counters_intact() -> Result<()> {
        let mut job = Add {
            urls: "https://youtu.be/abCD12_34-x".into(),
            ..Default::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        job.done = 123;
        job.total = Some(456);
        let live = Live::new(job);
        let progress = b"out_time_us=N/A\nout_time_us=760000\nprogress=continue\n";
        edit_progress(progress.as_slice(), &live, "Trimming", 2000).await?;
        let state = live.get();
        assert_eq!(state.note.as_deref(), Some("Trimming · 38%"));
        assert_eq!((state.done, state.total), (123, Some(456)));
        assert!(
            edit_progress([b'x'; 4096].as_slice(), &live, "Trimming", 1000)
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Run via tests/media.py with local manual and automatic subtitle tracks"]
    async fn local_media_fixture_caption_choices() -> Result<()> {
        let base = std::env::var("RILL_FIXTURE_MEDIA_URL")?;
        ensure!(
            base.starts_with("http://127.0.0.1:"),
            "Expected local fixture"
        );
        let tools = Tools::required()?;
        tools.verify().await?;
        let temp = tempfile::tempdir()?;
        // HLS has no automatic-caption flag. Supply an entirely local
        // extractor result in this test to exercise both options for one code.
        let fixture = serde_json::json!({
            "_type":"video", "id":"abc00000000", "title":"Fixture",
            "extractor":"generic", "extractor_key":"Generic", "webpage_url":base,
            "formats":[{"format_id":"1", "ext":"mp4", "height":180, "url":base}],
            "subtitles":{"en-US":[{"url":base.replace("variants.m3u8", "cues.vtt"),"ext":"vtt"}]},
            "automatic_captions":{"en-US":[{"url":base.replace("variants.m3u8", "auto.vtt"),"ext":"vtt"}]}
        });
        fs::write(
            temp.path().join("fixture.json"),
            serde_json::to_vec(&fixture)?,
        )?;
        for automatic in [false, true] {
            let options = Options {
                subtitle: Some("en-US".into()),
                automatic,
                ..Default::default()
            };
            let mut cmd = tools.extractor();
            cmd.current_dir(temp.path()).args([
                "--no-simulate",
                "--skip-download",
                "--output",
                "asset.%(ext)s",
            ]);
            options.configure(&mut cmd, temp.path())?;
            cmd.args(["--load-info-json", "fixture.json"]);
            let output = String::from_utf8(capture(&mut cmd).await?)?;
            assert!(output.contains(r#"RILL_SUBFORMAT:["vtt"]"#));
            let text = fs::read_to_string(temp.path().join("captions.en-US.vtt"))?;
            assert_eq!(text.contains("Automatic cue"), automatic);
            assert_eq!(text.contains("First cue"), !automatic);
            let normalized = tools
                .align_subtitles(temp.path(), "en-US", Some("vtt"), 0, 2000)
                .await?;
            let srt = fs::read_to_string(normalized)?;
            assert_eq!(srt.contains("Automatic cue sample"), automatic);
            assert_eq!(srt.contains("Second row"), automatic);
            assert_eq!(srt.contains("First cue"), !automatic);
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Run via tests/media.py with local HLS, WebVTT and the bundled tools"]
    async fn local_media_fixture_edits() -> Result<()> {
        let base = std::env::var("RILL_FIXTURE_MEDIA_URL")?;
        ensure!(
            base.starts_with("http://127.0.0.1:"),
            "Expected local fixture"
        );
        let url = base.replace("variants.m3u8", "captioned.m3u8");
        let tools = Tools::required()?;
        let info = tools.metadata(&url).await?;
        assert_eq!(info.subtitles.len(), 1);
        assert_eq!(info.subtitles[0].code, "en-US");
        assert!(!info.subtitles[0].automatic);
        let settings = Settings::default();
        let make = |path: &Path, source: &str, options: Options| -> Result<Job> {
            let mut job = Add {
                urls: base.replace("variants.m3u8", source),
                folder: Some(path.to_owned()),
                ..Default::default()
            }
            .prepare(&settings)?
            .remove(0);
            job.quality = Some("best".into());
            job.media = Some(options);
            work::prepare(&job)?;
            Ok(job)
        };
        let captions = Options {
            subtitle: Some("en-US".into()),
            ..Default::default()
        };
        let cut = Options {
            start_ms: Some(500),
            end_ms: Some(1500),
            ..Default::default()
        };
        for (source, options, expected) in [
            ("captioned.m3u8", captions.clone(), 2000),
            (
                "captioned.m3u8",
                Options {
                    subtitle: captions.subtitle.clone(),
                    ..cut.clone()
                },
                1000,
            ),
            ("silent.m3u8", cut.clone(), 1000),
            (
                "silent.m3u8",
                Options {
                    end_ms: Some(2000),
                    ..cut
                },
                // A 500ms start through the rounded end of a 1600ms video.
                1100,
            ),
        ] {
            let folder = tempfile::tempdir()?;
            let job = make(folder.path(), source, options.clone())?;
            let live = Live::new(job.clone());
            fs::write(job.temp().join("edited.mp4"), b"incomplete")?;
            let (path, name) = tools.extract(&job, &live, &settings).await?;
            assert_eq!(live.get().status, Status::Verifying);
            assert_eq!(path, job.temp().join("edited.mp4"));
            let result = tools.movie(&path).await?;
            assert!(
                result.duration.abs_diff(expected) <= 70,
                "Duration {}ms",
                result.duration
            );
            assert_eq!(result.audio, source != "silent.m3u8");
            assert_eq!(result.subtitles, options.subtitle.is_some());
            if result.subtitles {
                let mut read = tools.local("ffmpeg.exe", &job.temp());
                read.args(["-nostdin", "-copyts", "-i"])
                    .arg(&path)
                    .args(["-map", "0:s:0", "-c:s", "srt", "-f", "srt", "pipe:1"]);
                let cues = String::from_utf8(capture(&mut read).await?)?;
                assert!(
                    cues.contains("First cue") && cues.contains("Final cue"),
                    "{cues}"
                );
                if options.trimming() {
                    assert!(cues.contains("00:00:00,000 --> 00:00:00,300"), "{cues}");
                    assert!(cues.contains("00:00:00,600 --> 00:00:01,000"), "{cues}");
                } else {
                    assert!(cues.contains("00:00:00,200 --> 00:00:00,800"), "{cues}");
                }
            }
            let outside = Options {
                start_ms: Some(3000),
                ..Default::default()
            };
            assert!(
                tools
                    .edit(&job.temp().join("asset.mp4"), &outside, None, &live)
                    .await
                    .is_err()
            );
            let record = work::publish(&job, &path, &name, None)?;
            work::cleanup(&job)?;
            assert_eq!(fs::read_dir(folder.path())?.count(), 1);
            assert!(folder.path().join(record.name).is_file());
            println!("Verified {source} {options:?} in one published MP4");
        }
        for options in [
            Options {
                automatic: true,
                ..captions.clone()
            },
            Options {
                subtitle: Some("es".into()),
                ..Default::default()
            },
        ] {
            let folder = tempfile::tempdir()?;
            let job = make(folder.path(), "captioned.m3u8", options.clone())?;
            let stale = job
                .temp()
                .join(format!("captions.{}.vtt", options.subtitle.unwrap()));
            fs::write(&stale, b"old captions")?;
            let error = tools
                .extract(&job, &Live::new(job.clone()), &settings)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("subtitle"), "{error:#}");
            assert!(!stale.exists());
            assert!(!job.temp().join("edited.mp4").exists());
        }
        Ok(())
    }
}
