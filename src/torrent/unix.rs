//! A Unix directory descriptor stays valid across a rename but cannot prevent
//! one. Open every torrent component relative to an already checked directory,
//! and give rqbit these handles instead of reopening names in its default store.
use super::{
    DATA,
    metadata::Manifest,
    selection::{OVERLAP, Selection},
};
use crate::{destination, unix_fs, work};
use anyhow::{Context, Result, ensure};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, TorrentStorage},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::{CString, OsStr},
    fs::{self, File},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt},
        },
    },
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

const SIDECAR: usize = usize::MAX;
const MAX_OPEN: usize = 32;
type Identity = (u64, u64);

fn identity(meta: &fs::Metadata) -> Identity {
    (meta.dev(), meta.ino())
}

fn child(parent: &File, name: &OsStr, directory: bool, create: bool) -> Result<File> {
    let path = Path::new(name);
    ensure!(
        matches!(path.components().next(), Some(Component::Normal(n)) if n == name),
        "Invalid torrent component"
    );
    let name = CString::new(name.as_bytes())?;
    let fd = parent.as_raw_fd();
    if directory && create {
        // SAFETY: the directory is held open and name is a single C string.
        if unsafe { libc::mkdirat(fd, name.as_ptr(), 0o700) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error.into());
            }
        }
    }
    let flags = libc::O_CLOEXEC
        | libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | if directory {
            libc::O_RDONLY | libc::O_DIRECTORY
        } else if create {
            libc::O_RDWR | libc::O_CREAT
        } else {
            libc::O_RDWR
        };
    // SAFETY: parent remains open, the name is NUL terminated, and mode is
    // passed as a promoted int for the variadic openat call on both systems.
    let opened = unsafe { libc::openat(fd, name.as_ptr(), flags, 0o600 as libc::c_int) };
    if opened < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: openat returned a new owned descriptor, consumed exactly once.
    let file = unsafe { File::from_raw_fd(opened) };
    let meta = file.metadata()?;
    ensure!(
        (directory && meta.is_dir()) || (!directory && meta.is_file() && meta.nlink() == 1),
        "Expected a regular torrent file or folder"
    );
    Ok(file)
}

struct Record {
    path: PathBuf,
    key: Identity,
    size: u64,
}

struct Files {
    stage: File,
    root: File,
    path: PathBuf,
    expected: HashSet<Identity>,
    records: HashMap<usize, Record>,
    // Large bundles can exceed a desktop application's descriptor limit.
    // Reopen a cold member by its checked components and original identity.
    cache: Mutex<VecDeque<(usize, Arc<File>)>>,
}

impl Files {
    fn parent(
        &self,
        path: &Path,
        create: bool,
        mut seen: Option<&mut HashSet<Identity>>,
    ) -> Result<File> {
        let mut dir = self.root.try_clone()?;
        for name in path.parent().into_iter().flat_map(Path::iter) {
            dir = child(&dir, name, true, create)?;
            if let Some(dirs) = seen.as_mut() {
                dirs.insert(identity(&dir.metadata()?));
            }
        }
        Ok(dir)
    }

    fn open(&self, id: usize, record: &Record) -> Result<File> {
        let file = if id == SIDECAR {
            child(&self.stage, OsStr::new(OVERLAP), false, false)?
        } else {
            let parent = self.parent(&record.path, false, None)?;
            let name = record
                .path
                .file_name()
                .context("Missing torrent file name")?;
            child(&parent, name, false, false)?
        };
        let meta = file.metadata()?;
        ensure!(
            identity(&meta) == record.key && meta.len() <= record.size,
            "A torrent file changed during the transfer"
        );
        Ok(file)
    }

    fn handle(&self, id: usize, offset: u64, length: u64) -> Result<Arc<File>> {
        let record = self.records.get(&id).context("Unexpected torrent file")?;
        ensure!(
            offset <= record.size && length <= record.size - offset,
            "Unexpected torrent file range"
        );
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, file)) = cache.iter().find(|(index, _)| *index == id) {
            return Ok(file.clone());
        }
        let file = Arc::new(self.open(id, record)?);
        if cache.len() >= MAX_OPEN {
            cache.pop_front();
        }
        cache.push_back((id, file.clone()));
        Ok(file)
    }
}

pub(super) struct Prepared(Arc<Files>);

impl Prepared {
    pub(super) fn storage(&self, selection: Option<Arc<Selection>>) -> BoxStorageFactory {
        Box::new(Factory {
            files: self.0.clone(),
            selection,
        })
    }

    pub(super) fn validate(&self) -> Result<()> {
        let files = &self.0;
        unix_fs::check_path(
            files.path.parent().context("Missing staging folder")?,
            &files.stage,
        )?;
        unix_fs::check_path(&files.path, &files.root)?;
        for (&id, record) in &files.records {
            files.open(id, record)?;
        }
        // macOS may return a different Unicode normalization or capitalization
        // from read_dir. Match physical entries rather than spelling.
        let mut expected = files.expected.clone();
        let mut pending = vec![files.path.clone()];
        while let Some(dir) = pending.pop() {
            let guard = unix_fs::pin_directory(&dir)?;
            for item in fs::read_dir(&dir)? {
                let path = item?.path();
                let meta = fs::symlink_metadata(&path)?;
                ensure!(
                    expected.remove(&identity(&meta)),
                    "Unexpected item in torrent staging folder"
                );
                if meta.is_dir() {
                    pending.push(path);
                } else {
                    ensure!(
                        meta.is_file() && meta.nlink() == 1,
                        "Unexpected torrent file type"
                    );
                }
            }
            unix_fs::check_path(&dir, &guard)?;
        }
        ensure!(expected.is_empty(), "Torrent staging folder is incomplete");
        Ok(())
    }
}

pub(super) fn prepare_files(path: &Path, meta: &Manifest, overlap: u64) -> Result<Prepared> {
    let stage_path = path.parent().context("Missing staging folder")?;
    let stage = unix_fs::pin_directory(stage_path)?;
    let root = child(&stage, OsStr::new(DATA), true, true)?;
    let mut files = Files {
        stage,
        root,
        path: path.to_owned(),
        expected: HashSet::new(),
        records: HashMap::new(),
        cache: Mutex::default(),
    };
    let mut expected = HashSet::new();
    let mut needed = 0;
    if overlap > 0 {
        let sidecar = child(&files.stage, OsStr::new(OVERLAP), false, true)?;
        let stat = sidecar.metadata()?;
        ensure!(stat.len() <= overlap, "Unexpected torrent overlap size");
        needed += overlap - stat.len();
        files.records.insert(
            SIDECAR,
            Record {
                path: OVERLAP.into(),
                key: identity(&stat),
                size: overlap,
            },
        );
    } else {
        ensure!(
            !work::regular(&stage_path.join(OVERLAP))?,
            "Unexpected torrent overlap data"
        );
    }
    for member in &meta.files {
        let parent = files.parent(&member.path, true, Some(&mut expected))?;
        let name = member
            .path
            .file_name()
            .context("Missing torrent filename")?;
        let file = child(&parent, name, false, true)?;
        let stat = file.metadata()?;
        let key = identity(&stat);
        ensure!(
            expected.insert(key),
            "Torrent filenames collide on this volume"
        );
        ensure!(
            stat.len() <= member.size,
            "A partial torrent file has an unexpected size"
        );
        needed += member.size - stat.len();
        files.records.insert(
            member.id,
            Record {
                path: member.path.clone(),
                key,
                size: member.size,
            },
        );
    }
    ensure!(
        destination::free_space(path).is_none_or(|free| free >= needed),
        "Not enough space for the remaining torrent files"
    );
    files.expected = expected;
    let prepared = Prepared(Arc::new(files));
    prepared.validate()?;
    Ok(prepared)
}

#[derive(Clone)]
struct Factory {
    files: Arc<Files>,
    selection: Option<Arc<Selection>>,
}

impl StorageFactory for Factory {
    type Storage = Box<dyn TorrentStorage>;

    fn create(&self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<Self::Storage> {
        let store = Box::new(Storage(Mutex::new(Some(self.files.clone()))));
        Ok(match &self.selection {
            Some(plan) => plan.wrap(store, SIDECAR),
            None => store,
        })
    }

    fn clone_box(&self) -> BoxStorageFactory {
        Box::new(self.clone())
    }
}

struct Storage(Mutex<Option<Arc<Files>>>);

impl Storage {
    fn file(&self, id: usize, offset: u64, length: u64) -> Result<Arc<File>> {
        let files = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        files
            .context("Torrent storage paused")?
            .handle(id, offset, length)
    }
}

impl TorrentStorage for Storage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(())
    }
    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        if !buf.is_empty() {
            self.file(id, offset, buf.len() as u64)?
                .read_exact_at(buf, offset)?;
        }
        Ok(())
    }
    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> Result<()> {
        if !buf.is_empty() {
            let file = self.file(id, offset, buf.len() as u64)?;
            ensure!(
                file.metadata()?.nlink() == 1,
                "A torrent file changed while downloading"
            );
            file.write_all_at(buf, offset)?;
        }
        Ok(())
    }
    fn ensure_file_length(&self, id: usize, length: u64) -> Result<()> {
        let file = self.file(id, 0, length)?;
        let stat = file.metadata()?;
        ensure!(
            stat.nlink() == 1 && stat.len() <= length,
            "Unexpected partial file size"
        );
        file.set_len(length)?;
        Ok(())
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        let files = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .context("Torrent storage paused")?;
        Ok(Box::new(Self(Mutex::new(Some(files)))))
    }
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(()) // The queue owns cleanup of the entire staging folder.
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::metadata::Entry;

    fn bundle(count: usize) -> Manifest {
        Manifest {
            trackers: vec![],
            name: "Results".into(),
            private: true,
            multi: true,
            hash: String::new(),
            piece_length: 16_384,
            total: count as u64,
            files: (0..count)
                .map(|id| Entry {
                    path: format!("folder-{id}/data").into(),
                    size: 1,
                    id,
                    offset: id as u64,
                })
                .collect(),
        }
    }

    #[test]
    fn large_bundles_reopen_evicted_files_and_resume_on_original_handles() -> Result<()> {
        let stage = tempfile::tempdir()?;
        let manifest = bundle(MAX_OPEN + 8);
        let root = stage.path().join(DATA);
        let prepared = prepare_files(&root, &manifest, 2)?;
        let store = Storage(Mutex::new(Some(prepared.0.clone())));
        for member in &manifest.files {
            store.ensure_file_length(member.id, member.size)?;
            store.pwrite_all(member.id, 0, &[member.id as u8])?;
        }
        store.pwrite_all(SIDECAR, 0, b"hi")?;
        assert!(store.pwrite_all(SIDECAR, 1, b"no").is_err());
        assert_eq!(prepared.0.cache.lock().unwrap().len(), MAX_OPEN);
        let resumed = store.take()?;
        assert!(store.pwrite_all(0, 0, b"X").is_err());
        for member in &manifest.files {
            let mut got = [0];
            resumed.pread_exact(member.id, 0, &mut got)?;
            assert_eq!(got, [member.id as u8]);
        }
        prepared.validate()?;
        let cold = root.join(&manifest.files[0].path);
        fs::rename(&cold, stage.path().join("original"))?;
        fs::write(&cold, b"X")?;
        assert!(resumed.pwrite_all(0, 0, b"Y").is_err());
        assert!(prepared.validate().is_err());
        assert_eq!(fs::read(&cold)?, b"X");
        Ok(())
    }

    #[test]
    fn replaced_directory_and_extra_member_block_publication() -> Result<()> {
        let stage = tempfile::tempdir()?;
        let root = stage.path().join(DATA);
        let prepared = prepare_files(&root, &bundle(1), 0)?;
        let extra = root.join("unlisted");
        fs::write(&extra, b"extra")?;
        assert!(prepared.validate().is_err());
        fs::remove_file(extra)?;
        let dir = root.join("folder-0");
        let moved = stage.path().join("moved");
        fs::rename(&dir, &moved)?;
        std::os::unix::fs::symlink(&moved, &dir)?;
        assert!(prepared.validate().is_err());
        assert!(prepared.0.handle(0, 0, 1).is_err());
        Ok(())
    }
}
