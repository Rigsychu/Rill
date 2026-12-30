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
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio_util::sync::CancellationToken;

pub(super) struct Staging {
    pub map: Arc<Map>,
    pub have: Vec<bool>,
    pub done: u64,
    pub reused: u64,
    pub peers: u64,
    pub file: Option<File>,
}

#[derive(Clone)]
pub(super) struct Shared(pub Arc<Mutex<Staging>>);

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Staging> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn finish_peers(&self, cancel: &CancellationToken) -> Result<()> {
        let mut stage = self.lock();
        let mut buf = vec![0; stage.map.width as usize];
        for i in 0..stage.have.len() {
            if cancel.is_cancelled() || stage.done == stage.map.size {
                break;
            }
            if !stage.have[i] && !stage.accept_peer_block(i, &mut buf)? {
                break;
            }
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
            map,
            file: Some(file),
            done: 0,
            reused: 0,
            peers: 0,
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
                stage.report(live);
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
        if let Some(old) = &plan.reuse
            && stage.done < stage.map.size
            && !cancel.is_cancelled()
        {
            live.update(|j| j.note = Some("Checking reusable blocks".into()));
            let mut source = open_input(old).context("Could not read the selected old file")?;
            let available = source.metadata()?.len();
            // Index every wanted hash, not just its original offset. Reordered
            // and repeated complete blocks are reusable without reading twice.
            let mut missing: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
            for (i, hash) in stage.map.hashes.iter().enumerate() {
                if !stage.have[i] {
                    missing.entry(*hash).or_default().push(i);
                }
            }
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
                    if let Some(indices) = missing.remove(&hash) {
                        for index in indices {
                            if cancel.is_cancelled() {
                                break;
                            }
                            if size == stage.map.len(index) {
                                stage.store(index, bytes)?;
                                stage.reused += size as u64;
                            }
                        }
                    }
                }
                pos += n as u64;
                candidates += 1;
                if candidates % 32 == 0 {
                    stage.report(live);
                }
            }
        }
        stage.report(live);
        Ok(Shared(Arc::new(Mutex::new(stage))))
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

    pub fn mark(&mut self, index: usize) {
        if !self.have[index] {
            self.have[index] = true;
            self.done += self.map.len(index) as u64;
        }
    }

    // Only called with a complete block that has matched its expected digest.
    pub fn store(&mut self, index: usize, bytes: &[u8]) -> Result<()> {
        if self.have[index] {
            return Ok(());
        }
        let start = self.map.width * index as u64;
        let file = self.file()?;
        file.seek(SeekFrom::Start(start))?;
        file.write_all(bytes)?;
        self.mark(index);
        Ok(())
    }

    pub fn report(&self, live: &Live) {
        live.update(|j| {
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
        if complete {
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
