//! Public media. Discovery is read-only. Each transfer owns one item and all
//! of its helper output stays in the private staging directory.
use crate::{
    child::JobChild,
    model::{Job, Live, Settings, Status},
    names,
    quality::{self, Quality},
    work,
};
use anyhow::{Context, Result, ensure};
use std::io;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::Command,
    time::timeout,
};

mod edit;
#[cfg(windows)]
mod integrity;
mod playlist;
pub mod session;
#[cfg(unix)]
mod system;
pub use edit::Options;
pub use playlist::Playlist;

const MAX_GIF_SECONDS: f64 = 120.0;
const GIF_TOO_LONG: &str =
    "Animated GIFs support clips up to 2 minutes. Choose a video format for this link.";

/// Fields drop in declaration order, including when a timeout or pause drops
/// the future. Stop the whole helper tree before removing its unpacked files.
struct MediaRun {
    process: JobChild,
    _scratch: Scratch,
}

struct Scratch {
    // The pin drops before TempDir removes the empty parent.
    _pin: std::fs::File,
    _root: tempfile::TempDir,
    path: PathBuf,
}

impl Scratch {
    fn new() -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let root = builder.prefix("rill-media-").rand_bytes(12).tempdir()?;
        #[cfg(unix)]
        let pin = crate::unix_fs::pin_directory(root.path())?;
        #[cfg(windows)]
        let pin = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            // Deny delete sharing while the child knows the path and while we
            // retry cleanup. The private root cannot be renamed or replaced.
            let pin = std::fs::File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(root.path())?;
            let meta = pin.metadata()?;
            ensure!(
                meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "Invalid media helper folder"
            );
            pin
        };
        let path = root.path().join("tmp");
        std::fs::create_dir(&path)?;
        Ok(Self {
            _pin: pin,
            _root: root,
            path,
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        if crate::unix_fs::check_path(self._root.path(), &self._pin).is_err() {
            self._root.disable_cleanup(true);
            return;
        }
        // Windows can report zero active processes just before releasing a
        // loaded DLL. Retry sharing violations on this one owned directory.
        // The standard library's Windows removal opens links without following
        // reparse points.
        let _ = crate::storage::retry_lock(|| std::fs::remove_dir_all(&self.path));
    }
}

impl MediaRun {
    fn spawn(cmd: &mut Command) -> Result<Self> {
        // Keep Python's single-file launcher and its descendants out of the
        // resumable staging folder. Only this invocation inherits these paths.
        let scratch =
            Scratch::new().context("Cannot create a temporary folder for the media helper")?;
        for key in ["TMP", "TEMP", "TMPDIR"] {
            cmd.env(key, &scratch.path);
        }
        Ok(Self {
            process: JobChild::spawn(cmd)?,
            _scratch: scratch,
        })
    }
}

#[derive(Clone)]
pub struct Tools {
    root: PathBuf,
    #[cfg(unix)]
    programs: system::Programs,
}
impl Tools {
    #[cfg(windows)]
    pub fn find() -> Option<Self> {
        let root = std::env::current_exe().ok()?.with_file_name("media");
        #[cfg(debug_assertions)]
        let root = if !root.exists() {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".tools/media")
        } else {
            root
        };
        integrity::present(&root).then_some(Self { root })
    }
    #[cfg(unix)]
    pub fn find() -> Option<Self> {
        let programs = system::Programs::find()?;
        let root = programs.path("ffmpeg.exe").parent()?.to_path_buf();
        Some(Self { root, programs })
    }
    pub fn required() -> Result<Self> {
        Self::find().context(MISSING_TOOLS)
    }

    async fn verify(&self) -> Result<()> {
        #[cfg(windows)]
        return integrity::verify(&self.root).await;
        #[cfg(unix)]
        return self.programs.verify();
    }

    fn program(&self, name: &str) -> PathBuf {
        #[cfg(windows)]
        return self.root.join(name);
        #[cfg(unix)]
        return self.programs.path(name).to_owned();
    }

    fn helper(&self, name: &str) -> Command {
        let mut cmd = Command::new(self.program(name));
        // Only use known tool locations. MediaRun assigns a private temp
        // directory. Drop unrelated application variables before launch.
        cmd.env_clear().env("DENO_NO_UPDATE_CHECK", "1");
        #[cfg(windows)]
        cmd.env("PATH", &self.root);
        #[cfg(unix)]
        {
            cmd.env(
                "PATH",
                "/opt/homebrew/bin:/usr/local/bin:/opt/local/bin:/usr/bin:/bin",
            )
            .env("LANG", "en_US.UTF-8")
            .env("PYTHONUTF8", "1")
            .env("PYTHONNOUSERSITE", "1");
            if let Some(home) = dirs::home_dir() {
                cmd.env("HOME", home);
            }
        }
        for key in [
            "SystemRoot",
            "WINDIR",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "NO_PROXY",
            "ALL_PROXY",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    }
    fn base_extractor(&self) -> Command {
        #[cfg(windows)]
        let deno = Some(self.root.join("deno.exe"));
        #[cfg(unix)]
        let deno = self.programs.deno.clone();
        let mut cmd = self.helper("yt-dlp.exe");
        cmd.current_dir(&self.root).args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-cache-dir",
            "--no-remote-components",
            "--no-js-runtimes",
        ]);
        if let Some(path) = deno {
            let mut runtime = OsString::from("deno:");
            runtime.push(path);
            cmd.arg("--js-runtimes").arg(runtime);
        }
        cmd.arg("--ffmpeg-location")
            .arg(&self.root)
            .args([
                "--encoding",
                "utf-8",
                "--no-warnings",
                "--no-color",
                "--socket-timeout",
                "20",
                "--windows-filenames",
                "--no-mtime",
                "--no-write-info-json",
                "--no-write-thumbnail",
                "--quiet",
                "--match-filters",
                "!is_live",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
    fn extractor(&self) -> Command {
        let mut cmd = self.base_extractor();
        cmd.args(["--no-playlist", "--playlist-items", "1"]);
        cmd
    }
    /// Add the opt-in YouTube sign-in before the URL arguments. Keep the
    /// returned guard until the helper exits. Dropping it deletes the file.
    fn sign_in(cmd: &mut Command, url: &str) -> Option<session::Jar> {
        let jar = session::Jar::for_url(url)?;
        cmd.arg("--cookies").arg(&jar.path);
        Some(jar)
    }
    pub async fn inspect(&self, url: &str) -> Result<quality::Metadata> {
        ensure!(
            quality::supported(url),
            "Choose a public YouTube video or X post"
        );
        self.metadata(url).await
    }
    async fn metadata(&self, url: &str) -> Result<quality::Metadata> {
        self.verify().await?;
        let mut cmd = self.extractor();
        let _jar = Self::sign_in(&mut cmd, url);
        cmd.args([
            "--dump-single-json",
            "--skip-download",
            "--retries",
            "1",
            "--extractor-retries",
            "1",
            "--",
            url,
        ]);
        let bytes = timeout(Duration::from_secs(50), capture(&mut cmd))
            .await
            .context(INSPECTION_TIMEOUT)??;
        quality::metadata(std::str::from_utf8(&bytes).context("Unreadable video details")?)
    }

    pub async fn download(
        &self,
        job: &Job,
        live: &Live,
        settings: &Settings,
    ) -> Result<(PathBuf, String)> {
        ensure!(
            quality::supported(&job.url),
            "Choose a public YouTube video or X post"
        );
        self.extract(job, live, settings).await
    }
    async fn extract(
        &self,
        job: &Job,
        live: &Live,
        settings: &Settings,
    ) -> Result<(PathBuf, String)> {
        let q = quality::parse_quality(job.quality.as_deref().unwrap_or("best"))?;
        if let Some(options) = &job.media {
            options.validate(job.quality.as_deref())?;
        }
        self.verify().await?;
        let folder = job.temp();
        let mut cmd = self.extractor();
        let _jar = Self::sign_in(&mut cmd, &job.url);
        cmd.current_dir(&folder)
            .args([
                "--no-simulate",
                "--continue",
                "--abort-on-unavailable-fragments",
                "--newline",
                "--progress",
            ])
            .args(["--progress-delta", "0.25"])
            .arg("--progress-template")
            .arg(concat!(
                "download:RILL_BYTES:%(progress.total_bytes|0)s %(progress.downloaded_bytes|0)s ",
                "%(progress.total_bytes,progress.total_bytes_estimate|0)s ",
                "%(info.format_id|source)j"
            ))
            .args(["--print", "before_dl:RILL_HEIGHT:%(height|0)s"])
            .args(["--print", "before_dl:RILL_DURATION:%(duration|0)s"])
            .args(["--print", "before_dl:RILL_TITLE:%(title)j"])
            .args(["--print", "after_move:RILL_FILE:%(filepath)j"])
            .args(["--output", "asset.%(ext)s"])
            .arg("--format")
            .arg(q.selector())
            .arg("--retries")
            .arg(settings.retries.to_string())
            .arg("--fragment-retries")
            .arg(settings.retries.to_string());
        fragment_limits(&mut cmd, settings);
        if let Some(options) = &job.media {
            options.configure(&mut cmd, &folder)?;
        }
        match q {
            Quality::Gif => {}
            Quality::Audio => {
                cmd.args([
                    "--extract-audio",
                    "--audio-format",
                    "m4a",
                    "--audio-quality",
                    "0",
                ]);
            }
            _ => {
                cmd.args(["--merge-output-format", "mp4", "--remux-video", "mp4"]);
            }
        }
        cmd.args(["--", &job.url]);
        let mut run = MediaRun::spawn(&mut cmd)?;
        let child = &mut run.process.child;
        let stdout = child.stdout.take().context("Cannot read media progress")?;
        let stderr = child
            .stderr
            .take()
            .context("Cannot read extractor diagnostics")?;
        let mut title = String::new();
        let mut result = None;
        let mut sub_format = None;
        let mut progress = TrackProgress::default();
        let mut last_space_check = None::<std::time::Instant>;
        let read = async {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                let n = (&mut reader).take(128 * 1024).read_line(&mut line).await?;
                if n == 0 {
                    break;
                }
                if n >= 128 * 1024 {
                    return Err(io::Error::other("Media helper output exceeded its limit"));
                }
                let line = line.trim_end();
                if let Some(raw) = line.strip_prefix("RILL_TITLE:") {
                    title = serde_json::from_str::<String>(raw).unwrap_or_default();
                    live.update(|j| {
                        j.status = Status::Downloading;
                        j.resumable = true;
                        j.connections = 1;
                        if !j.custom_name && !title.is_empty() {
                            j.set_name(output_name(&title, suggested_ext(q)));
                        }
                    });
                } else if let Some(raw) = line.strip_prefix("RILL_HEIGHT:") {
                    live.update(|j| j.media_height = raw.parse().ok().filter(|&h| h > 0));
                } else if let Some(raw) = line.strip_prefix("RILL_DURATION:") {
                    if q == Quality::Gif && raw.parse::<f64>().is_ok_and(|s| s > MAX_GIF_SECONDS) {
                        return Err(io::Error::other(GIF_TOO_LONG));
                    }
                } else if let Some(raw) = line.strip_prefix("RILL_FILE:") {
                    result = serde_json::from_str::<String>(raw).ok();
                } else if let Some(raw) = line.strip_prefix("RILL_SUBFORMAT:") {
                    let ext = serde_json::from_str::<[String; 1]>(raw)
                        .ok()
                        .map(|[ext]| ext);
                    if !matches!(ext.as_deref(), Some("vtt" | "srt")) {
                        return Err(io::Error::other(edit::NO_SUBTITLE));
                    }
                    sub_format = ext;
                } else if let Some(raw) = line.strip_prefix("RILL_BYTES:") {
                    let Some((exact, raw)) = raw.split_once(' ') else {
                        continue;
                    };
                    if last_space_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                        let remaining = track_remaining(exact, raw);
                        if remaining > 0
                            && crate::destination::free_space(&folder)
                                .is_some_and(|n| n < remaining)
                        {
                            return Err(io::Error::other(DISK_FULL));
                        }
                        last_space_check = Some(std::time::Instant::now());
                    }
                    let (done, total) = progress.update(raw);
                    live.update(|j| {
                        j.status = Status::Downloading;
                        j.done = done;
                        j.total = total.map(|t| t.max(done));
                    });
                }
            }
            Ok::<(), std::io::Error>(())
        };
        let (_, diagnostic, status) =
            tokio::try_join!(read, read_limited(stderr, 1024 * 1024, true), child.wait())?;
        drop(run);
        if !status.success() {
            return Err(helper_error(&diagnostic));
        }
        let raw = result
            .context("No downloadable file was returned. Choose a public, non-live video.")?;
        let path = PathBuf::from(raw);
        let basename = path
            .file_name()
            .context("The media tool returned an invalid output name")?;
        let path = folder.join(basename);
        ensure!(
            path.file_stem().is_some_and(|s| s == "asset") && work::regular(&path)?,
            "The media tool produced no file"
        );
        let path = if let Some(options) = &job.media {
            self.edit(&path, options, sub_format.as_deref(), live)
                .await?
        } else if q == Quality::Gif {
            live.update(|j| {
                j.status = Status::Verifying;
                j.note = Some("Creating an animated GIF".into());
                j.connections = 0;
            });
            timeout(Duration::from_secs(300), self.gif(&path))
                .await
                .context("GIF conversion took too long. Try a shorter video.")??
        } else {
            path
        };
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .context("The output format is missing")?;
        ensure!(
            matches!(
                ext,
                "mp4"
                    | "m4a"
                    | "gif"
                    | "webm"
                    | "mkv"
                    | "mov"
                    | "opus"
                    | "ogg"
                    | "mp3"
                    | "aac"
                    | "flac"
            ),
            "Unexpected media format"
        );
        let stem = if job.custom_name || title.is_empty() {
            Path::new(&job.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Clip")
        } else {
            &title
        };
        let name = output_name(stem, ext);
        Ok((path, name))
    }

    // Two passes bound the memory needed for a full-clip color palette.
    async fn gif(&self, input: &Path) -> Result<PathBuf> {
        let root = input.parent().context("Missing GIF folder")?;
        let out = root.join("converted.gif");
        let mut probe = self.helper("ffprobe.exe");
        probe
            .current_dir(root)
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file,pipe",
                "-show_entries",
                "format=duration",
                "-of",
                "csv=p=0",
            ])
            .arg(input)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let info = capture(&mut probe).await?;
        let seconds = std::str::from_utf8(&info)?
            .trim()
            .parse::<f64>()
            .context("Could not determine the clip duration for GIF conversion")?;
        let filter = gif_filter(seconds)?;
        let palette = root.join("palette.png");
        for first in [true, false] {
            let mut cmd = self.helper("ffmpeg.exe");
            cmd.current_dir(root)
                .args([
                    "-nostdin",
                    "-hide_banner",
                    "-v",
                    "error",
                    "-y",
                    "-protocol_whitelist",
                    "file,pipe",
                    "-i",
                ])
                .arg(input);
            if first {
                cmd.args([
                    "-vf",
                    &format!("{filter},palettegen=stats_mode=diff"),
                    "-frames:v",
                    "1",
                    "-update",
                    "1",
                ])
                .arg(&palette);
            } else {
                cmd.arg("-i")
                    .arg(&palette)
                    .arg("-lavfi")
                    .arg(format!(
                        "[0:v]{filter}[v];[v][1:v]paletteuse=dither=sierra2_4a:diff_mode=rectangle"
                    ))
                    .args(["-loop", "0", "-an"])
                    .arg(&out);
            }
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            capture(&mut cmd)
                .await
                .context("Could not convert this clip to an animated GIF")?;
        }
        ensure!(work::regular(&out)?, "GIF creation failed");
        Ok(out)
    }
}

fn fragment_limits(cmd: &mut Command, settings: &Settings) {
    // Each concurrent fragment may consume the full yt-dlp rate allowance.
    let workers = if settings.limit > 0 {
        cmd.arg("--limit-rate").arg(settings.limit.to_string());
        1
    } else {
        settings.connections
    };
    cmd.arg("--concurrent-fragments").arg(workers.to_string());
}

fn gif_filter(seconds: f64) -> Result<String> {
    ensure!(
        seconds.is_finite() && seconds > 0.0,
        "Could not determine the clip duration for GIF conversion"
    );
    ensure!(seconds <= MAX_GIF_SECONDS, GIF_TOO_LONG);
    // Use the same timing and dimensions for palette generation and rendering.
    let (side, fps) = if seconds <= 15.0 {
        (720, 15)
    } else if seconds <= 45.0 {
        (540, 12)
    } else {
        (420, 10)
    };
    Ok(format!(
        "fps={fps},scale=w='min({side},iw)':h='min({side},ih)':\
         force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos"
    ))
}

fn suggested_ext(q: Quality) -> &'static str {
    match q {
        Quality::Audio => "m4a",
        Quality::Gif => "gif",
        _ => "mp4",
    }
}
fn output_name(stem: &str, ext: &str) -> String {
    let stem = names::sanitize(&stem.replace(['/', '\\'], " - "));
    names::sanitize(&format!("{stem}.{ext}"))
}
async fn capture(cmd: &mut Command) -> Result<Vec<u8>> {
    capture_with(cmd, |stdout| read_limited(stdout, 32 * 1024 * 1024, false)).await
}

async fn capture_with<T, F>(
    cmd: &mut Command,
    read: impl FnOnce(tokio::process::ChildStdout) -> F,
) -> Result<T>
where
    F: std::future::Future<Output = io::Result<T>>,
{
    let mut run = MediaRun::spawn(cmd)?;
    let child = &mut run.process.child;
    let stdout = child.stdout.take().context("Missing helper output")?;
    let stderr = child
        .stderr
        .take()
        .context("Missing helper diagnostic stream")?;
    let (data, diag, status) = tokio::try_join!(
        read(stdout),
        read_limited(stderr, 1024 * 1024, true),
        child.wait()
    )?;
    if !status.success() {
        return Err(helper_error(&diag));
    }
    Ok(data)
}

// Keep draining diagnostics so a noisy process cannot deadlock on a full
// pipe. Oversized metadata is invalid, so return immediately and drop the job.
async fn read_limited(
    mut stream: impl AsyncRead + Unpin,
    max: usize,
    diagnostic: bool,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    (&mut stream)
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > max {
        if !diagnostic {
            return Err(io::Error::other("Media details exceeded the size limit"));
        }
        bytes.truncate(max);
        tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
    }
    Ok(bytes)
}

// A fragment estimate is suitable for display only. Check known sizes for the
// current track, excluding bytes already on disk, including resumed data.
fn track_remaining(exact: &str, progress: &str) -> u64 {
    let Some(done) = progress
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return 0;
    };
    exact
        .parse::<u64>()
        .unwrap_or_default()
        .saturating_sub(done)
}

#[derive(Default)]
struct TrackProgress(std::collections::BTreeMap<String, (u64, Option<u64>)>);
impl TrackProgress {
    fn update(&mut self, line: &str) -> (u64, Option<u64>) {
        let mut fields = line.splitn(3, ' ');
        let number =
            |s: Option<&str>| s.and_then(|x| x.parse::<f64>().ok()).unwrap_or_default() as u64;
        let done = number(fields.next());
        let total = number(fields.next());
        let id = fields.next().unwrap_or("source");
        self.0.insert(
            id.to_owned(),
            (done, (total > 0).then_some(total.max(done))),
        );
        self.0.values().fold((0, Some(0)), |(count, size), (n, t)| {
            (
                count.saturating_add(*n),
                size.zip(*t).map(|(a, b)| a.saturating_add(b)),
            )
        })
    }
}
/// Only these fixed messages and codes may leave the native host on inspection failure.
#[derive(Debug, Clone, Copy)]
pub struct MediaFailure {
    pub code: &'static str,
    message: &'static str,
}

impl std::fmt::Display for MediaFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}
impl std::error::Error for MediaFailure {}

const VERIFY: &str = "The site requires sign-in or verification. For YouTube, turn on “Use my YouTube sign-in” in the Rill browser extension, then send the video again.";
const BOT_CHECK: &str = "YouTube requested a bot check. Turn on “Use my YouTube sign-in” in the Rill browser extension, then send the video again from YouTube.";
const REFUSED: &str = "The site refused the media request. Try again later.";
const UNAVAILABLE: &str = "This video is unavailable or the post has no accessible video.";
const FORMAT: &str = "That format is unavailable. Check qualities or try Best available.";
const NETWORK: &str = "Could not reach this media. Check the link and network, then retry.";
const DISK_FULL: &str = "Not enough disk space for this media file";
const PROTECTED: &str = "Protected media is unavailable";
const GENERIC: &str = "Could not save this video. Check that the post has public media and the media tools are current.";
const INSPECTION_TIMEOUT: &str = "The site took too long to list formats";
#[cfg(windows)]
const MISSING_TOOLS: &str =
    "Media tools are missing. Keep Rill with the media folder from the full package.";
#[cfg(unix)]
const MISSING_TOOLS: &str =
    "Install a current yt-dlp and FFmpeg (including ffprobe). Add Deno for YouTube.";

// A saved error can contain arbitrary paths, URLs and chained diagnostics.
// Only match complete, known messages. Never classify queue data as helper stderr.
const REASONS: &[(&str, &str)] = &[
    (BOT_CHECK, "media-verification"),
    (VERIFY, "media-signin"),
    // Messages saved in the queue by Rill 0.7.1.
    (
        "YouTube requested a bot check. Rill doesn’t use your browser sign-in. Try again later or use YouTube’s own download option if available.",
        "media-verification",
    ),
    (
        "The site requires sign-in or verification. Rill only downloads publicly accessible media and doesn’t use your browser sign-in.",
        "media-signin",
    ),
    (
        "The site requires sign-in or verification. Rill only downloads publicly accessible media.",
        "media-signin",
    ),
    (REFUSED, "media-refused"),
    (UNAVAILABLE, "media-unavailable"),
    ("No video in this post", "media-unavailable"),
    (FORMAT, "media-format"),
    (NETWORK, "media-network"),
    (INSPECTION_TIMEOUT, "media-network"),
    (DISK_FULL, "media-disk"),
    (PROTECTED, "media-protected"),
    (MISSING_TOOLS, "media-tools"),
    (GENERIC, "media-error"),
];

pub fn failure_code(message: &str) -> Option<&'static str> {
    MediaFailure::lookup(message).map(|reason| reason.code)
}

pub fn known_failure_code(code: &str) -> bool {
    REASONS.iter().any(|&(_, known)| known == code)
}

impl MediaFailure {
    fn lookup(text: &str) -> Option<Self> {
        REASONS
            .iter()
            .find_map(|&(message, code)| (message == text).then_some(Self { code, message }))
    }

    fn sanitized(text: &str) -> Self {
        Self::lookup(text).unwrap_or(Self {
            code: "media-error",
            message: GENERIC,
        })
    }

    /// Return a fixed reason for the browser even for metadata, I/O or timeout
    /// errors that didn't originate from a helper's diagnostic stream.
    pub fn for_inspection(err: &anyhow::Error) -> Self {
        if let Some(reason) = err.downcast_ref::<Self>() {
            return *reason;
        }
        Self::sanitized(&err.to_string())
    }
}

fn helper_error(diag: &[u8]) -> anyhow::Error {
    MediaFailure::sanitized(failure(diag)).into()
}

fn failure(diag: &[u8]) -> &'static str {
    let output = String::from_utf8_lossy(diag).to_ascii_lowercase();
    // The helper can print a title, a numeric video ID and cookie advice
    // before it reports the actual failure. Prefer its last error line.
    let msg = output
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("error:"))
        .unwrap_or(&output);
    if msg.contains("no space left")
        || msg.contains("not enough space")
        || msg.contains("disk full")
    {
        return DISK_FULL;
    }
    if msg.contains("[youtube") && msg.contains("sign in to confirm") && msg.contains("not a bot") {
        return BOT_CHECK;
    }
    if msg.contains("sign in")
        || msg.contains("login required")
        || msg.contains("requires login")
        || msg.contains("log in to")
        || msg.contains("private video")
        || msg.contains("use --cookies")
        || msg.contains("cookies are required")
    {
        VERIFY
    } else if msg
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "drm" | "protected"))
    {
        PROTECTED
    } else if msg.contains("requested format") || msg.contains("no video formats") {
        FORMAT
    } else if msg.contains("video is unavailable")
        || msg.contains("video unavailable")
        || msg.contains("no video could be found")
        || msg.contains("not available") && msg.contains("tweet")
    {
        UNAVAILABLE
    } else if [
        "http error 403",
        "http error 429",
        "http 403",
        "http 429",
        "403 forbidden",
        "429 too many requests",
        "access is blocked",
    ]
    .iter()
    .any(|pattern| msg.contains(pattern))
    {
        REFUSED
    } else if msg.contains("unable to download")
        || msg.contains("network")
        || msg.contains("timed out")
        || msg.contains("connection refused")
        || msg.contains("connection reset")
        || msg.contains("failed to resolve")
    {
        NETWORK
    } else {
        GENERIC
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn limited_media_uses_one_fragment_worker() {
        let flags = |limit| {
            let settings = Settings {
                connections: 7,
                limit,
                ..Settings::default()
            };
            let mut cmd = Command::new("yt-dlp.exe");
            fragment_limits(&mut cmd, &settings);
            cmd.as_std()
                .get_args()
                .map(OsString::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(flags(0), ["--concurrent-fragments", "7"]);
        assert_eq!(
            flags(65536),
            ["--limit-rate", "65536", "--concurrent-fragments", "1"]
        );
    }

    #[test]
    fn gif_filter_caps_both_axes_and_frame_rate_at_duration_boundaries() -> Result<()> {
        for (seconds, side, fps) in [
            (0.1, 720, 15),
            (15.0, 720, 15),
            (15.001, 540, 12),
            (45.0, 540, 12),
            (45.001, 420, 10),
            (120.0, 420, 10),
        ] {
            let filter = gif_filter(seconds)?;
            assert!(filter.starts_with(&format!(
                "fps={fps},scale=w='min({side},iw)':h='min({side},ih)':force_original_aspect_ratio=decrease"
            )), "{seconds}s: {filter}");
        }
        for invalid in [f64::NAN, f64::INFINITY, -1.0, 0.0, 120.001] {
            assert!(gif_filter(invalid).is_err());
        }
        Ok(())
    }

    fn scratch_fixture(role: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--ignored", "--nocapture", "rill_scratch_fixture"])
            .env("RILL_SCRATCH_FIXTURE", role);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        command
    }

    #[test]
    #[ignore = "subprocess fixture for the media cancellation test"]
    fn rill_scratch_fixture() -> Result<()> {
        #[cfg(windows)]
        use std::os::windows::fs::OpenOptionsExt;
        match std::env::var("RILL_SCRATCH_FIXTURE").as_deref() {
            Ok("parent") => {
                scratch_fixture("leaf").as_std_mut().status()?;
            }
            Ok("leaf") => {
                let dir = PathBuf::from(std::env::var_os("TMP").unwrap());
                assert_eq!(std::env::var_os("TEMP").unwrap(), dir);
                assert_eq!(std::env::var_os("TMPDIR").unwrap(), dir);
                assert!(
                    dir.parent()
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("rill-media-")
                );
                let unpack = dir.join("_MEI_fixture");
                fs::create_dir(&unpack)?;
                // Prevent deletion until this descendant actually exits.
                let mut opts = fs::OpenOptions::new();
                #[cfg(windows)]
                opts.share_mode(0);
                let _lock = opts
                    .write(true)
                    .create_new(true)
                    .open(unpack.join("helper.dll"))?;
                fs::write("ready.tmp", serde_json::to_vec(&dir)?)?;
                fs::rename("ready.tmp", "ready")?;
                std::thread::sleep(Duration::from_secs(15));
            }
            _ => {}
        }
        Ok(())
    }

    #[tokio::test]
    async fn cancel_cleans_locked_helper_files_and_preserves_staging() -> Result<()> {
        let staging = tempfile::tempdir()?;
        let part = staging.path().join("asset.part");
        fs::write(&part, b"resume me")?;
        let previous = std::env::var_os("TEMP");
        let mut cmd = scratch_fixture("parent");
        cmd.current_dir(staging.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let ready = staging.path().join("ready");
        let scratch: PathBuf = tokio::select! {
            result = capture(&mut cmd) => anyhow::bail!("Helper exited before cancellation: {result:?}"),
            path = timeout(Duration::from_secs(10), async {
                while !ready.try_exists()? {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let dir: PathBuf = serde_json::from_slice(&fs::read(&ready)?)?;
                ensure!(dir.join("_MEI_fixture/helper.dll").try_exists()?);
                Ok::<_, anyhow::Error>(dir)
            }) => path??,
        };
        assert!(!scratch.starts_with(staging.path()));
        assert!(
            !scratch.parent().unwrap().try_exists()?,
            "Orphaned scratch: {scratch:?}"
        );
        assert_eq!(fs::read(part)?, b"resume me");
        assert_eq!(std::env::var_os("TEMP"), previous);
        Ok(())
    }

    #[test]
    fn scratch_root_is_pinned_and_cleanup_does_not_follow_links() -> Result<()> {
        let outside = tempfile::tempdir()?;
        let sentinel = outside.path().join("keep");
        fs::write(&sentinel, "untouched")?;
        let scratch = Scratch::new()?;
        let root = scratch.path.parent().unwrap().to_owned();
        #[cfg(windows)]
        assert!(fs::rename(&root, outside.path().join("moved")).is_err());
        // Making symlinks can require Windows Developer Mode or a privilege.
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), scratch.path.join("link"))?;
        #[cfg(windows)]
        match std::os::windows::fs::symlink_dir(outside.path(), scratch.path.join("link")) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(1314) => {}
            Err(e) => return Err(e.into()),
        }
        drop(scratch);
        assert!(!root.try_exists()?);
        assert_eq!(fs::read(sentinel)?, b"untouched");
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Run via tests/media.py with a generated local fixture and the pinned tools"]
    async fn local_media_fixture() -> Result<()> {
        let url = std::env::var("RILL_FIXTURE_MEDIA_URL")?;
        ensure!(
            url.starts_with("http://127.0.0.1:"),
            "Expected local fixture"
        );
        let tools = Tools::required()?;
        let settings = Settings::default();
        let folder = tempfile::tempdir()?;
        let meta = tools.metadata(&url).await?;
        assert_eq!(meta.heights, [360, 180]);
        for (source, selection, format, height, audio) in [
            ("variants", "height:180", "mp4", 180, true),
            ("variants", "best", "mp4", 360, true),
            ("variants", "gif", "gif", 360, false),
            ("variants", "audio", "m4a", 0, true),
            ("silent", "best", "mp4", 960, false),
            ("silent", "gif", "gif", 720, false),
            ("split", "height:360", "mp4", 360, true),
        ] {
            let mut job = crate::model::Add {
                urls: url.replace("variants.m3u8", &format!("{source}.m3u8")),
                folder: Some(folder.path().into()),
                ..Default::default()
            }
            .prepare(&settings)?
            .remove(0);
            job.quality = Some(selection.into());
            work::prepare(&job)?;
            let live = Live::new(job.clone());
            let (path, name) = tools.extract(&job, &live, &settings).await?;
            ensure!(
                name.ends_with(&format!(".{format}")),
                "Unexpected file name {name}"
            );
            let output = std::process::Command::new(tools.program("ffprobe.exe"))
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=height,codec_type,codec_name,nb_frames",
                    "-of",
                    "json",
                ])
                .arg(&path)
                .output()?;
            let details: serde_json::Value = serde_json::from_slice(&output.stdout)?;
            let streams = details["streams"].as_array().unwrap();
            let has_audio = streams.iter().any(|s| s["codec_type"] == "audio");
            assert_eq!(has_audio, audio, "{details}");
            if height > 0 {
                assert_eq!(
                    live.get().media_height,
                    Some(if source == "silent" { 960 } else { height })
                );
            }
            if height != 0 {
                assert!(streams.iter().any(|s| s["height"] == height), "{details}");
            }
            if format == "gif" {
                assert_eq!(streams[0]["codec_name"], "gif");
                assert!(streams[0]["nb_frames"].as_str().unwrap().parse::<usize>()? > 1);
            }
            if format == "m4a" {
                assert_eq!(streams.len(), 1);
            }
            println!(
                "Verified {selection} -> {name}, {} bytes",
                path.metadata()?.len()
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn helper_limits_drain_diagnostics_and_reject_excess_metadata() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = tokio::io::duplex(128);
        let producer = tokio::spawn(async move { writer.write_all(&[b'x'; 8192]).await });
        let diag = timeout(Duration::from_secs(2), read_limited(reader, 32, true))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(diag.len(), 32);
        producer.await.unwrap().unwrap();
        assert!(read_limited(&b"oversize"[..], 3, false).await.is_err());
        assert_eq!(read_limited(&b"abc"[..], 3, false).await.unwrap(), b"abc");
    }
    #[test]
    fn disk_check_uses_only_exact_unwritten_track_bytes() {
        assert_eq!(track_remaining("100", "70 105 video"), 30);
        assert_eq!(track_remaining("0", "70 5000 video"), 0);
        assert_eq!(track_remaining("NA", "70 5000 video"), 0);
        assert_eq!(track_remaining("100", "101 101 audio"), 0);
        assert_eq!(track_remaining("100", "NA 100 video"), 0);
    }
    #[test]
    fn counts_video_and_audio_independently() {
        let mut progress = TrackProgress::default();
        assert_eq!(progress.update("10 100 video"), (10, Some(100)));
        assert_eq!(progress.update("100 100 video"), (100, Some(100)));
        assert_eq!(progress.update("5 10 audio"), (105, Some(110)));
        assert_eq!(progress.update("10 10 audio"), (110, Some(110)));
    }
    #[test]
    fn media_errors_ignore_advice_titles_and_numeric_ids() {
        assert!(
            failure(b"WARNING: use --cookies\nERROR: 403429: no space left on device")
                .contains("disk space")
        );
        assert!(
            failure(b"ERROR: 42901342: Unable to download a file named cookies")
                .contains("network")
        );
        assert!(
            failure(b"ERROR: Unable to download: HTTP Error 429: Too Many Requests")
                .contains("refused")
        );
        assert!(failure(b"ERROR: login required to view this post").contains("sign-in"));
        let check = helper_error("ERROR: [youtube] id: Sign in to confirm you’re not a bot. Use --cookies or visit https://private.invalid".as_bytes());
        assert_eq!(
            check.downcast_ref::<MediaFailure>().unwrap().code,
            "media-verification"
        );
        assert_eq!(check.to_string(), BOT_CHECK);
        assert!(
            failure(b"ERROR: this video is unavailable\nWARNING: Use --cookies")
                .contains("unavailable")
        );
    }

    #[test]
    fn helper_failures_keep_their_fixed_code_across_inspection_and_queue() {
        for (fixture, message, code) in [
            (
                "[youtube] id: Sign in to confirm you're not a bot",
                BOT_CHECK,
                "media-verification",
            ),
            (
                "Private video. Sign in if granted access",
                VERIFY,
                "media-signin",
            ),
            (
                "[twitter] Login required to view this post",
                VERIFY,
                "media-signin",
            ),
            (
                "[youtube] aDRM123: Video unavailable",
                UNAVAILABLE,
                "media-unavailable",
            ),
            (
                "[youtube] id: This video is unavailable",
                UNAVAILABLE,
                "media-unavailable",
            ),
            (
                "[twitter] No video could be found in this tweet",
                UNAVAILABLE,
                "media-unavailable",
            ),
            (
                "Unable to download webpage: HTTP Error 403: Forbidden",
                REFUSED,
                "media-refused",
            ),
            ("HTTP 429 Too Many Requests", REFUSED, "media-refused"),
            ("Requested format is not available", FORMAT, "media-format"),
            ("No video formats found!", FORMAT, "media-format"),
            (
                "Unable to download video: This video is DRM protected",
                PROTECTED,
                "media-protected",
            ),
            (
                "[Errno 28] No space left on device",
                DISK_FULL,
                "media-disk",
            ),
            (
                "There is not enough space on the disk",
                DISK_FULL,
                "media-disk",
            ),
            (
                "[Errno 10054] Connection reset by peer",
                NETWORK,
                "media-network",
            ),
            ("The read operation timed out", NETWORK, "media-network"),
            ("Unexpected processing issue", GENERIC, "media-error"),
        ] {
            let diag = format!(
                "ERROR: obsolete network error\nERROR: {fixture} https://private.invalid\nWARNING: use --cookies"
            );
            let err = helper_error(diag.as_bytes());
            assert_eq!(format!("{err:#}"), message, "{fixture}");
            assert_eq!(failure_code(&format!("{err:#}")), Some(code), "{fixture}");
            let reason = MediaFailure::for_inspection(&err.context("private path"));
            assert_eq!(reason.code, code, "{fixture}");
            assert_eq!(reason.to_string(), message, "{fixture}");
            assert!(known_failure_code(code));
        }
    }

    #[test]
    fn queue_and_inspection_only_recognize_complete_public_messages() {
        for &(message, code) in REASONS {
            assert_eq!(failure_code(message), Some(code));
            assert!(known_failure_code(code));
            assert_eq!(failure_code(&format!("{message}: private path")), None);
            assert!(!known_failure_code(&format!("{code}-extra")));
        }
        assert_eq!(failure_code("ERROR: [youtube] id: sign in"), None);
        assert_eq!(failure_code(""), None);
        assert!(!known_failure_code("HTTP Error 403"));
        for (text, code) in [
            (INSPECTION_TIMEOUT, "media-network"),
            ("No video in this post", "media-unavailable"),
            (MISSING_TOOLS, "media-tools"),
            ("private path: https://private.invalid", "media-error"),
        ] {
            let reason = MediaFailure::for_inspection(&anyhow::anyhow!(text));
            assert_eq!(reason.code, code);
            assert!(!reason.to_string().contains("private"));
        }
    }

    #[test]
    fn titles_cannot_control_output_type_or_path() {
        assert_eq!(output_name("A / B", "gif"), "A  -  B.gif");
        assert!(output_name(&"a".repeat(400), "m4a").ends_with(".m4a"));
        assert_eq!(
            failure(b"Sign in at https://user:pass@example.test"),
            VERIFY
        );
    }
}
