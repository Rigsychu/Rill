//! HTTP and peer writes share a single pinned staging file. A verified block
//! is immutable, even when a delayed peer sends another piece covering it.
use super::{
    Plan,
    map::{Map, open_input},
};
use crate::{model::Live, work};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio_util::sync::CancellationToken;

// A short final block can never stand in for a full block, even if a
// malformed map gives them the same digest.
type BlockKey = ([u8; 32], usize);

struct Repeat {
    request: usize,
    source: Option<usize>,
}

pub(super) struct Staging {
    pub map: Arc<Map>,
    pub have: Vec<bool>,
    pub done: u64,
    pub reused: u64,
    pub peers: u64,
    pub file: Option<File>,
    repeats: HashMap<BlockKey, Repeat>,
    remaining: usize,
    cancel: CancellationToken,
    live: Live,
}

#[derive(Clone)]
pub(super) struct Shared(pub Arc<Mutex<Staging>>);

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Staging> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn finish_peers(&self) -> Result<()> {
        let mut stage = self.lock();
        let mut buf = vec![0; stage.map.width as usize];
        for i in 0..stage.have.len() {
            if stage.cancel.is_cancelled() || stage.ready() {
                break;
            }
            if stage.needs(i) && !stage.accept_peer_block(i, &mut buf)? {
                break;
            }
        }
        Ok(())
    }

    // Run only on the transfer owner's blocking worker, before starting any
    // sources or after dropping HTTP futures and stopping the peer session.
    // Store offsets, never a cache of downloaded payloads. Sorting by source
    // gives each group one verified read and allows a single scratch buffer.
    pub fn fill_repeats(&self, buffer: &mut Vec<u8>) -> Result<()> {
        let mut copies = {
            let stage = self.lock();
            if stage.done == 0 || stage.done == stage.map.size || stage.repeats.is_empty() {
                return Ok(());
            }
            let mut copies = Vec::new();
            for target in 0..stage.have.len() {
                if stage.cancel.is_cancelled() {
                    return Ok(());
                }
                if !stage.have[target]
                    && let Some(source) = stage.repeat_source(target)
                {
                    copies.push((source, target));
                }
            }
            if copies.is_empty() {
                return Ok(());
            }
            stage.live.update(|j| {
                j.connections = 0;
                j.note = Some("Copying verified Fusion blocks".into());
            });
            copies
        };
        copies.sort_unstable();
        let mut loaded = None;
        for (source, target) in copies {
            let mut stage = self.lock();
            if stage.cancel.is_cancelled() {
                break;
            }
            if stage.have[target] {
                continue;
            }
            if loaded != Some(source) {
                buffer.resize(stage.map.len(source), 0);
                ensure!(
                    stage.valid_on_disk(source, buffer)?,
                    "A saved Fusion block changed"
                );
                loaded = Some(source);
            }
            stage.reuse(target, buffer)?;
        }
        Ok(())
    }
}

fn open_partial(path: &Path) -> Result<File> {
    work::regular(path)?;
    #[cfg(unix)]
    let file = crate::unix_fs::open_partial(path)?;
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?
    };
    ensure!(
        work::regular(path)? && work::opened_file_id(&file)? == work::file_id(path)?,
        "A partial download changed"
    );
    Ok(file)
}

impl Staging {
    pub fn prepare(
        map: Arc<Map>,
        plan: &Plan,
        path: &Path,
        cancel: &CancellationToken,
        live: &Live,
    ) -> Result<Shared> {
        let file = open_partial(path)?;
        let mut stage = Self {
            have: vec![false; map.hashes.len()],
            remaining: map.hashes.len(),
            map,
            file: Some(file),
            done: 0,
            reused: 0,
            peers: 0,
            repeats: HashMap::new(),
            cancel: cancel.clone(),
            live: live.clone(),
        };
        // Recovery needs no trusted bitmap or journal. Hash the bytes again,
        // including after an unclean shutdown, before skipping a request.
        let previous = live.get();
        let available = stage.file()?.metadata()?.len();
        let mut data = vec![0; stage.map.width as usize];
        for i in 0..stage.have.len() {
            let end = i as u64 * stage.map.width + stage.map.len(i) as u64;
            if end > available || cancel.is_cancelled() {
                break;
            }
            if stage.valid_on_disk(i, &mut data)? {
                stage.mark(i);
            }
            if i % 32 == 31 {
                stage.report();
            }
        }
        // Keep the source breakdown after a clean pause. If a partial was
        // changed we no longer know which source supplied the lost blocks.
        if previous.done == stage.done
            && let Some(prior) = previous.fusion
            && prior.reused.saturating_add(prior.peers) <= stage.done
        {
            stage.reused = prior.reused;
            stage.peers = prior.peers;
        }
        let mut missing = stage.group_missing();
        // A later intact occurrence can repair an earlier damaged one.
        // Verify the bytes we actually copy, using the existing scan buffer.
        if stage.done > 0 {
            for i in 0..stage.have.len() {
                if missing.is_empty() || cancel.is_cancelled() {
                    break;
                }
                if stage.have[i]
                    && let Some(index) = missing.remove(&stage.key(i))
                {
                    ensure!(
                        stage.valid_on_disk(i, &mut data)?,
                        "A saved Fusion block changed"
                    );
                    let size = stage.map.len(i);
                    stage.reuse(index, &data[..size])?;
                }
            }
        }
        if let Some(old) = &plan.reuse
            && !missing.is_empty()
            && !cancel.is_cancelled()
        {
            live.update(|j| j.note = Some("Checking reusable blocks".into()));
            let mut source = open_input(old).context("Could not read the selected old file")?;
            let available = source.metadata()?.len();
            let mut pos = 0;
            let mut candidates = 0;
            let tail = stage.map.len(stage.have.len() - 1);
            while pos < available && !missing.is_empty() && !cancel.is_cancelled() {
                let n = (available - pos).min(stage.map.width) as usize;
                source.read_exact(&mut data[..n])?;
                let part = (tail < n && !stage.have[stage.have.len() - 1]).then_some(tail);
                for size in std::iter::once(n).chain(part) {
                    let bytes = &data[..size];
                    let hash: [u8; 32] = Sha256::digest(bytes).into();
                    if !cancel.is_cancelled()
                        && let Some(index) = missing.remove(&(hash, size))
                    {
                        stage.reuse(index, bytes)?;
                    }
                }
                pos += n as u64;
                candidates += 1;
                if candidates % 32 == 0 {
                    stage.report();
                }
            }
        }
        drop(missing);
        let stage = Shared(Arc::new(Mutex::new(stage)));
        stage.fill_repeats(&mut data)?;
        stage.lock().report();
        Ok(stage)
    }

    fn key(&self, index: usize) -> BlockKey {
        (self.map.hashes[index], self.map.len(index))
    }

    // A peer may supply a different occurrence than the one scheduled by HTTP.
    fn group_missing(&mut self) -> HashMap<BlockKey, usize> {
        let mut missing = HashMap::new();
        for i in 0..self.have.len() {
            if self.cancel.is_cancelled() {
                break;
            }
            if !self.have[i] {
                let key = self.key(i);
                let first = *missing.entry(key).or_insert(i);
                if first != i {
                    self.repeats.entry(key).or_insert(Repeat {
                        request: first,
                        source: None,
                    });
                }
            }
        }
        self.remaining = missing.len();
        missing
    }

    fn repeat_source(&self, index: usize) -> Option<usize> {
        self.repeats.get(&self.key(index)).and_then(|r| r.source)
    }

    pub fn needs(&self, index: usize) -> bool {
        !self.have[index] && self.repeat_source(index).is_none()
    }

    pub fn ready(&self) -> bool {
        self.remaining == 0
    }

    pub fn requests(&self) -> VecDeque<usize> {
        (0..self.have.len())
            .take_while(|_| !self.cancel.is_cancelled())
            .filter(|&i| {
                !self.have[i]
                    && self
                        .repeats
                        .get(&self.key(i))
                        .is_none_or(|group| group.request == i && group.source.is_none())
            })
            .collect()
    }

    pub fn valid_on_disk(&mut self, index: usize, buffer: &mut [u8]) -> Result<bool> {
        let bytes = &mut buffer[..self.map.len(index)];
        let start = self.map.width * index as u64;
        let file = self.file()?;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(bytes)?;
        Ok(<[u8; 32]>::from(Sha256::digest(bytes)) == self.map.hashes[index])
    }

    pub fn accept_peer_block(&mut self, index: usize, buffer: &mut [u8]) -> Result<bool> {
        if self.have[index] {
            return Ok(true);
        }
        if !self.valid_on_disk(index, buffer)? {
            return Ok(false);
        }
        self.peers += self.map.len(index) as u64;
        self.mark(index);
        Ok(true)
    }

    pub fn file(&mut self) -> Result<&mut File> {
        self.file
            .as_mut()
            .context("The Fusion transfer has stopped")
    }

    fn mark(&mut self, index: usize) {
        debug_assert!(!self.have[index]);
        self.have[index] = true;
        self.done += self.map.len(index) as u64;
        let key = self.key(index);
        if let Some(repeat) = self.repeats.get_mut(&key) {
            if repeat.source.is_some() {
                return;
            }
            repeat.source = Some(index);
        }
        self.remaining -= 1;
    }

    // Only called with a complete block that has matched its expected digest.
    pub fn store(&mut self, index: usize, bytes: &[u8]) -> Result<()> {
        if self.have[index] {
            return Ok(());
        }
        debug_assert_eq!(self.map.len(index), bytes.len());
        let start = self.map.width * index as u64;
        let file = self.file()?;
        file.seek(SeekFrom::Start(start))?;
        file.write_all(bytes)?;
        self.mark(index);
        Ok(())
    }

    fn reuse(&mut self, index: usize, bytes: &[u8]) -> Result<()> {
        if self.cancel.is_cancelled() || self.have[index] {
            return Ok(());
        }
        self.store(index, bytes)?;
        let previous = self.reused;
        self.reused += bytes.len() as u64;
        // Report across groups, including long runs of distinct pairs.
        let step = (32 * self.map.width).min(8 << 20);
        if self.reused / step != previous / step {
            self.report();
        }
        Ok(())
    }

    pub fn report(&self) {
        self.live.update(|j| {
            j.done = self.done;
            if let Some(fusion) = &mut j.fusion {
                fusion.reused = self.reused;
                fusion.peers = self.peers;
            }
        });
    }

    pub fn close(&mut self, path: &Path, complete: bool) -> Result<()> {
        let file = self.file.take().context("Missing Fusion staging file")?;
        #[cfg(unix)]
        crate::unix_fs::check_path(path, &file)?;
        #[cfg(windows)]
        ensure!(
            work::opened_file_id(&file)? == work::file_id(path)?,
            "The partial file changed"
        );
        if complete && !self.cancel.is_cancelled() {
            ensure!(
                self.done == self.map.size,
                "Fusion did not verify all blocks"
            );
            file.set_len(self.map.size)?;
        }
        file.sync_data()?;
        Ok(())
    }
}
