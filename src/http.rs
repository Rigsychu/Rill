//! HTTP transfers use one random-access file. Confirmed offsets are committed
//! only after flushing file data. One task owns a job and drives all of its
//! range futures concurrently, so a pause can never leave detached writers.
use crate::{
    destination,
    limiter::Limiter,
    model::{Capture, Job, Live, Status},
    names,
    probe::{self, Probe},
    ranges::{self, Span},
    work,
};
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::{
    Client, Response,
    header::{IF_RANGE, RANGE},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Pool {
    pub client: Client,
    pub limiter: Arc<Limiter>,
    hosts: Arc<Mutex<VecDeque<HostLimit>>>,
    connections: watch::Sender<usize>,
}

struct HostLimit {
    origin: url::Origin,
    connections: usize,
    until: Instant,
}

impl Pool {
    pub(crate) fn new(client: Client, limit: u64, connections: usize) -> Self {
        Self {
            client,
            limiter: Arc::new(Limiter::new(limit)),
            hosts: Default::default(),
            connections: watch::channel(connections).0,
        }
    }

    // Retain only the origin, never a path, query or redirect token. The
    // cache exists for this session and ages out to allow the host to recover.
    fn connection_limit(&self, origin: &url::Origin, requested: usize) -> usize {
        let hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        hosts
            .iter()
            .find(|item| item.origin == *origin && item.until > Instant::now())
            .map_or(requested, |item| requested.min(item.connections))
    }

    fn remember_limit(&self, origin: url::Origin, connections: usize) {
        let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        hosts.retain(|item| item.until > now && item.origin != origin);
        if hosts.len() >= 128 {
            hosts.pop_front();
        }
        hosts.push_back(HostLimit {
            origin,
            connections,
            until: now + Duration::from_secs(600),
        });
    }

    pub(crate) fn set_connections(&self, count: usize) {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.connections.send_replace(count);
    }

    pub(crate) fn streams(&self) -> Streams {
        let preference = self.connections.subscribe();
        let initial = *preference.borrow();
        Streams {
            preference,
            initial,
            single: false,
        }
    }
}

/// Per-transfer limits persist through retries. A user change can tune a live
/// segmented transfer, but cannot override a server requiring a single stream.
pub(crate) struct Streams {
    preference: watch::Receiver<usize>,
    pub initial: usize,
    pub single: bool,
}

impl Streams {
    fn limits(&mut self, pool: &Pool, origin: &url::Origin) -> (usize, usize) {
        if self.single {
            return (1, 1);
        }
        if self.preference.has_changed().unwrap_or(false) {
            self.initial = *self.preference.borrow_and_update();
        }
        let ceiling = pool.connection_limit(origin, *self.preference.borrow());
        (self.initial.min(ceiling), ceiling)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Plan {
    tag: String,
    total: u64,
    spans: Vec<Span>,
    saved: Vec<u64>,
    // A validator is only meaningful for this particular resource.
    resource: String,
    #[serde(default)]
    identity: Option<[u32; 3]>,
}
fn fingerprint(url: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(url.as_bytes()))
}
// Keep the complete user-supplied URL in the identity. Only a redirected
// query may rotate without losing progress, and only with a strong ETag,
// identical size, origin and path. A validator alone is not a file identity.
fn resource_key(original: &str, target: &str, tag: &str) -> String {
    if original == target {
        return fingerprint(target);
    }
    let endpoint = if tag.starts_with('"') {
        target.split_once('?').map_or(target, |(path, _)| path)
    } else {
        target
    };
    fingerprint(&format!("{original}\n{endpoint}"))
}

type Checkpoint = tokio::task::JoinHandle<Result<Vec<u64>>>;

impl Plan {
    fn new(tag: String, total: u64, connections: usize, resource: String) -> Self {
        // Small files need few requests. On large files, use a queue of
        // balanced blocks so faster connections can take the next piece.
        let initial = ranges::split(total, connections);
        let per_block = (total.div_ceil(1024)).max(8 * 1024 * 1024);
        let spans: Vec<Span> = initial
            .into_iter()
            .flat_map(|s| {
                let count = s.length().div_ceil(per_block);
                let step = s.length().div_ceil(count);
                (0..count).map(move |i| {
                    let start = s.start + i * step;
                    Span {
                        start,
                        end: s.end.min(start.saturating_add(step - 1)),
                    }
                })
            })
            .collect();
        Self {
            tag,
            total,
            resource,
            identity: None,
            saved: vec![0; spans.len()],
            spans,
        }
    }
    fn matches(&self, tag: &str, total: u64, resource: &str) -> bool {
        self.tag == tag
            && self.resource == resource
            && self.total == total
            && self.spans.len() <= 1040
            && self.saved.len() == self.spans.len()
            && ranges::validate(total, &self.spans)
            && self
                .spans
                .iter()
                .zip(&self.saved)
                .all(|(s, n)| *n <= s.length())
    }
    fn load(path: &Path) -> Option<Self> {
        if fs::metadata(path).ok()?.len() > 256 * 1024 {
            return None;
        }
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    }
    fn checkpoint(
        &self,
        f: &File,
        path: &Path,
        counts: &[AtomicU64],
    ) -> Result<Option<Checkpoint>> {
        let new: Vec<_> = counts.iter().map(|n| n.load(Relaxed)).collect();
        if self.saved == new {
            return Ok(None);
        }
        let mut snapshot = self.clone();
        snapshot.saved = new;
        let path = path.to_owned();
        let file = f.try_clone()?;
        // Snapshot after the writes. Flush and atomically replace the sidecar
        // on one blocking worker while the lanes keep receiving data.
        Ok(Some(tokio::task::spawn_blocking(move || {
            file.sync_data().context("Could not flush file data")?;
            work::write_json(&path, &snapshot).context("Could not save resume points")?;
            Ok(snapshot.saved)
        })))
    }
}

struct Target<'a> {
    file: File,
    progress: &'a Live,
    counter: &'a AtomicU64,
    expected: Option<u64>,
    pool: &'a Pool,
    part: Option<(usize, u64)>,
}
impl Target<'_> {
    async fn write_stream(&mut self, mut resp: Response) -> Result<()> {
        let mut received = 0u64;
        let mut buf = Vec::with_capacity(128 * 1024);
        let mut last = Instant::now();
        while let Some(data) = resp.chunk().await.map_err(|e| {
            anyhow::Error::new(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                e.without_url(),
            ))
            .context("The server stopped sending data")
        })? {
            received = received
                .checked_add(data.len() as u64)
                .context("Download is too large")?;
            ensure!(
                self.expected.is_none_or(|n| received <= n),
                "The server sent more bytes than requested"
            );
            let rate = self.pool.limiter.rate();
            let quantum = if rate == 0 {
                128 * 1024
            } else {
                (rate / 100).clamp(32, 128 * 1024) as usize
            };
            for chunk in data.chunks(quantum) {
                self.pool.limiter.acquire(chunk.len()).await;
                buf.extend_from_slice(chunk);
                if buf.len() >= 128 * 1024 || last.elapsed() >= Duration::from_millis(85) {
                    self.flush(&mut buf)?;
                    last = Instant::now();
                }
            }
        }
        self.flush(&mut buf)?;
        if self.expected.is_some_and(|n| received != n) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "The connection closed before the complete file arrived",
            )
            .into());
        }
        Ok(())
    }
    fn flush(&mut self, data: &mut Vec<u8>) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.file
            .write_all(data)
            .context("Could not write to the download folder")?;
        let n = data.len() as u64;
        let count = self.counter.fetch_add(n, Relaxed) + n;
        self.progress.update(|j| {
            j.done += n;
            if let Some((i, len)) = self.part {
                j.parts[i] = count as f32 / len as f32;
            }
        });
        data.clear();
        Ok(())
    }
}

struct SegmentSession<'a> {
    meta: &'a Probe,
    live: &'a Live,
    pool: &'a Pool,
    path: &'a Path,
    tag: &'a str,
    total: u64,
    capture: Option<Capture>,
    original: &'a str,
    origin: url::Origin,
}
impl SegmentSession<'_> {
    async fn fetch(&self, index: usize, span: Span, counter: &AtomicU64) -> Result<()> {
        let Some(rest) = span.remaining(counter.load(Relaxed)) else {
            return Ok(());
        };
        let request = || {
            self.pool
                .client
                .get(&self.meta.final_url)
                .header(RANGE, format!("bytes={}-{}", rest.start, rest.end))
                .header(IF_RANGE, self.tag)
                .send()
        };
        let mut resp = request()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Could not request a file segment")?;
        // A transient non-range reply must never be appended. Give just
        // this lane one more chance before reverting to a full stream.
        if resp.status() == reqwest::StatusCode::OK
            && resp.url().as_str() == self.meta.final_url
            && probe::validator(resp.headers()).as_deref() == Some(self.tag)
            && probe::check_full(&resp)? == Some(self.total)
        {
            drop(resp);
            resp = request()
                .await
                .map_err(reqwest::Error::without_url)
                .context("Could not request a file segment")?;
        }
        if resp.status() == reqwest::StatusCode::OK
            || resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE
        {
            return Err(anyhow!(RangeLost));
        }
        probe::check_range(&resp, rest.start, rest.end, self.total, Some(self.tag))?;
        ensure!(
            resp.url().as_str() == self.meta.final_url,
            "A segment redirected to a different file"
        );
        if let Some(capture) = self.capture {
            capture.check(probe::media_type(resp.headers())?, Some(self.total))?;
        }
        let mut file = OpenOptions::new().write(true).open(self.path)?;
        file.seek(SeekFrom::Start(rest.start))?;
        Target {
            file,
            progress: self.live,
            counter,
            expected: Some(rest.length()),
            pool: self.pool,
            part: Some((index, span.length())),
        }
        .write_stream(resp)
        .await
    }

    async fn download(&self, streams: &mut Streams, cancel: &CancellationToken) -> Result<()> {
        let (max, mut ceiling) = streams.limits(self.pool, &self.origin);
        let side = self.path.with_file_name("ranges.json");
        let fingerprint = resource_key(self.original, &self.meta.final_url, self.tag);
        let mut plan = Plan::load(&side)
            .filter(|p| {
                p.matches(self.tag, self.total, &fingerprint)
                    && fs::metadata(self.path).is_ok_and(|f| f.len() == self.total)
                    && p.identity.is_some_and(|id| {
                        id[1..] != [0, 0] && work::file_id(self.path).ok() == Some(id)
                    })
            })
            .unwrap_or_else(|| Plan::new(self.tag.into(), self.total, max, fingerprint));
        let saved = plan.saved.iter().sum::<u64>();
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.path)?;
        if saved == 0 {
            invalidate(&side)?;
            file.set_len(0)?;
            ensure_space(self.path, self.total)?;
            file.set_len(self.total)
                .context("Could not allocate disk space")?;
            plan.identity = Some(work::file_id(self.path)?);
            work::write_json(&side, &plan)?;
        }
        let todo: Vec<_> = plan
            .spans
            .iter()
            .copied()
            .enumerate()
            .filter(|(i, s)| plan.saved[*i] < s.length())
            .collect();
        self.live.update(|j| {
            j.status = Status::Downloading;
            j.done = saved;
            j.connections = max.min(todo.len());
            j.resumable = true;
            j.parts = plan
                .spans
                .iter()
                .zip(&plan.saved)
                .map(|(s, n)| *n as f32 / s.length() as f32)
                .collect();
        });
        let counts: Vec<_> = plan.saved.iter().copied().map(AtomicU64::new).collect();
        let mut pending = todo.into_iter();
        let mut tasks = FuturesUnordered::new();
        let mut retry = None;
        let mut checkpoint: Option<Checkpoint> = None;
        let mut lanes = max;
        let mut successes = 0;
        let mut refused = 0usize;
        let mut finished = 0usize;
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let result = loop {
            while tasks.len() < lanes && retry.is_none() {
                let Some((index, span)) = pending.next() else {
                    break;
                };
                tasks.push(self.fetch(index, span, &counts[index]));
            }
            self.live.update(|j| j.connections = tasks.len());
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Ok(()),
                _ = streams.preference.changed(), if !streams.single && retry.is_none() => {
                    // Add workers immediately. When lowering the limit, let
                    // existing ranges finish without dropping buffered bytes.
                    streams.initial = *streams.preference.borrow_and_update();
                    (lanes, ceiling) = streams.limits(self.pool, &self.origin);
                    successes = 0;
                }
                _ = tick.tick() => {
                    if checkpoint.as_ref().is_some_and(|h|!h.is_finished()){continue;}
                    if let Some(h) = checkpoint.take() {
                        match h.await? {
                            Ok(saved) => {plan.saved = saved; self.live.update(|j| j.note = None);}
                            Err(_) => self.live.update(|j| j.note = Some("Could not save resume points. Retrying soon.".into())),
                        }
                    }
                    checkpoint=plan.checkpoint(&file,&side,&counts)?;
                },
                item=tasks.next()=>match item {
                    Some(Ok(()))=>{
                        finished += 1;
                        successes += 1;
                        if successes >= 2 * lanes && lanes < ceiling {
                            lanes += 1;
                            successes = 0;
                        }
                    },
                    // Preserve the other in-flight ranges. A retry starts at
                    // the first unwritten byte with fewer connections.
                    Some(Err(e)) if self.reprobe(&e, lanes) => {
                        let mode = if self.original == self.meta.final_url {
                            refused += 1;
                            Reprobe::Single
                        } else { Reprobe::Refresh };
                        retry = Some(e.context(mode));
                    }
                    Some(Err(e)) if crate::retry::retryable(&e)=>{
                        if throttled(&e) { refused += 1; }
                        if retry.is_none() || e.downcast_ref::<probe::Wait>().is_some(){retry=Some(e);}
                    }
                    Some(Err(e))=>break Err(e),
                    None=>break retry.map_or(Ok(()),Err),
                }
            }
        };
        drop(tasks);
        // A mix of successful and refused lanes is evidence of a request
        // limit. A dead network or an outright denial must not train this.
        if finished > 0 && refused > 0 && lanes > 1 && !cancel.is_cancelled() {
            self.pool.remember_limit(
                self.origin.clone(),
                lanes.saturating_sub(refused).clamp(1, finished),
            );
        }
        if let Some(h) = checkpoint
            && let Ok(saved) = h.await?
        {
            plan.saved = saved;
        }
        let complete = counts.iter().map(|n| n.load(Relaxed)).sum::<u64>() == self.total;
        if let Some(h) = plan.checkpoint(&file, &side, &counts)? {
            // A failed final sidecar is harmless after a complete, durable file.
            // A partial file still needs accurate progress for the next attempt.
            if let Err(e) = h.await? {
                if !complete {
                    return Err(e);
                }
                file.sync_data().context("Could not flush file data")?;
            }
        }
        result?;
        ensure!(
            cancel.is_cancelled() || complete,
            "Incomplete segment coverage"
        );
        Ok(())
    }

    fn reprobe(&self, error: &anyhow::Error, lanes: usize) -> bool {
        match status(error) {
            // Check the public original link again for an expired redirect.
            // Also try a single lane when a server refuses parallel transfers.
            Some(403) if lanes > 1 => true,
            Some(401 | 403 | 404 | 410) => self.original != self.meta.final_url,
            _ => false,
        }
    }
}

fn status(error: &anyhow::Error) -> Option<u16> {
    error
        .downcast_ref::<reqwest::Error>()
        .and_then(reqwest::Error::status)
        .map(|s| s.as_u16())
}

pub(crate) fn throttled(error: &anyhow::Error) -> bool {
    matches!(status(error), Some(429 | 503))
}

#[derive(Debug)]
pub(crate) enum Reprobe {
    Refresh,
    Single,
}
impl std::fmt::Display for Reprobe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("A segment was refused. Rechecking the original link")
    }
}

#[derive(Debug)]
struct RangeLost;
impl std::fmt::Display for RangeLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Server stopped supporting ranges")
    }
}
impl std::error::Error for RangeLost {}

fn invalidate(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).context("Could not invalidate the old resume data"),
    }
}

fn ensure_space(path: &Path, total: u64) -> Result<()> {
    let free = path.parent().and_then(destination::free_space);
    ensure!(
        free.is_none_or(|v| v >= total),
        "Not enough space in the download folder"
    );
    Ok(())
}

/// A few servers attach archives using their default web-page MIME type.
/// A filename is insufficient evidence. Allow a narrow set of recognizable
/// file headers, never executable suffixes or a bare text/html response.
fn check_attachment(path: &Path, name: &str, required: bool) -> Result<()> {
    if !required {
        return Ok(());
    }
    let mut bytes = [0u8; 16];
    let len = File::open(path)?.read(&mut bytes)?;
    let bytes = &bytes[..len];
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let matches = match ext.as_str() {
        "zip" => bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06"),
        "7z" => bytes.starts_with(b"7z\xbc\xaf\x27\x1c"),
        "gz" | "tgz" => bytes.starts_with(b"\x1f\x8b\x08"),
        "rar" => bytes.starts_with(b"Rar!\x1a\x07"),
        "pdf" => bytes.starts_with(b"%PDF-"),
        "jpg" | "jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "mp4" => bytes.get(4..8) == Some(b"ftyp"),
        _ => false,
    };
    ensure!(
        matches,
        "This download returned a web page or an unexpected attachment. Try the original link in your browser."
    );
    Ok(())
}

pub(crate) async fn download(
    pool: &Pool,
    job: &Job,
    live: &Live,
    streams: &mut Streams,
    cancel: &CancellationToken,
) -> Result<(PathBuf, String)> {
    let path = job.temp().join("download.part");
    let (meta, response) = tokio::select! {
        _=cancel.cancelled()=>anyhow::bail!("Paused"),
        r=probe::open(&pool.client,&job.url)=>r?,
    };
    let name = if job.custom_name {
        job.name.clone()
    } else {
        names::response_name(
            &reqwest::Url::parse(&job.url)?,
            &reqwest::Url::parse(&meta.final_url)?,
            meta.suggested.as_deref(),
            meta.mime.as_deref(),
        )
    };
    // A sign-in page posing as a direct file is a failed download. Permit
    // explicitly requested HTML files, and plain web links with no file type.
    let expects_file = |name: &str| {
        name.rsplit_once('.').is_some_and(|(_, ext)| {
            !matches!(
                ext.to_ascii_lowercase().as_str(),
                "html" | "htm" | "xhtml" | "shtml" | "php" | "asp" | "aspx" | "jsp" | "cgi"
            )
        })
    };
    let expected = expects_file(&name) || expects_file(&job.name);
    let check_bytes = job.capture.is_none()
        && expected
        && meta.attachment
        && meta.suggested.as_ref().is_some_and(|s| {
            s.rsplit_once('.')
                .zip(name.rsplit_once('.'))
                .is_some_and(|((_, a), (_, b))| a.eq_ignore_ascii_case(b))
        })
        && matches!(
            meta.mime.as_deref(),
            Some("text/html" | "application/xhtml+xml")
        );
    let capture = job
        .capture
        .or_else(|| (expected && !check_bytes).then_some(Capture { size: None }));
    if let Some(guard) = capture {
        guard.check(meta.mime.as_deref(), meta.total)?;
    }
    live.update(|j| {
        j.set_name(name.clone());
        j.total = meta.total;
        j.note = None;
    });
    if meta.ranges
        && let (Some(tag), Some(total)) = (&meta.validator, meta.total)
        && total > 0
    {
        let origin = reqwest::Url::parse(&meta.final_url)?.origin();
        let session = SegmentSession {
            meta: &meta,
            live,
            pool,
            path: &path,
            tag,
            total,
            capture,
            original: &job.url,
            origin,
        };
        match session.download(streams, cancel).await {
            Ok(()) => {
                if !cancel.is_cancelled() {
                    check_attachment(&path, &name, check_bytes)?;
                }
                return Ok((path, name));
            }
            Err(e) if e.is::<RangeLost>() => {
                live.update(|j| {
                    j.note = Some("The file changed. Restarting with a single connection.".into())
                });
            }
            Err(e) => return Err(e),
        }
    }
    // A full GET never appends to an old partial. Discard the old checkpoint
    // before truncating, even if the new response has exactly the same length.
    let single = async {
        let side = job.temp().join("ranges.json");
        let (response, length) = match response {
            Some(r) => (Some(r), meta.total),
            None if meta.total == Some(0) => (None, Some(0)),
            None => {
                let r = pool
                    .client
                    .get(&job.url)
                    .send()
                    .await
                    .map_err(reqwest::Error::without_url)?;
                let size = probe::check_full(&r)?;
                (Some(r), size)
            }
        };
        let length = if let Some(capture) = capture {
            if let Some(r) = &response {
                capture.check(probe::media_type(r.headers())?, length)?;
            }
            length.or(capture.size)
        } else {
            length
        };
        invalidate(&side)?;
        let file = File::create(&path)?;
        if let Some(total) = length {
            ensure_space(&path, total)?;
        }
        live.update(|j| {
            j.status = Status::Downloading;
            j.total = length;
            j.done = 0;
            j.connections = 1;
            j.resumable = false;
            j.parts.clear();
        });
        if let Some(response) = response {
            let count = AtomicU64::new(0);
            let mut target = Target {
                file,
                progress: live,
                counter: &count,
                expected: length,
                pool,
                part: None,
            };
            target.write_stream(response).await?;
            target.file.sync_all()?;
        } else {
            file.sync_all()?;
        }
        check_attachment(&path, &name, check_bytes)?;
        Ok((path, name))
    };
    tokio::select! {
        _=cancel.cancelled()=>Err(anyhow!("Paused")),
        r=single=>r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn server_limits_respect_the_user_ceiling_and_expire() -> Result<()> {
        let pool = Pool::new(crate::client::build()?, 0, 8);
        let origin = reqwest::Url::parse("https://public.test/f?token=value")?.origin();
        let other = reqwest::Url::parse("https://public.test:444/f")?.origin();
        assert_eq!(pool.connection_limit(&origin, 8), 8);
        pool.remember_limit(origin.clone(), 2);
        assert_eq!(pool.connection_limit(&origin, 8), 2);
        assert_eq!(pool.connection_limit(&origin, 1), 1);
        assert_eq!(pool.connection_limit(&other, 8), 8);
        pool.hosts.lock().unwrap().front_mut().unwrap().until = Instant::now();
        assert_eq!(pool.connection_limit(&origin, 8), 8);
        pool.remember_limit(origin.clone(), 3);
        let mut streams = pool.streams();
        assert_eq!(streams.limits(&pool, &origin), (3, 3));
        pool.set_connections(16);
        assert_eq!(streams.limits(&pool, &origin), (16, 16));
        streams.single = true;
        pool.set_connections(4);
        assert_eq!(streams.limits(&pool, &origin), (1, 1));
        assert_eq!(pool.connection_limit(&origin, 8), 8);
        Ok(())
    }
    #[test]
    fn only_a_strong_validator_can_follow_a_fresh_signature() {
        let file = "https://example.test/app.zip?id=1";
        let a = "https://cdn.test/app.zip?signature=one";
        let b = "https://cdn.test/app.zip?signature=two";
        let tag = r#""release-1""#;
        assert_eq!(resource_key(file, a, tag), resource_key(file, b, tag));
        assert_ne!(resource_key(file, a, "date"), resource_key(file, b, "date"));
        assert_ne!(
            resource_key(file, a, tag),
            resource_key(file, "https://cdn.test/new.zip", tag)
        );
        assert_ne!(
            resource_key(file, a, tag),
            resource_key("https://example.test/app.zip?id=2", b, tag)
        );
        assert_ne!(resource_key(a, a, tag), resource_key(b, b, tag));
    }
    #[test]
    fn large_jobs_have_bounded_adaptive_work_queues() {
        for n in [
            1,
            128 * 1024,
            8 * 1024 * 1024,
            512 * 1024 * 1024,
            200_000_000_000,
            u64::MAX,
        ] {
            let mut p = Plan::new("t".into(), n, 8, "s".into());
            assert!(p.matches("t", n, "s"));
            assert!(!p.matches("t", n, "other"));
            assert!(!p.matches("next", n, "s"));
            p.saved[0] = p.spans[0].length() + 1;
            assert!(!p.matches("t", n, "s"));
        }
    }
}
