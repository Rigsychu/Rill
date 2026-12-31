//! HTTP transfers use one random-access file. Confirmed offsets are committed
//! only after flushing file data. One task owns a job and drives all of its
//! range futures concurrently, so a pause can never leave detached writers.
mod acceleration;
mod adaptive;
mod budget;
pub mod instant;
mod mirrors;
pub mod renewal;
#[cfg(unix)]
use crate::unix_fs::{self, open_regular};
use crate::{
    destination,
    limiter::Limiter,
    model::{Capture, Job, Live, Status},
    names,
    probe::{self, Probe},
    ranges::{self, Span},
    work,
};
pub(crate) use adaptive::Connections;
use adaptive::{Balancer, Block, Tuner};
use anyhow::{Context, Result, anyhow, ensure};
use budget::{Budget, Turn};
use futures_util::{StreamExt, stream::FuturesUnordered};
use mirrors::{Source, Sources};
use reqwest::{
    Client, Response,
    header::{IF_RANGE, RANGE},
};
use serde::{Deserialize, Serialize};
#[cfg(windows)]
use std::fs::OpenOptions;
use std::{
    collections::VecDeque,
    fs::{self, File},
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

#[cfg(windows)]
fn open_regular(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[derive(Clone)]
pub struct Pool {
    pub(crate) transport: crate::transport::Transport,
    pub(crate) gaming: Arc<crate::pacing::Gaming>,
    acceleration: Arc<acceleration::Features>,
    pub client: Client,
    pub limiter: Arc<Limiter>,
    pub(crate) auto_mirrors: bool,
    file_limiter: Option<Arc<Limiter>>,
    budget: Arc<Budget>,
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
            acceleration: Default::default(),
            transport: Default::default(),
            gaming: Arc::default(),
            client,
            limiter: Arc::new(Limiter::new(limit)),
            auto_mirrors: true,
            file_limiter: None,
            budget: Arc::default(),
            hosts: Default::default(),
            connections: watch::channel(connections).0,
        }
    }

    pub(crate) fn configure_acceleration(&self, data_dir: &Path, labs: &crate::model::Labs) {
        self.acceleration.configure(data_dir, labs);
    }

    pub(crate) async fn fusion_permit(&self, origin: &url::Origin) -> impl Send + '_ {
        Turn::new(self).enter(origin).await
    }

    /// The shared bucket and origin budgets stay global when a file is capped.
    pub(crate) fn for_file(&self, limiter: Arc<Limiter>) -> Self {
        Self {
            file_limiter: Some(limiter),
            ..self.clone()
        }
    }

    pub(crate) fn effective_rate(&self) -> u64 {
        let global = crate::limiter::effective(self.limiter.rate(), self.gaming.limiter.rate());
        let file = self.file_limiter.as_ref().map_or(0, |bucket| bucket.rate());
        crate::limiter::effective(global, file)
    }

    pub(crate) async fn acquire(&self, bytes: usize) {
        // Don't reserve global bandwidth while waiting on a slower file.
        if let Some(bucket) = &self.file_limiter {
            bucket.acquire(bytes).await;
        }
        self.gaming.limiter.acquire(bytes).await;
        self.limiter.acquire(bytes).await;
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

    fn remember_limit(&self, origin: url::Origin, mut connections: usize) {
        let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // Another transfer may already have observed a stricter ceiling.
        hosts.retain(|item| {
            if item.origin == origin && item.until > now {
                connections = connections.min(item.connections);
            }
            item.until > now && item.origin != origin
        });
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
        self.budget.settings_changed();
    }

    pub(crate) fn streams(&self) -> Streams {
        let preference = self.connections.subscribe();
        let initial = *preference.borrow();
        Streams {
            preference,
            initial,
            single: false,
            raced: false,
        }
    }
}

/// Per-transfer limits persist through retries. A user change can tune a live
/// segmented transfer, but cannot override a server requiring a single stream.
pub(crate) struct Streams {
    preference: watch::Receiver<usize>,
    pub initial: usize,
    pub single: bool,
    raced: bool,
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
    identity: Option<work::FileId>,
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

type Checkpoint = tokio::task::JoinHandle<Result<CheckpointStatus>>;

enum CheckpointStatus {
    Saved(Vec<u64>),
    // File data is durable but we could not replace the resume map.
    MissingMap(anyhow::Error),
}

impl Plan {
    fn normal_size(total: u64) -> u64 {
        total.div_ceil(1024).max(8 * 1024 * 1024)
    }

    fn new(tag: String, total: u64, connections: usize, resource: String, per_block: u64) -> Self {
        // Small files need few requests. On large files, use a queue of
        // balanced blocks so faster connections can take the next piece.
        let initial = ranges::split(total, connections);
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
            && self.spans.len() <= adaptive::MAX_BLOCKS
            && self.saved.len() == self.spans.len()
            && ranges::validate(total, &self.spans)
            && self
                .spans
                .iter()
                .zip(&self.saved)
                .all(|(s, n)| *n <= s.length())
    }
    fn load(path: &Path) -> Option<Self> {
        const LIMIT: u64 = 256 * 1024;
        let file = open_regular(path).ok()?;
        if file.metadata().ok()?.len() > LIMIT {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }
    fn checkpoint(
        &self,
        f: &File,
        path: &Path,
        blocks: &[Arc<Block>],
        metrics: &acceleration::Metrics,
    ) -> Result<Option<Checkpoint>> {
        // Helpers append out of order. Persist sorted, disjoint intervals and
        // their committed byte counts together, never a half-applied split.
        let mut spans: Vec<_> = blocks.iter().map(|b| (b.span(), b.done())).collect();
        spans.sort_unstable_by_key(|(s, _)| s.start);
        let (spans, saved): (Vec<_>, Vec<_>) = spans.into_iter().unzip();
        if self.saved == saved {
            return Ok(None);
        }
        debug_assert!(ranges::validate(self.total, &spans));
        let snapshot = Self {
            spans,
            saved,
            ..self.clone()
        };
        let path = path.to_owned();
        let file = f.try_clone()?;
        let metrics = metrics.clone();
        // Snapshot after the writes. Flush and atomically replace the sidecar
        // on one blocking worker while the lanes keep receiving data.
        Ok(Some(tokio::task::spawn_blocking(move || {
            snapshot.commit(file.sync_data(), &path, &metrics)
        })))
    }

    fn commit(
        self,
        flushed: io::Result<()>,
        path: &Path,
        metrics: &acceleration::Metrics,
    ) -> Result<CheckpointStatus> {
        // A later successful flush cannot prove a failed write reached
        // storage. Never advertise those bytes as safe to resume or publish.
        flushed.context("Could not flush file data")?;
        if let Err(e) = work::write_json(path, &self).context("Could not save resume points") {
            return Ok(CheckpointStatus::MissingMap(e));
        }
        let written = self.saved.iter().sum();
        metrics.update(|s| s.resume_bytes = Some(written));
        Ok(CheckpointStatus::Saved(self.saved))
    }
}

enum StreamEnd {
    Complete,
    Shared,
    Narrower,
}

/// All payload bytes are written. Flushes can still take seconds on a busy
/// drive. Keep the user informed and stop sampling this as network traffic.
fn saving(live: &Live) {
    live.update(|job| {
        job.status = Status::Verifying;
        job.connections = 0;
        job.note = Some("Saving file to disk…".into());
    });
}

struct Target<'a> {
    file: File,
    progress: &'a Live,
    counter: &'a AtomicU64,
    expected: Option<u64>,
    pool: &'a Pool,
    // The original requested end can be beyond our current write boundary.
    part: Option<(&'a Block, u64)>,
}
impl Target<'_> {
    async fn write_stream(
        &mut self,
        mut resp: Response,
        permit: Option<&budget::Permit<'_>>,
    ) -> Result<StreamEnd> {
        let mut received = 0u64;
        let mut buffer = acceleration::Buffer::default();
        let mut buf = Vec::with_capacity(buffer.bytes);
        let large = self.expected.is_none_or(|n| n >= 1024 * 1024);
        let mut last = Instant::now();
        let mut last_share_check = last;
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
            let rate = self.pool.effective_rate();
            let quantum = if rate == 0 {
                128 * 1024
            } else {
                (rate / 100).clamp(32, 128 * 1024) as usize
            };
            for chunk in data.chunks(quantum) {
                self.pool.acquire(chunk.len()).await;
                buf.extend_from_slice(chunk);
                // A helper can shorten our range while we await the network.
                // Finish our new prefix without waiting for a full disk buffer
                // or consuming more of the helper's bytes.
                let prefix_ready = self.part.is_some_and(|(block, end)| {
                    block.span().end < end && buf.len() as u64 >= block.remaining()
                });
                if prefix_ready
                    || buf.len() >= buffer.bytes
                    || last.elapsed() >= Duration::from_millis(85)
                {
                    let before = Instant::now();
                    let adaptive = large && self.pool.acceleration.disk.load(Relaxed);
                    let grow = adaptive
                        && !prefix_ready
                        && buf.len() >= buffer.bytes
                        && buffer.can_grow(
                            before.duration_since(last),
                            self.expected.map(|n| n - received),
                        );
                    self.flush(&mut buf)?;
                    last = Instant::now();
                    buffer.wrote(
                        grow,
                        last.duration_since(before),
                        adaptive,
                        &self.progress.connections.1,
                    );
                    if buffer.bytes > buf.capacity() {
                        // Grow while empty, leaving room for the last chunk.
                        buf.reserve_exact(buffer.bytes + quantum);
                    }
                    if let Some((block, end)) = self.part {
                        if block.remaining() == 0 && block.span().end < end {
                            return Ok(StreamEnd::Complete);
                        }
                        // Yield only after recording every written byte. Single
                        // streams are never interrupted or re-requested here.
                        if block.remaining() > 0
                            && last.duration_since(last_share_check) >= Duration::from_millis(500)
                        {
                            last_share_check = last;
                            if permit.is_some_and(|p| p.should_share(self.pool, last.into())) {
                                return Ok(StreamEnd::Shared);
                            }
                        }
                    }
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
        Ok(StreamEnd::Complete)
    }
    fn flush(&mut self, data: &mut Vec<u8>) -> Result<()> {
        if let Some((block, _)) = self.part {
            // Re-read after every await. A helper may own part of the buffer.
            data.truncate(block.remaining() as usize);
        }
        if data.is_empty() {
            return Ok(());
        }
        self.file
            .write_all(data)
            .context("Could not write to the download folder")?;
        let n = data.len() as u64;
        self.counter.fetch_add(n, Relaxed);
        self.progress.update(|j| {
            j.done += n;
            if let Some((block, _)) = self.part {
                let (i, fraction) = block.record(n);
                j.parts[i] = fraction;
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
    job: &'a Job,
    origin: url::Origin,
}
impl SegmentSession<'_> {
    async fn fetch(
        &self,
        _partial: &File,
        block: &Block,
        source: &Source,
        permit: &budget::Permit<'_>,
        request_size: Option<u64>,
    ) -> Result<StreamEnd> {
        let counter = &block.written;
        let Some(rest) = block.request(self.pool.transport.request_size(request_size)) else {
            return Ok(StreamEnd::Complete);
        };
        let request = || {
            self.pool
                .transport
                .request(&source.client, &source.url, &source.tag, rest, self.total)
        };
        let sent = Instant::now();
        let mut resp = request()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Could not request a file segment")?;
        // A server may accept ranges but reject unusually large ones.
        // No body was written. Retry under the ordinary ceiling once,
        // without changing the saved boundaries or ignoring Retry-After.
        let wide = rest.length() > Plan::normal_size(self.total);
        if wide
            && matches!(resp.status().as_u16(), 400 | 413 | 416)
            && !resp.headers().contains_key(reqwest::header::RETRY_AFTER)
            && resp.url().as_str() == source.url
        {
            return Ok(StreamEnd::Narrower);
        }
        // A transient non-range reply must never be appended. Give just
        // this lane one more chance before reverting to a full stream.
        if resp.status() == reqwest::StatusCode::OK
            && !resp.headers().contains_key(reqwest::header::RETRY_AFTER)
            && resp.url().as_str() == source.url
            && probe::validator(resp.headers()).as_deref() == Some(&source.tag)
            && probe::check_full(&resp)? == Some(self.total)
        {
            if wide {
                return Ok(StreamEnd::Narrower);
            }
            drop(resp);
            resp = request()
                .await
                .map_err(reqwest::Error::without_url)
                .context("Could not request a file segment")?;
        }
        // A server can ask for a wait on either response. Never switch
        // immediately to an unconditional GET in that case.
        if matches!(resp.status().as_u16(), 200 | 416)
            && !resp.headers().contains_key(reqwest::header::RETRY_AFTER)
        {
            return Err(anyhow!(RangeLost));
        }
        probe::check_range(&resp, rest.start, rest.end, self.total, Some(&source.tag))?;
        let header_wait = sent.elapsed();
        self.pool.gaming.observe(resp.url(), header_wait);
        if self.pool.acceleration.smart_ranges.load(Relaxed) {
            block.headers_after(header_wait);
        }
        ensure!(
            resp.url().as_str() == source.url,
            "A segment redirected to a different file"
        );
        if let Some(capture) = self.capture {
            capture.check(probe::media_type(resp.headers())?, Some(self.total))?;
        }
        #[cfg(windows)]
        let mut file = OpenOptions::new().write(true).open(self.path)?;
        #[cfg(unix)]
        let mut file = unix_fs::reopen_partial(self.path, _partial)?;
        file.seek(SeekFrom::Start(rest.start))?;
        Target {
            file,
            progress: self.live,
            counter,
            expected: Some(rest.length()),
            pool: self.pool,
            part: Some((block, rest.end)),
        }
        .write_stream(resp, Some(permit))
        .await
    }

    /// Receive speculative bytes in isolation. Never let the second request
    /// write to the file or report progress before it has won the race.
    async fn race_tail(&self, source: &Source, span: Span) -> Result<Vec<u8>> {
        let mut response = source
            .client
            .get(&source.url)
            .header(RANGE, format!("bytes={}-{}", span.start, span.end))
            .header(IF_RANGE, &source.tag)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        probe::check_range(
            &response,
            span.start,
            span.end,
            self.total,
            Some(&source.tag),
        )?;
        ensure!(
            response.url().as_str() == source.url,
            "Mirror changed during a race"
        );
        if let Some(guard) = self.capture {
            guard.check(probe::media_type(response.headers())?, Some(self.total))?;
        }
        let mut data = Vec::with_capacity(span.length() as usize);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                self.pool.effective_rate() == 0,
                "A new rate cap ended the race"
            );
            ensure!(
                data.len() + chunk.len() <= span.length() as usize,
                "Oversized mirror response"
            );
            data.extend_from_slice(&chunk);
        }
        ensure!(data.len() as u64 == span.length(), "Short mirror response");
        Ok(data)
    }

    fn save_tail(
        &self,
        partial: &File,
        block: &Block,
        span: Span,
        mut data: Vec<u8>,
    ) -> Result<()> {
        let left = block.request(None).context("No bytes remaining")?;
        ensure!(
            left.end == span.end && left.start >= span.start,
            "Final range changed"
        );
        // The original may have made progress before the alternate finished.
        data.drain(..(left.start - span.start) as usize);
        #[cfg(windows)]
        let mut file = {
            let _ = partial;
            OpenOptions::new().write(true).open(self.path)?
        };
        #[cfg(unix)]
        let mut file = unix_fs::reopen_partial(self.path, partial)?;
        file.seek(SeekFrom::Start(left.start))?;
        Target {
            file,
            progress: self.live,
            counter: &block.written,
            expected: Some(left.length()),
            pool: self.pool,
            part: Some((block, left.end)),
        }
        .flush(&mut data)
    }

    async fn download(
        &self,
        streams: &mut Streams,
        cancel: &CancellationToken,
        turn: &mut Turn<'_>,
        probe_time: Duration,
    ) -> Result<()> {
        let (max, mut ceiling) = streams.limits(self.pool, &self.origin);
        let features = &self.pool.acceleration;
        // A retry and an explicit cap already have their own pacing rules.
        let tunable = max == ceiling && self.pool.effective_rate() == 0;
        let smart = tunable && !streams.single && features.smart_ranges.load(Relaxed);
        let normal = Plan::normal_size(self.total);
        let seed = if tunable && max >= 4 {
            features.recall(&self.origin, ceiling)
        } else {
            None
        };
        let side = self.path.with_file_name("ranges.json");
        let fingerprint = resource_key(&self.job.url, &self.meta.final_url, self.tag);
        let reusable = Plan::load(&side).filter(|p| {
            (p.matches(self.tag, self.total, &fingerprint)
                || self.job.renewal.as_ref().is_some_and(|proof| {
                    proof.matches_previous(p, &fingerprint, self.tag, self.total)
                }))
                && fs::symlink_metadata(self.path).is_ok_and(|f| f.len() == self.total)
                && p.identity.is_some_and(|id| {
                    id[1..] != [0, 0] && work::file_id(self.path).ok() == Some(id)
                })
        });
        ensure!(
            self.job.renewal.is_none() || self.job.done == 0 || reusable.is_some(),
            "The partial file changed after the link was verified. Add a copy to start over."
        );
        // The first GET already measured connection setup and response
        // delay. On slow starts, spend fewer round trips on a fresh file.
        // Keep the same independent checkpoints for every resumed download.
        let mut request_limit = if smart
            && probe_time >= Duration::from_millis(100)
            && self.total > normal.saturating_mul(max as u64)
            && self.job.mirrors.is_empty()
            && !Sources::automatic(self, max)
            && seed.is_none()
        {
            normal.max(16 * 1024 * 1024)
        } else {
            normal
        };
        let mut plan = reusable.unwrap_or_else(|| {
            Plan::new(
                self.tag.into(),
                self.total,
                max,
                fingerprint.clone(),
                request_limit,
            )
        });
        request_limit =
            request_limit.min(plan.spans.iter().map(Span::length).max().unwrap_or(normal));
        plan.resource = fingerprint;
        let saved = plan.saved.iter().sum::<u64>();
        #[cfg(windows)]
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.path)?;
        #[cfg(unix)]
        let file = if saved == 0 {
            unix_fs::open_partial(self.path)?
        } else {
            let file = unix_fs::open_saved_partial(self.path)?;
            ensure!(
                plan.identity == Some(work::opened_file_id(&file)?)
                    && file.metadata()?.len() == self.total,
                "The partial file changed after the resume points were checked"
            );
            file
        };
        if saved == 0 {
            invalidate(&side)?;
            file.set_len(0)?;
            ensure_space(self.path, self.total)?;
            file.set_len(self.total)
                .context("Could not allocate disk space")?;
            #[cfg(windows)]
            let id = work::file_id(self.path)?;
            #[cfg(unix)]
            let id = work::opened_file_id(&file)?;
            plan.identity = Some(id);
            work::write_json(&side, &plan)?;
        }
        let mut blocks = plan
            .spans
            .iter()
            .zip(&plan.saved)
            .enumerate()
            .map(|(i, (&span, &saved))| Block::new(i, span, saved))
            .collect::<Vec<_>>();
        let preview = instant::register(&self.live.get(), self.path, &file, self.total, &blocks);
        let mut pending = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| (b.remaining() != 0).then_some(i))
            .collect::<VecDeque<_>>();
        // Don't serialize a healthy mirror behind a stalled one. Overlap
        // only when every user-provided URL can still be checked at once
        // alongside at least one primary request, including during tuning.
        let mut tuner = if tunable {
            Tuner::new(max, pending.len())
        } else {
            None
        };
        let manual = !self.job.mirrors.is_empty();
        let overlap = smart && self.job.mirrors.len() < tuner.as_ref().map_or(max, |t| t.lanes);
        let mut sources = Sources::discover(self, max, pending.len());
        let verify_first = manual && !overlap && sources.checking;
        const CHECKING: &str = "Checking alternate links…";
        self.live.update(|j| {
            j.status = Status::Downloading;
            if verify_first {
                j.note = Some(CHECKING.into());
            }
            j.done = saved;
            j.connections = 0;
            j.matched_mirrors = sources.len() - 1;
            j.resumable = true;
            j.parts = plan
                .spans
                .iter()
                .zip(&plan.saved)
                .map(|(s, n)| *n as f32 / s.length() as f32)
                .collect();
        });
        let mut balancer = Balancer::default();
        let mut tasks = FuturesUnordered::new();
        struct Winner {
            index: usize,
            span: Span,
            data: Vec<u8>,
        }
        let mut race = FuturesUnordered::new();
        let metrics = &self.live.connections.1;
        let mut retry: Option<(usize, anyhow::Error)> = None;
        let mut checkpoint: Option<Checkpoint> = None;
        let mut remembered = 0;
        if let Some(t) = &mut tuner
            && sources.unassisted()
            && let Some(count) = seed
        {
            remembered = count;
            t.seed(count);
        }
        let mut learned = None;
        let mut lanes = tuner.as_ref().map_or(max, |t| t.lanes);
        let quick_start = smart && remembered == 0 && sources.unassisted();
        metrics.start(lanes, ceiling, remembered);
        metrics.update(|s| s.resume_bytes = Some(saved));
        let mut slots = if manual {
            self.job.mirrors.len().min(max)
        } else {
            (lanes / 2).clamp(1, 2)
        };
        let mut checks = sources.checking.then(|| Sources::checks(self, slots));
        let mut successes = 0;
        let mut refused = 0usize;
        let mut finished = 0usize;
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut balance = tokio::time::interval(Duration::from_millis(200));
        balance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let result = loop {
            let checking = checks.is_some();
            // When every slot is needed for checks, keep listening for
            // pause and live limit changes without starting a payload yet.
            let target = if checking && verify_first {
                0
            } else if checking && sources.len() == 1 {
                // Try to leave a range for the first matching copy.
                let available = lanes.saturating_sub(slots);
                available
                    .min((pending.len() + tasks.len()).saturating_sub(1))
                    .max(1)
            } else if checking {
                lanes.saturating_sub(slots).max(1)
            } else {
                lanes
            };
            let streaming = preview.as_ref().is_some_and(|preview| preview.streaming());
            if request_limit > normal
                && (!features.smart_ranges.load(Relaxed)
                    || streaming
                    || self.pool.effective_rate() != 0)
            {
                request_limit = normal;
            }
            if streaming || self.pool.effective_rate() != 0 {
                race.clear();
                learned = None;
            } else if !features.endgame.load(Relaxed) {
                race.clear();
            }
            if let Some(preview) = &preview {
                preview.prioritize(&mut blocks, &mut pending);
            }
            while tasks.len() < target
                && retry.is_none()
                && (streams.single || !streams.preference.has_changed().unwrap_or(false))
            {
                let Some(&index) = pending.front() else {
                    break;
                };
                let Some((origin, source, permit)) = sources.admit(turn, &blocks[index]) else {
                    break;
                };
                pending.pop_front();
                let block = blocks[index].clone();
                if features.predictive.load(Relaxed)
                    && !streaming
                    && sources.len() > 1
                    && !checking
                    && pending.len() < 2 * target
                    && blocks.len() < adaptive::MAX_BLOCKS
                    && self.pool.effective_rate() == 0
                    && !turn.contended()
                    && let Some(suffix) = balancer.predict(&block, origin)
                {
                    pending.push_back(blocks.len());
                    blocks.push(suffix);
                    metrics.update(|s| s.splits += 1);
                }
                let stop = balancer.start(index, &block, origin);
                let size = if streaming {
                    Some(balancer.preview_size(origin))
                } else {
                    tuner.as_mut().and_then(|t| t.request_size(tasks.len()))
                };
                let size = Some(size.unwrap_or(request_limit).min(request_limit));
                let partial = &file;
                tasks.push(async move {
                    let _connection = self.live.connections.track(index, &block);
                    let outcome = tokio::select! {
                        biased;
                        _ = stop.cancelled() => None,
                        result = self.fetch(partial, &block, &source, &permit, size) => match result {
                            Ok(StreamEnd::Shared) => None,
                            Ok(end) => Some(Ok(end)),
                            Err(error) => Some(Err(error)),
                        },
                        _ = permit.lend_if_stalled(self.pool, &block) => None,
                    };
                    (index, origin, outcome)
                });
            }
            let queued = tasks.len() < target && !pending.is_empty() && retry.is_none();
            if !queued {
                turn.withdraw();
            }
            let sharing_site = tasks.len() < ceiling
                && !pending.is_empty()
                && !checking
                && retry.is_none()
                && turn.contended();
            metrics.update(|s| {
                s.lanes = lanes;
                s.ceiling = ceiling;
                s.sharing_site = sharing_site;
                s.range_kib = if request_limit > normal {
                    request_limit / 1024
                } else {
                    0
                };
                s.checking_mirrors = checking;
                if !features.shadow.load(Relaxed) {
                    s.shadow_lanes = 0;
                    s.shadow_bps = 0;
                }
            });
            self.live.update(|j| {
                const WAITING: &str = "Waiting for a connection to this site";
                j.connections = tasks.len() + race.len();
                if !checking && j.note.as_deref() == Some(CHECKING) {
                    j.note = None;
                }
                if queued && tasks.is_empty() && j.note.is_none() {
                    j.note = Some(WAITING.into());
                } else if !tasks.is_empty() && j.note.as_deref() == Some(WAITING) {
                    j.note = None;
                }
            });
            let waiting_for_mirror = checking && manual && (verify_first || retry.is_some());
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Ok(()),
                _ = streams.preference.changed(), if !streams.single => {
                    // Add workers immediately. When lowering the limit, let
                    // existing ranges finish without dropping buffered bytes.
                    streams.initial = *streams.preference.borrow_and_update();
                    (lanes, ceiling) = streams.limits(self.pool, &self.origin);
                    if checking && (lanes == 1 || lanes < slots + tasks.len()) {
                        // Drop in-flight checks with their permits before
                        // honoring a lower live connection allowance.
                        checks = None;
                        sources.finish_checks();
                    }
                    // Respect an explicit live choice for this transfer.
                    tuner = None;
                    race.clear();
                    learned = None;
                    turn.retune();
                    successes = 0;
                }
                // Keep polling the verifier's deadline while in-flight
                // requests drain, so its budget permits are always released.
                next = async { checks.as_mut().unwrap().next().await }, if checking => {
                    let Some(candidate) = next else {
                        checks = None;
                        sources.finish_checks();
                        let head_start = blocks.iter().map(|b| b.done()).sum::<u64>().saturating_sub(saved);
                        metrics.update(|s| s.head_start = head_start);
                        continue;
                    };
                    // Overlap reserves exactly one slot per manual URL. A
                    // finished check releases its slot, even on a mismatch.
                    if manual && !verify_first {
                        slots -= 1;
                    }
                    if let Some(source) = candidate && (retry.is_none() || manual) {
                        let matched = sources.accept(source);
                        self.live.update(|j| j.matched_mirrors = matched);
                        if let Some((failed, _)) = retry.take() {
                            // The last working source may have failed while
                            // another user-supplied link was being checked.
                            sources.retire(failed);
                            refused = 0;
                        }
                    }
                }
                _ = turn.wait(), if queued => {}
                item = race.next(), if !race.is_empty() => {
                    if let Some(Some(Winner { index, span, data })) = item
                        && features.endgame.load(Relaxed)
                        && self.pool.effective_rate() == 0 && !cancel.is_cancelled()
                        && tasks.len() == 1 && pending.is_empty() && blocks[index].remaining() > 0
                    {
                        // Drop the only other writer before committing any data.
                        tasks.clear();
                        let result = self.save_tail(&file, blocks[index].as_ref(), span, data);
                        if result.is_ok() { metrics.update(|s| s.wins += 1); }
                        break result;
                    }
                }
                _ = balance.tick(), if retry.is_none() && !tasks.is_empty() && tasks.len() < target && race.is_empty()
                    && pending.is_empty() && self.pool.effective_rate() == 0 => {
                    if features.endgame.load(Relaxed) && !streams.raced && !streaming && !checking
                        && sources.len() > 1 && !turn.contended()
                        && let Some((index, origin, span)) = balancer.delayed(&blocks, self.total, Instant::now())
                        && let Some((source, permit)) = sources.race(turn, origin)
                    {
                        streams.raced = true;
                        metrics.update(|s| s.races += 1);
                        race.push(async move {
                            let _permit = permit;
                            let outcome = tokio::time::timeout(
                                Duration::from_secs(3), self.race_tail(&source, span)
                            ).await;
                            outcome.ok()?.ok().map(|data| Winner { index, span, data })
                        });
                    } else if sources.has_spare(turn)
                        && let Some(suffix) = balancer.assist(
                            &blocks,
                            Instant::now(),
                            features.predictive.load(Relaxed) && !streaming && !checking && !turn.contended(),
                        )
                    {
                        if let Some(source) = balancer.preferred { sources.prefer(source); }
                        pending.push_back(blocks.len());
                        blocks.push(suffix);
                        self.live.update(|j| j.assists = j.assists.saturating_add(1));
                    }
                }
                _ = tick.tick() => {
                    if let Some(t) = &mut tuner
                        && !checking && retry.is_none() && !pending.is_empty() {
                        let comparable = self.pool.effective_rate() == 0 && !turn.contended() && !streaming;
                        let done = blocks.iter().map(|block| block.done()).sum();
                        // Observe contention even on the immediate tick.
                        // The site budget holds room for pending probes and
                        // wakes this file if a peer pauses during startup.
                        t.observe(Instant::now(), done, tasks.len(), comparable);
                        lanes = t.lanes;
                        if let Some(samples) = t.trial_result.take() {
                            if features.shadow.load(Relaxed) { metrics.update(|s| s.simulate(samples)); }
                            if sources.unassisted() {
                                learned = Some(lanes);
                            }
                        } else if !comparable {
                            learned = None;
                        }
                    }
                    if checkpoint.as_ref().is_some_and(|h|!h.is_finished()){continue;}
                    if let Some(h) = checkpoint.take() {
                        match h.await?? {
                            CheckpointStatus::Saved(saved) => {plan.saved = saved; self.live.update(|j| j.note = None);}
                            CheckpointStatus::MissingMap(_) => self.live.update(|j| j.note = Some("Could not save resume points. Retrying soon.".into())),
                        }
                    }
                    checkpoint = plan.checkpoint(&file, &side, &blocks, metrics)?;
                },
                item = tasks.next(), if !tasks.is_empty() || (!queued && !waiting_for_mirror) => {
                    race.clear();
                    let Some((index, source, result)) = item else {
                        break retry.map_or(Ok(()), |(_, error)| Err(error));
                    };
                    let block = &blocks[index];
                    let completed = matches!(result, Some(Ok(StreamEnd::Complete)));
                    balancer.finish(index, block, completed, source);
                    sources.finish(block, completed, self.pool.effective_rate() == 0);
                    match result {
                    None => {
                        if let Some(faster) = balancer.preferred { sources.prefer(faster); }
                        pending.push_front(index);
                    }
                    Some(Ok(StreamEnd::Narrower)) => {
                        request_limit = normal;
                        pending.push_front(index);
                    }
                    Some(Ok(_))=>{
                        sources.prefer(source);
                        // A measured trial request may cover just the first
                        // part of a block. Continue at its first unwritten byte.
                        if block.remaining() > 0 { pending.push_front(index); }
                        if quick_start && lanes < ceiling && tasks.len() + 1 == lanes
                            && !pending.is_empty() && !streaming && retry.is_none()
                            && features.smart_ranges.load(Relaxed)
                            && self.pool.effective_rate() == 0 && !turn.contended()
                            && let Some(t) = &mut tuner
                            && t.short_transfer(Instant::now(), blocks.iter().map(|b| b.done()).sum(), self.total)
                        {
                            lanes = t.lanes;
                        }
                        if features.predictive.load(Relaxed) && !streaming && !checking
                            && retry.is_none() && self.pool.effective_rate() == 0 && !turn.contended()
                        {
                            // Keep the baseline across a partial last wave.
                            // Another lane may be free just milliseconds later.
                            if pending.len() >= target {
                                balancer.sample_busy(&blocks, Instant::now());
                            } else if pending.is_empty() && tasks.len() + 1 == target {
                                // Evaluate the first free slot as soon as it
                                // opens, then resume the normal tick cadence.
                                balance.reset_immediately();
                            }
                        }
                        finished += 1;
                        successes += 1;
                        if tuner.is_none() && successes >= 2 * lanes && lanes < ceiling {
                            lanes += 1;
                            successes = 0;
                        }
                    },
                    Some(Err(ref e)) if (source != 0 || crate::retry::retryable(e) || self.reprobe(e, lanes))
                        && sources.retire(source) => {
                        // Resume only the unfinished bytes on a surviving source.
                        turn.withdraw();
                        if block.remaining() > 0 { pending.push_front(index); }
                    }
                    // Preserve the other in-flight ranges. A retry starts at
                    // the first unwritten byte with fewer connections.
                    Some(Err(e)) if self.reprobe(&e, lanes) || crate::retry::retryable(&e) => {
                        if checking && manual && block.remaining() > 0 {
                            pending.push_front(index);
                        }
                        let error = if self.reprobe(&e, lanes) {
                            let mode = if self.job.url == self.meta.final_url {
                                refused += 1;
                                Reprobe::Single
                            } else { Reprobe::Refresh };
                            e.context(mode)
                        } else {
                            if throttled(&e) { refused += 1; }
                            e
                        };
                        // Other lanes drain after an error. A late response
                        // must not shorten an already requested server wait.
                        let prior = retry.as_ref().and_then(|(_, e)| e.downcast_ref::<probe::Wait>());
                        let wait = error.downcast_ref::<probe::Wait>();
                        if retry.is_none() || wait.map(|w| w.0) > prior.map(|w| w.0)
                            || (prior.is_none() && error.is::<Reprobe>()) {
                            retry = Some((source, error));
                        }
                    }
                    Some(Err(e)) if e.is::<RangeLost>()
                        && retry.as_ref().is_some_and(|(_, e)| e.is::<probe::Wait>()) => {
                        // RangeLost would immediately issue an unconditional
                        // GET. A queued retry will probe the representation.
                        if checking && manual && block.remaining() > 0 {
                            pending.push_front(index);
                        }
                    }
                    Some(Err(e))=>break Err(e),
                    }
                }
            }
        };
        turn.withdraw();
        drop(tasks);
        drop(race);
        drop(checks);
        metrics.update(|s| s.checking_mirrors = false);
        // A mix of successful and refused lanes is evidence of a request
        // limit. A dead network or an outright denial must not train this.
        if finished > 0
            && refused > 0
            && lanes > 1
            && sources.unassisted()
            && !cancel.is_cancelled()
        {
            self.pool.remember_limit(
                self.origin.clone(),
                lanes.saturating_sub(refused).clamp(1, finished),
            );
        }
        let complete = blocks.iter().all(|block| block.remaining() == 0);
        if complete && result.is_ok() && !cancel.is_cancelled() {
            saving(self.live);
        }
        if let Some(h) = checkpoint
            && let CheckpointStatus::Saved(saved) = h.await??
        {
            plan.saved = saved;
        }
        // A completed, durable file no longer requires its resume map.
        // A partial or paused transfer still needs an accurate one.
        if let Some(h) = plan.checkpoint(&file, &side, &blocks, metrics)?
            && let CheckpointStatus::MissingMap(e) = h.await??
            && (!complete || cancel.is_cancelled())
        {
            return Err(e);
        }
        result?;
        ensure!(
            cancel.is_cancelled() || complete,
            "Incomplete segment coverage"
        );
        if let Some(count) = learned
            && complete
            && !cancel.is_cancelled()
            && !streams.preference.has_changed().unwrap_or(true)
        {
            features.remember(&self.origin, ceiling, count);
        }
        #[cfg(unix)]
        unix_fs::check_path(self.path, &file)?;
        Ok(())
    }

    fn reprobe(&self, error: &anyhow::Error, lanes: usize) -> bool {
        match status(error) {
            // Check the public original link again for an expired redirect.
            // Also try a single lane when a server refuses parallel transfers.
            Some(403) if lanes > 1 => true,
            Some(400 | 401 | 403 | 404 | 410) => self.job.url != self.meta.final_url,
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

pub(crate) fn expired(error: &anyhow::Error) -> bool {
    matches!(status(error), Some(400 | 401 | 403 | 404 | 410))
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
    let len = open_regular(path)?.read(&mut bytes)?;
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
    let original = reqwest::Url::parse(&job.url)?;
    let mut turn = Turn::new(pool);
    turn.starting(original.origin());
    let started = Instant::now();
    let (meta, response) = tokio::select! {
        _=cancel.cancelled()=>anyhow::bail!("Paused"),
        r=probe::open(&pool.client,&job.url)=>r?,
    };
    let probe_time = started.elapsed();
    if let Some(proof) = &job.renewal
        && job.done > 0
    {
        ensure!(
            meta.ranges
                && meta
                    .validator
                    .as_ref()
                    .zip(meta.total)
                    .is_some_and(|(tag, size)| proof.accepts(
                        &resource_key(&job.url, &meta.final_url, tag),
                        tag,
                        size
                    )),
            "The new link has changed. Your saved progress was kept."
        );
    }
    let name = if job.custom_name {
        job.name.clone()
    } else {
        names::response_name(
            &original,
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
        turn.starting(origin.clone());
        let session = SegmentSession {
            meta: &meta,
            live,
            pool,
            path: &path,
            tag,
            total,
            capture,
            job,
            origin,
        };
        match session
            .download(streams, cancel, &mut turn, probe_time)
            .await
        {
            Ok(()) => {
                if !cancel.is_cancelled() {
                    check_attachment(&path, &name, check_bytes)?;
                }
                return Ok((path, name));
            }
            Err(e) if e.is::<RangeLost>() && job.renewal.is_none() => {
                live.update(|j| {
                    j.note = Some("The file changed. Restarting with a single connection.".into())
                });
            }
            Err(e) => return Err(e),
        }
    }
    drop(turn);
    // A full GET never appends to an old partial. Discard the old checkpoint
    // before truncating, even if the new response has exactly the same length.
    let single = async {
        live.connections.1.start(1, 1, 0);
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
        #[cfg(windows)]
        let file = File::create(&path)?;
        #[cfg(unix)]
        let file = {
            let file = unix_fs::open_partial(&path)?;
            file.set_len(0)?;
            file
        };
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
        let file = if let Some(response) = response {
            let count = AtomicU64::new(0);
            let mut target = Target {
                file,
                progress: live,
                counter: &count,
                expected: length,
                pool,
                part: None,
            };
            target.write_stream(response, None).await?;
            target.file
        } else {
            file
        };
        Ok::<_, anyhow::Error>(file)
    };
    let file = tokio::select! {
        _ = cancel.cancelled() => anyhow::bail!("Paused"),
        result = single => result?,
    };
    saving(live);
    // Join outside the cancellation select. No disk work can outlive the
    // transfer or race a resume or cleanup of the same staging path.
    tokio::task::spawn_blocking(move || {
        file.sync_all()?;
        #[cfg(unix)]
        unix_fs::check_path(&path, &file)?;
        drop(file);
        check_attachment(&path, &name, check_bytes)?;
        Ok((path, name))
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_flushed_file_with_a_saved_map_advances_the_resume_point() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("ranges.json");
        let metrics = acceleration::Metrics::default();
        metrics.start(1, 1, 0);
        let mut plan = Plan::new("tag".into(), 12, 1, "file".into(), 12);
        plan.saved[0] = 5;
        assert!(matches!(
            plan.clone().commit(Ok(()), &path, &metrics)?,
            CheckpointStatus::Saved(_)
        ));
        plan.saved[0] = 12;
        let failure = io::Error::other("simulated disk write failure");
        assert!(plan.clone().commit(Err(failure), &path, &metrics).is_err());
        assert_eq!(Plan::load(&path).unwrap().saved, [5]);
        assert!(matches!(
            plan.commit(Ok(()), root.path(), &metrics)?,
            CheckpointStatus::MissingMap(_)
        ));
        assert_eq!(metrics.snapshot().unwrap().resume_bytes, Some(5));
        Ok(())
    }
    #[test]
    fn server_limits_respect_the_user_ceiling_and_expire() -> Result<()> {
        let pool = Pool::new(crate::client::build()?, 0, 8);
        let origin = reqwest::Url::parse("https://public.test/f?token=value")?.origin();
        let other = reqwest::Url::parse("https://public.test:444/f")?.origin();
        assert_eq!(pool.connection_limit(&origin, 8), 8);
        pool.remember_limit(origin.clone(), 2);
        pool.remember_limit(origin.clone(), 4);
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
            let mut p = Plan::new("t".into(), n, 8, "s".into(), Plan::normal_size(n));
            assert!(p.matches("t", n, "s"));
            assert!(!p.matches("t", n, "other"));
            assert!(!p.matches("next", n, "s"));
            p.saved[0] = p.spans[0].length() + 1;
            assert!(!p.matches("t", n, "s"));
        }
    }
}
