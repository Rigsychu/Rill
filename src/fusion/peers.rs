//! A download-only rqbit session contributes pieces to the very same staging
//! file as the HTTP sources. No path in the torrent is ever used for writes.
use super::{map::read_limited, staging::Shared};
use crate::torrent;
use anyhow::{Context, Result, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, ManagedTorrent, ManagedTorrentShared, Session, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};
use librqbit_core::lengths::ValidPieceIndex;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) struct Source {
    bytes: Vec<u8>,
    piece_length: u64,
    size: u64,
}

impl Source {
    pub fn digest(&self) -> String {
        format!("{:x}", Sha256::digest(&self.bytes))
    }

    pub fn load(path: &Path, size: u64) -> Result<Self> {
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("torrent")),
            "Choose a .torrent file"
        );
        let bytes = read_limited(path, 8 << 20)?;
        let meta = torrent::metadata::parse(&bytes)?;
        ensure!(
            !meta.multi && !meta.private && meta.total == size,
            "Fusion requires a matching public single-file v1 torrent"
        );
        ensure!(
            meta.piece_length.is_power_of_two() && meta.piece_length >= 16384,
            "Fusion requires power-of-two torrent pieces of at least 16 KiB"
        );
        Ok(Self {
            bytes,
            size,
            piece_length: meta.piece_length,
        })
    }

    pub async fn start(self, root: &Path, stage: Shared) -> Result<Peers> {
        let output = root.to_str().context("Invalid staging folder")?.to_owned();
        let session = torrent::fusion_session(root).await?;
        let mismatch = Arc::new(AtomicBool::new(false));
        let storage = PeerStorage {
            stage,
            mismatch: mismatch.clone(),
            size: self.size,
            width: self.piece_length,
            pieces: Arc::new(Mutex::new(vec![
                false;
                self.size.div_ceil(self.piece_length)
                    as usize
            ])),
        };
        let options = AddTorrentOptions {
            overwrite: true,
            storage_factory: Some(storage.boxed()),
            output_folder: Some(output),
            ..Default::default()
        };
        let handle = session
            .add_torrent(AddTorrent::from_bytes(self.bytes), Some(options))
            .await
            .ok()
            .and_then(|response| response.into_handle());
        if let Some(handle) = handle {
            Ok(Peers {
                session,
                handle,
                mismatch,
            })
        } else {
            session.stop().await;
            anyhow::bail!("Could not start the optional peer source")
        }
    }
}

pub(super) struct Peers {
    pub session: Arc<Session>,
    pub handle: Arc<ManagedTorrent>,
    mismatch: Arc<AtomicBool>,
}

impl Peers {
    pub fn mismatched(&self) -> bool {
        self.mismatch.load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
struct PeerStorage {
    stage: Shared,
    mismatch: Arc<AtomicBool>,
    size: u64,
    width: u64,
    pieces: Arc<Mutex<Vec<bool>>>,
}

impl StorageFactory for PeerStorage {
    type Storage = Self;
    fn create(&self, _: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<Self> {
        ensure!(
            meta.file_infos.len() == 1 && meta.file_infos[0].len == self.size,
            "Unexpected torrent layout"
        );
        Ok(self.clone())
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl TorrentStorage for PeerStorage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(())
    }
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(self.clone()))
    }

    fn ensure_file_length(&self, file: usize, len: u64) -> Result<()> {
        ensure!(
            file == 0 && len == self.size,
            "Unexpected torrent file size"
        );
        Ok(())
    }

    fn pread_exact(&self, file: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        ensure!(
            file == 0 && offset.saturating_add(buf.len() as u64) <= self.size,
            "Invalid peer read"
        );
        let mut stage = self.stage.lock();
        let source = stage.file()?;
        source.seek(SeekFrom::Start(offset))?;
        source.read_exact(buf)?;
        Ok(())
    }

    fn pwrite_all(&self, file: usize, mut offset: u64, mut buf: &[u8]) -> Result<()> {
        ensure!(
            file == 0 && offset.saturating_add(buf.len() as u64) <= self.size,
            "Invalid peer write"
        );
        let mut stage = self.stage.lock();
        while !buf.is_empty() {
            let width = stage.map.width;
            let index = (offset / width) as usize;
            let n = buf.len().min((width - offset % width) as usize);
            if !stage.have[index] {
                let output = stage.file()?;
                output.seek(SeekFrom::Start(offset))?;
                output.write_all(&buf[..n])?;
            }
            offset += n as u64;
            buf = &buf[n..];
        }
        Ok(())
    }

    fn on_piece_completed(&self, id: ValidPieceIndex) -> Result<()> {
        let start = id.get() as u64 * self.width;
        ensure!(start < self.size, "Invalid peer piece");
        let end = (start + self.width).min(self.size);
        let mut stage = self.stage.lock();
        let width = stage.map.width;
        let mut pieces = self.pieces.lock().unwrap_or_else(|e| e.into_inner());
        pieces[id.get_usize()] = true;
        let mut buf = Vec::new();
        for i in start / width..end.div_ceil(width) {
            let index = i as usize;
            if stage.have[index] {
                continue;
            }
            // Piece sizes and map widths are powers of two. A map block
            // contains whole pieces or belongs to a single larger piece.
            let first = i * width / self.width;
            let last = ((i + 1) * width).min(self.size).div_ceil(self.width);
            if !pieces[first as usize..last as usize].iter().all(|v| *v) {
                continue;
            }
            buf.resize(stage.map.len(index), 0);
            if !stage.accept_peer_block(index, &mut buf)? {
                // A piece set accepted by the swarm but rejected by the map
                // points to a different file. Stop consuming peer bandwidth.
                self.mismatch.store(true, Ordering::Relaxed);
                return Ok(());
            }
        }
        Ok(())
    }
}
