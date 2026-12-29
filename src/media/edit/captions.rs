use super::{NO_SUBTITLE, Tools, capture, clear, work};
use anyhow::{Context, Result, ensure};
use std::{
    fmt::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

const MAX_TRACK_BYTES: u64 = 16 * 1024 * 1024;

async fn stage(path: &Path, text: &str) -> Result<()> {
    clear(path)?;
    let mut file = tokio::fs::File::create_new(path).await?;
    file.write_all(text.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

// Some rolling WebVTT tracks reserve an empty first row before the first
// word. FFmpeg treats that row as the end of a cue and can stop parsing the
// whole file. Remove just these leading blank rows and preserve cue breaks.
fn normalize_vtt(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut pending = None;
    for line in input.lines() {
        if line.split_once(" --> ").is_some_and(|(time, _)| {
            time.contains(':')
                && time
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))
        }) {
            pending = Some(line);
            continue;
        }
        if let Some(timing) = pending {
            if line.trim().is_empty() {
                continue;
            }
            output.push_str(timing);
            output.push('\n');
            pending = None;
        }
        output.push_str(line);
        output.push('\n');
    }
    output
}

impl Tools {
    pub(super) async fn align_subtitles(
        &self,
        folder: &Path,
        code: &str,
        format: Option<&str>,
        start: u64,
        end: u64,
    ) -> Result<PathBuf> {
        let (ext, decoder) = match format {
            Some("vtt") => ("vtt", "webvtt"),
            Some("srt") => ("srt", "srt"),
            _ => anyhow::bail!(NO_SUBTITLE),
        };
        let mut path = folder.join(format!("captions.{code}.{ext}"));
        ensure!(
            work::regular(&path)? && path.metadata()?.len() > 0,
            NO_SUBTITLE
        );
        ensure!(
            path.metadata()?.len() <= MAX_TRACK_BYTES,
            "The subtitle track is too large"
        );
        if ext == "vtt" {
            let mut raw = String::new();
            tokio::fs::File::open(&path)
                .await?
                .take(MAX_TRACK_BYTES + 1)
                .read_to_string(&mut raw)
                .await
                .context("Invalid WebVTT subtitles")?;
            ensure!(
                raw.len() as u64 <= MAX_TRACK_BYTES,
                "The subtitle track is too large"
            );
            path = folder.join("normalized.vtt");
            stage(&path, &normalize_vtt(&raw)).await?;
        }
        // Constrain the decoder and keep the actual first cue timestamp. The
        // helper normalizes both source formats to UTF-8 SRT in memory.
        let mut cmd = self.local("ffmpeg.exe", folder);
        cmd.args([
            "-nostdin",
            "-copyts",
            "-protocol_whitelist",
            "file",
            "-f",
            decoder,
            "-i",
        ])
        .arg(&path)
        .args(["-map", "0:s:0", "-c:s", "srt", "-f", "srt", "pipe:1"]);
        let data = timeout(Duration::from_secs(60), capture(&mut cmd))
            .await
            .context("Subtitle processing timed out")?
            .context("Could not read this subtitle track")?;
        let text = align(std::str::from_utf8(&data)?, start, end)?;
        let aligned = folder.join("aligned.srt");
        stage(&aligned, &text).await?;
        Ok(aligned)
    }
}

fn parse_time(s: &str) -> Option<u64> {
    let (h, rest) = s.split_once(':')?;
    let (m, rest) = rest.split_once(':')?;
    let (s, ms) = rest.split_once(',')?;
    let h: u64 = h.parse().ok()?;
    let m: u64 = m.parse().ok()?;
    let s: u64 = s.parse().ok()?;
    let ms: u64 = ms.parse().ok()?;
    if m >= 60 || s >= 60 || ms >= 1000 {
        return None;
    }
    h.checked_mul(3_600_000)?
        .checked_add(m * 60_000 + s * 1000 + ms)
}

fn time(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Seeking a subtitle stream discards cues already on screen at the start
/// and can leave the last cue extending the MP4 beyond the selected end.
fn align(srt: &str, start: u64, end: u64) -> Result<String> {
    const INVALID: &str = "Could not read the subtitle timing";
    let normalized = srt.replace("\r\n", "\n");
    let mut out = String::new();
    let mut index = 0;
    for block in normalized.split("\n\n").filter(|s| !s.trim().is_empty()) {
        let mut lines = block.trim().splitn(3, '\n');
        let _number = lines.next();
        let (from, to) = lines
            .next()
            .and_then(|s| s.split_once(" --> "))
            .context(INVALID)?;
        let text = lines.next().unwrap_or_default();
        let from = parse_time(from).context(INVALID)?.max(start);
        let to = parse_time(to).context(INVALID)?.min(end);
        if from < to && !text.trim().is_empty() {
            index += 1;
            writeln!(
                out,
                "{index}\n{} --> {}\n{text}\n",
                time(from - start),
                time(to - start)
            )?;
        }
    }
    ensure!(
        index > 0,
        "There are no subtitles in the selected range. Choose a different range or track."
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_both_ends_without_losing_multiline_or_non_latin_text() -> Result<()> {
        let srt = "1\r\n00:00:00,000 --> 00:00:01,000\r\nGone\r\n\r\n\
                   2\r\n00:00:01,000 --> 00:00:02,000\r\nשלום\r\nHello\r\n\r\n\
                   3\r\n00:00:03,000 --> 00:00:05,000\r\nLast\r\n\r\n";
        assert_eq!(
            align(srt, 1500, 4000)?,
            "1\n00:00:00,000 --> 00:00:00,500\nשלום\nHello\n\n2\n00:00:01,500 --> 00:00:02,500\nLast\n\n"
        );
        assert!(align(srt, 2000, 3000).is_err());
        assert!(align("not a caption", 1000, 3000).is_err());
        assert_eq!(parse_time(&time(360_000_999)), Some(360_000_999));
        assert!(parse_time("99999999999999999:00:00,000").is_none());
        Ok(())
    }

    #[test]
    fn webvtt_preserves_breaks_and_removes_empty_leading_rows() {
        let input = "WEBVTT\r\n\r\n00:00.200 --> 00:01.000 align:start\r\n \r\nA\r\nB\r\n\r\n\
                     00:01.000 --> 00:02.000\r\nC\r\n\r\n";
        assert_eq!(
            normalize_vtt(input),
            "WEBVTT\n\n00:00.200 --> 00:01.000 align:start\nA\nB\n\n00:01.000 --> 00:02.000\nC\n\n"
        );
    }
}
