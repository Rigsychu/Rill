//! In-progress playback uses live, committed byte ranges, never the length
//! of the preallocated file. A registration lasts for one transfer attempt.
use super::{Block, adaptive::MAX_BLOCKS, open_regular};
use crate::{
    model::{Job, Status},
    work,
};
use anyhow::{Context, Result, ensure};
use librqbit::ManagedTorrent;
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MIN_SPLIT: u64 = 256 * 1024;
const HEADER: u64 = 12;
const WINDOW: Duration = Duration::from_secs(20);
static STREAMS: LazyLock<Mutex<HashMap<Uuid, Weak<Stream>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

enum Input {
    // This handle has a separate cursor from every writer. Never reopen a
    // staging path in response to a webview request.
    Http(Mutex<File>),
    Torrent(Weak<ManagedTorrent>),
}

struct Stream {
    id: Uuid,
    total: u64,
    name: String,
    input: Input,
    stopped: CancellationToken,
    blocks: Mutex<Vec<Arc<Block>>>,
    demand: Mutex<Option<(Instant, u64)>>,
}

pub(crate) struct Playback(Arc<Stream>);

impl Drop for Playback {
    fn drop(&mut self) {
        self.0.stopped.cancel();
        let mut streams = STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        if streams
            .get(&self.0.id)
            .is_some_and(|s| s.ptr_eq(&Arc::downgrade(&self.0)))
        {
            streams.remove(&self.0.id);
        }
    }
}

// A whole-file digest must pass before exposing *any* bytes to a decoder.
fn eligible(job: &Job) -> bool {
    job.expected.is_none()
        && job
            .torrent
            .as_ref()
            .is_none_or(|t| !t.multi && t.files == 1)
        && job.quality.is_none()
        && job.zip.is_none()
        && job.media.is_none()
        && job.name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(ext.to_ascii_lowercase().as_str(), "mp4" | "m4v" | "webm")
        })
}

pub(super) fn register(
    job: &Job,
    path: &Path,
    writer: &File,
    total: u64,
    blocks: &[Arc<Block>],
) -> Option<Playback> {
    if !eligible(job) || job.torrent.is_some() || total < HEADER || !work::regular(path).ok()? {
        return None;
    }
    let file = open_regular(path).ok()?;
    let identity = work::opened_file_id(writer).ok()?;
    if identity[1..] == [0, 0]
        || work::opened_file_id(&file).ok()? != identity
        || file.metadata().ok()?.len() != total
    {
        return None;
    }
    Some(attach(job, total, Input::Http(Mutex::new(file)), blocks))
}

pub(crate) fn register_torrent(job: &Job, handle: &Arc<ManagedTorrent>) -> Option<Playback> {
    let total = job.total?;
    if !eligible(job) || job.torrent.is_none() || total < HEADER {
        return None;
    }
    Some(attach(
        job,
        total,
        Input::Torrent(Arc::downgrade(handle)),
        &[],
    ))
}

fn attach(job: &Job, total: u64, input: Input, blocks: &[Arc<Block>]) -> Playback {
    let stream = Arc::new(Stream {
        id: job.id,
        name: job.name.clone(),
        total,
        input,
        stopped: CancellationToken::new(),
        blocks: Mutex::new(blocks.to_vec()),
        demand: Mutex::new(None),
    });
    STREAMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(job.id, Arc::downgrade(&stream));
    Playback(stream)
}

impl Playback {
    fn position(&self) -> Option<u64> {
        self.0
            .demand
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .filter(|(at, _)| at.elapsed() < WINDOW)
            .map(|(_, pos)| pos)
    }

    pub(super) fn streaming(&self) -> bool {
        self.position().is_some()
    }

    pub(super) fn prioritize(&self, blocks: &mut Vec<Arc<Block>>, pending: &mut VecDeque<usize>) {
        let mut map = self.0.blocks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = self.position() {
            // Even on a suffix request, fill the format signature first.
            let pos = if map.first().is_some_and(|b| b.done() < HEADER) {
                0
            } else {
                pos
            };
            // A seek may land far inside an unfinished 8+ MiB block. Only
            // split its unwritten suffix on the single owning scheduler.
            if blocks.len() < MAX_BLOCKS
                && let Some(block) = blocks.iter().find(|block| {
                    let s = block.span();
                    s.start <= pos && pos <= s.end
                })
            {
                let start = block.span().start + block.done();
                let keep = pos
                    .saturating_sub(start)
                    .min(block.remaining().saturating_sub(MIN_SPLIT));
                if keep >= MIN_SPLIT {
                    let tail = block.split(keep);
                    pending.push_front(blocks.len());
                    blocks.push(tail);
                }
            }
            // Keep the next requested bytes first, then read ahead in file
            // order. No parallelism or rate-limit exemption for playback.
            let next = pending
                .iter()
                .enumerate()
                .filter_map(|(i, &idx)| {
                    let s = blocks[idx].span();
                    (s.end >= pos).then_some((s.start, i))
                })
                .min();
            if let Some((_, i)) = next
                && i > 0
            {
                let index = pending.remove(i).expect("index from pending");
                pending.push_front(index);
            }
        }
        // The adaptive scheduler can also append out-of-order helpers.
        if map.len() < blocks.len() {
            let count = map.len();
            map.extend_from_slice(&blocks[count..]);
            map.sort_unstable_by_key(|b| b.span().start);
        }
    }
}

/// A read capability for precisely one running attempt. Dropping the owning
/// registration invalidates readers even if the same job ID is retried.
#[derive(Clone)]
pub struct Reader(Arc<Stream>);

impl Reader {
    pub fn open(job: &Job, start: u64) -> Option<Self> {
        if !eligible(job) || !job.resumable || job.status != Status::Downloading {
            return None;
        }
        let stream = STREAMS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&job.id)?
            .upgrade()?;
        if job.total != Some(stream.total) || job.name != stream.name || start >= stream.total {
            return None;
        }
        if matches!(stream.input, Input::Torrent(_)) != job.torrent.is_some() {
            return None;
        }
        *stream.demand.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), start));
        Some(Self(stream))
    }

    fn contiguous(&self, start: u64) -> u64 {
        let blocks = self.0.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let offset = blocks
            .partition_point(|b| b.span().start <= start)
            .saturating_sub(1);
        let mut cursor = start;
        for block in &blocks[offset..] {
            let span = block.span();
            if span.start > cursor {
                break;
            }
            cursor = cursor.max(span.start + block.done());
            if cursor <= span.end {
                break;
            }
        }
        cursor - start
    }

    pub fn active(&self) -> bool {
        !self.0.stopped.is_cancelled()
    }

    pub fn available(&self, start: u64) -> u64 {
        if !self.active() || self.contiguous(0) < HEADER {
            return 0;
        }
        self.contiguous(start)
    }

    /// Only call from a blocking worker. Validate both the container header
    /// and the entire requested interval before touching the decoder.
    pub fn read(&self, start: u64, len: usize) -> Result<Vec<u8>> {
        ensure!(
            (1..=2 * 1024 * 1024).contains(&len) && len as u64 <= self.available(start),
            "Waiting for data"
        );
        let Input::Http(file) = &self.0.input else {
            anyhow::bail!("Expected HTTP");
        };
        let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            file.metadata()?.len() == self.0.total,
            "Media length changed"
        );
        file.rewind()?;
        let mut header = [0; HEADER as usize];
        file.read_exact(&mut header)?;
        self.check_header(&header)?;
        file.seek(SeekFrom::Start(start))?;
        let mut data = vec![0; len];
        file.read_exact(&mut data)?;
        ensure!(self.active(), "This download stopped");
        Ok(data)
    }

    /// Use the torrent client's piece-aware stream for both verification
    /// and seek priority. Never read from the staged payload directly.
    pub async fn torrent_bytes(&self, start: u64, len: usize) -> Result<Vec<u8>> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};
        let Input::Torrent(torrent) = &self.0.input else {
            anyhow::bail!("Expected torrent");
        };
        ensure!(
            (1..=256 * 1024).contains(&len) && self.0.total.saturating_sub(start) >= len as u64,
            "Invalid range"
        );
        tokio::select! {
            biased;
            _ = self.0.stopped.cancelled() => anyhow::bail!("This download stopped"),
            result = async {
                let mut file = torrent.upgrade().context("Torrent stopped")?.stream(0).await?;
                ensure!(file.seek(SeekFrom::End(0)).await? == self.0.total, "Media length changed");
                file.rewind().await?;
                let mut header = [0; HEADER as usize];
                file.read_exact(&mut header).await?;
                self.check_header(&header)?;
                file.seek(SeekFrom::Start(start)).await?;
                let mut data = vec![0; len];
                file.read_exact(&mut data).await?;
                ensure!(self.active(), "This download stopped");
                Ok(data)
            } => result
        }
    }

    fn check_header(&self, header: &[u8; HEADER as usize]) -> Result<()> {
        if self.0.name.to_ascii_lowercase().ends_with(".webm") {
            ensure!(
                header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]),
                "Expected WebM"
            );
        } else {
            ensure!(&header[4..8] == b"ftyp", "Expected MP4");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Add, Settings},
        ranges::{self, Span},
    };
    use std::io::Write;
    use std::sync::atomic::Ordering::Relaxed;

    fn video(folder: &Path, total: u64) -> Result<Job> {
        let mut job = Add {
            urls: "https://example.org/clip.mp4".into(),
            folder: Some(folder.to_owned()),
            ..Default::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        job.status = Status::Downloading;
        job.resumable = true;
        job.total = Some(total);
        Ok(job)
    }

    #[test]
    fn never_read_gaps_changed_files_or_retired_attempts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut job = video(dir.path(), 64)?;
        let path = dir.path().join("clip.part");
        let mut file = File::create(&path)?;
        file.set_len(64)?;
        file.seek(SeekFrom::Start(32))?;
        file.write_all(b"verified tail")?;
        let blocks = vec![
            Block::new(0, Span { start: 0, end: 31 }, 0),
            Block::new(1, Span { start: 32, end: 63 }, 13),
        ];
        let wrong_file = File::create(dir.path().join("wrong.part"))?;
        assert!(register(&job, &path, &wrong_file, 64, &blocks).is_none());
        let preview = register(&job, &path, &file, 64, &blocks).unwrap();
        let reader = Reader::open(&job, 32).unwrap();
        assert_eq!(reader.available(32), 0);
        blocks[0].written.store(12, Relaxed);
        assert!(reader.read(32, 1).is_err()); // invalid MP4 signature
        file.rewind()?;
        file.write_all(b"\0\0\0\x18ftypisom")?;
        assert_eq!(reader.available(0), 12);
        assert_eq!(reader.available(15), 0);
        assert!(reader.read(10, 3).is_err());
        assert_eq!(reader.read(32, 13)?, b"verified tail");
        file.write_all(&[1; 20])?;
        blocks[0].written.store(32, Relaxed);
        assert_eq!(reader.available(1), 44);
        assert_eq!(reader.read(31, 2)?, b"\x01v");
        job.expected = Some("a".repeat(64));
        assert!(Reader::open(&job, 1).is_none());
        assert!(register(&job, &path, &file, 64, &blocks).is_none());
        job.expected = None;
        job.status = Status::Paused;
        assert!(Reader::open(&job, 1).is_none());
        job.status = Status::Downloading;
        drop(preview);
        let _retry = register(&job, &path, &file, 64, &blocks).unwrap();
        assert!(reader.read(32, 1).is_err());
        assert!(Reader::open(&job, 32).is_some());
        Ok(())
    }

    #[test]
    fn seek_steers_only_live_requests_and_keeps_the_checkpoint_valid() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let total = 8 * MIN_SPLIT;
        let job = video(dir.path(), total)?;
        let path = dir.path().join("clip.part");
        let file = File::create(&path)?;
        file.set_len(total)?;
        let mut blocks = vec![
            Block::new(
                0,
                Span {
                    start: 0,
                    end: MIN_SPLIT - 1,
                },
                0,
            ),
            Block::new(
                1,
                Span {
                    start: MIN_SPLIT,
                    end: total - 1,
                },
                HEADER,
            ),
        ];
        let preview = register(&job, &path, &file, total, &blocks).unwrap();
        let mut pending = VecDeque::from([1, 0]);
        assert!(!preview.streaming());
        preview.prioritize(&mut blocks, &mut pending);
        assert_eq!(pending, [1, 0]);
        let target = 4 * MIN_SPLIT;
        let reader = Reader::open(&job, target).unwrap();
        assert!(preview.streaming());
        preview.prioritize(&mut blocks, &mut pending);
        assert_eq!(pending, [0, 1]); // first fill the header
        blocks[0].written.store(HEADER, Relaxed);
        preview.prioritize(&mut blocks, &mut pending);
        assert_eq!(pending, [2, 0, 1]);
        assert_eq!(blocks[2].span().start, target);
        assert_eq!(blocks[1].done(), HEADER);
        assert!(ranges::validate(
            total,
            &blocks.iter().map(|b| b.span()).collect::<Vec<_>>()
        ));
        assert_eq!(reader.available(target), 0);
        blocks[2].written.store(4096, Relaxed);
        assert_eq!(reader.available(target), 4096);
        Ok(())
    }
}
