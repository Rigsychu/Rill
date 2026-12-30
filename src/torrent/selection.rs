//! File selection uses two index spaces. The picker omits padding, while
//! rqbit needs the original file IDs, including any preceding padding.
//! rqbit's only_files selects whole pieces and its normal storage opens every
//! file. Keep the bytes needed from skipped files in one compact staging file,
//! outside the folder that will be published.
use super::metadata::Manifest;
use anyhow::{Context, Result, ensure};
#[cfg(windows)]
use librqbit::storage::{
    BoxStorageFactory, StorageFactory, StorageFactoryExt, filesystem::FilesystemStorageFactory,
};
use librqbit::{ManagedTorrentShared, TorrentMetadata, storage::TorrentStorage};
use std::{collections::HashMap, ops::Range, path::Path, sync::Arc};

pub(super) const OVERLAP: &str = "torrent-overlap.part";

// Bound extra hashing per restart. Looking for one saved suffix must never
// require reading a multi-terabyte skipped file. Beyond this budget rqbit can
// reacquire the shared piece from a peer.
const SPARSE_CHECK_BUDGET: u64 = 64 * 1024 * 1024;

pub(super) fn validate(indices: &[usize], count: usize) -> Result<()> {
    ensure!(!indices.is_empty(), "Choose at least one torrent file");
    ensure!(
        indices.len() <= count
            && indices.iter().all(|&i| i < count)
            && indices.windows(2).all(|pair| pair[0] < pair[1]),
        "Invalid torrent file selection. Preview the files again."
    );
    Ok(())
}

#[derive(Debug)]
struct Span {
    offsets: Range<u64>,
    destination: u64,
}

#[derive(Debug)]
struct Skipped {
    spans: Vec<Span>,
    hole: Range<u64>,
}

#[derive(Debug)]
pub(super) struct Selection {
    pub ids: Vec<usize>,
    pub overlap: u64,
    // Presence means skipped. A skipped file may contribute a prefix, a
    // suffix, both or neither, even with empty members and padding between.
    skipped: HashMap<usize, Skipped>,
}

impl Selection {
    /// Calculate the exact extra space for shared pieces before opening any
    /// file. Keep only the chosen members in the publication manifest.
    pub fn apply(meta: &mut Manifest, indices: &[usize]) -> Result<Self> {
        validate(indices, meta.files.len())?;
        let piece = meta.piece_length;
        let mut needed = vec![false; meta.total.div_ceil(piece) as usize];
        let mut ids = Vec::with_capacity(indices.len());
        for &index in indices {
            let file = &meta.files[index];
            ids.push(file.id);
            if file.size != 0 {
                let start = file.offset / piece;
                let end = (file.offset + file.size).div_ceil(piece);
                needed[start as usize..end as usize].fill(true);
            }
        }
        let mut skipped = HashMap::new();
        let mut overlap = 0;
        let mut budget = SPARSE_CHECK_BUDGET;
        meta.files.retain(|file| {
            if ids.binary_search(&file.id).is_ok() {
                return true;
            }
            let mut spans = Vec::new();
            let end = file.offset + file.size;
            for part in file.offset / piece..end.div_ceil(piece) {
                if !needed[part as usize] {
                    continue;
                }
                let start = (part * piece).max(file.offset);
                let stop = ((part + 1) * piece).min(end);
                if start < stop {
                    spans.push(Span {
                        offsets: start - file.offset..stop - file.offset,
                        destination: overlap,
                    });
                    overlap += stop - start;
                }
            }
            let mut hole = 0..0;
            if let Some(last) = spans.last() {
                let start = if spans.len() == 2 {
                    spans[0].offsets.end
                } else {
                    0
                };
                let gap = last.offsets.start - start;
                if gap <= budget {
                    hole = start..last.offsets.start;
                    budget -= gap;
                }
            }
            skipped.insert(file.id, Skipped { spans, hole });
            false
        });
        Ok(Self {
            ids,
            overlap,
            skipped,
        })
    }

    fn translate(
        &self,
        id: usize,
        offset: u64,
        len: usize,
        sidecar: usize,
    ) -> Result<(usize, u64)> {
        let Some(file) = self.skipped.get(&id) else {
            return Ok((id, offset));
        };
        // rqbit's initial check also probes skipped pieces. Return a missing
        // range for those reads, never data belonging to another fragment.
        let span = file
            .spans
            .iter()
            .find(|span| span.offsets.contains(&offset) && len as u64 <= span.offsets.end - offset)
            .context("Piece is outside the selected torrent files")?;
        Ok((sidecar, span.destination + (offset - span.offsets.start)))
    }

    #[cfg(windows)]
    pub fn storage(self: &Arc<Self>) -> BoxStorageFactory {
        Factory(self.clone()).boxed()
    }

    #[cfg(unix)]
    pub(super) fn wrap(
        self: &Arc<Self>,
        inner: Box<dyn TorrentStorage>,
        sidecar: usize,
    ) -> Box<dyn TorrentStorage> {
        Box::new(SelectedStorage {
            inner,
            selection: self.clone(),
            sidecar,
        })
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct Factory(Arc<Selection>);

#[cfg(windows)]
impl StorageFactory for Factory {
    type Storage = SelectedStorage;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        meta: &TorrentMetadata,
    ) -> Result<SelectedStorage> {
        // Only the storage adapter sees this layout. The original info hash,
        // lengths, padding and piece checks remain untouched in the engine.
        let mut files = meta.file_infos.clone();
        for (id, file) in files.iter_mut().enumerate() {
            if self.0.skipped.contains_key(&id) {
                file.attrs.padding = true; // no handle opened for this path
            } else if !file.attrs.padding {
                file.relative_filename = Path::new(super::DATA).join(&file.relative_filename);
            }
        }
        let sidecar = files.len();
        if self.0.overlap > 0 {
            let mut extra = files
                .get(self.0.ids[0])
                .context("Invalid torrent file ID")?
                .clone();
            extra.relative_filename = OVERLAP.into();
            extra.len = self.0.overlap;
            files.push(extra);
        }
        let layout = TorrentMetadata {
            info: meta.info.clone(),
            torrent_bytes: meta.torrent_bytes.clone(),
            info_bytes: meta.info_bytes.clone(),
            file_infos: files,
        };
        let inner = FilesystemStorageFactory::default().create_and_init(shared, &layout)?;
        Ok(SelectedStorage {
            inner: Box::new(inner),
            selection: self.0.clone(),
            sidecar,
        })
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

struct SelectedStorage {
    inner: Box<dyn TorrentStorage>,
    selection: Arc<Selection>,
    sidecar: usize,
}

impl TorrentStorage for SelectedStorage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(()) // The factory initialized the private layout.
    }

    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        // rqbit stops checking the rest of a file after its first short read.
        // Emulate the hole in a sparse file *only* between unselected pieces
        // and an already cached suffix. The suffix itself must always come
        // from disk, and rqbit independently verifies each complete piece.
        if let Some(file) = self.selection.skipped.get(&id)
            && file.hole.contains(&offset)
            && buf.len() as u64 <= file.hole.end - offset
        {
            if offset == file.hole.start {
                let suffix = file.spans.last().context("Missing torrent fragment")?;
                self.inner
                    .pread_exact(self.sidecar, suffix.destination, &mut [0])?;
            }
            buf.fill(0);
            return Ok(());
        }
        let (id, offset) = self
            .selection
            .translate(id, offset, buf.len(), self.sidecar)?;
        self.inner.pread_exact(id, offset, buf)
    }

    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let (id, offset) = self
            .selection
            .translate(id, offset, buf.len(), self.sidecar)?;
        self.inner.pwrite_all(id, offset, buf)
    }

    fn ensure_file_length(&self, id: usize, length: u64) -> Result<()> {
        ensure!(
            self.selection.ids.binary_search(&id).is_ok(),
            "Unexpected torrent file"
        );
        self.inner.ensure_file_length(id, length)
    }

    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self {
            inner: self.inner.take()?,
            selection: self.selection.clone(),
            sidecar: self.sidecar,
        }))
    }

    // Rill's ownership-checked cleanup handles the entire staging directory.
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::metadata::Entry;

    #[test]
    fn huge_skipped_members_use_only_the_shared_bytes() -> Result<()> {
        let piece = 1024 * 1024;
        let gap = 1024 * 1024 * 1024;
        let mut manifest = Manifest {
            trackers: vec![],
            name: "set".into(),
            private: false,
            multi: true,
            hash: String::new(),
            piece_length: piece,
            total: gap + 2 * piece,
            // The original torrent also contains a padding member at ID 1.
            files: vec![
                Entry {
                    path: "one".into(),
                    size: piece - 9,
                    id: 0,
                    offset: 0,
                },
                Entry {
                    path: "skip".into(),
                    size: gap + 12,
                    id: 2,
                    offset: piece - 5,
                },
                Entry {
                    path: "two".into(),
                    size: piece - 7,
                    id: 3,
                    offset: piece + gap + 7,
                },
            ],
        };
        let plan = Selection::apply(&mut manifest, &[0, 2])?;
        assert_eq!(plan.ids, [0, 3]);
        assert_eq!(plan.overlap, 12);
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(plan.translate(2, 0, 5, 4)?, (4, 0));
        assert_eq!(plan.translate(2, gap + 5, 7, 4)?, (4, 5));
        assert!(plan.translate(2, 0, 6, 4).is_err());
        assert!(plan.translate(2, gap, 10, 4).is_err());
        assert!(plan.skipped[&2].hole.is_empty());
        Ok(())
    }
}
