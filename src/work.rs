//! A transfer owns one private staging directory on the destination volume.
//! Final publication uses a non-replacing rename, including on Windows.
#[cfg(unix)]
use crate::unix_fs;
#[cfg(unix)]
pub(crate) use crate::unix_fs::move_new;
use crate::{destination, model::Job, names, shell, storage};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
#[cfg(windows)]
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

const TORRENT_DATA: &str = "torrent-data";

// Keep the existing Windows receipt and range-plan format. Unix device
// identifiers can be wider, so don't truncate them to a volume serial.
#[cfg(windows)]
pub(crate) type FileId = [u32; 3];
#[cfg(unix)]
pub(crate) type FileId = [u64; 3];

#[derive(Clone, Copy)]
struct FileInfo {
    id: FileId,
    size: u64,
    modified: u64,
    directory: bool,
    links: u64,
}

pub(crate) fn staging_path(folder: &Path, id: Uuid) -> PathBuf {
    folder.join(format!(".rill-{}", id.simple()))
}

fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(unix)]
    {
        !meta.is_symlink()
    }
}

pub fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(
                plain(&m) && m.is_file(),
                "A staging file is not a regular local file"
            );
            let info = info(path)?;
            ensure!(
                !info.directory && info.links == 1,
                "A staging file has multiple names"
            );
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn info(path: &Path) -> Result<FileInfo> {
    #[cfg(windows)]
    let file = storage::retry_lock(|| fs::File::open(path))?;
    #[cfg(unix)]
    let file = unix_fs::open_regular(path)?;
    handle_info(&file)
}

#[cfg(windows)]
fn handle_info(file: &fs::File) -> Result<FileInfo> {
    let mut data = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file lives across the synchronous call and data is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut data) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        data.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) == 0,
        "A download entry is a link, placeholder or device"
    );
    let timestamp = data.ftLastWriteTime;
    Ok(FileInfo {
        id: [
            data.dwVolumeSerialNumber,
            data.nFileIndexHigh,
            data.nFileIndexLow,
        ],
        size: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
        modified: (u64::from(timestamp.dwHighDateTime) << 32) | u64::from(timestamp.dwLowDateTime),
        directory: data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
        links: u64::from(data.nNumberOfLinks),
    })
}

#[cfg(unix)]
fn handle_info(file: &fs::File) -> Result<FileInfo> {
    let meta = file.metadata()?;
    ensure!(
        meta.is_dir() || meta.is_file(),
        "Expected a regular file or folder"
    );
    Ok(FileInfo {
        id: [meta.dev(), meta.ino() >> 32, meta.ino() & 0xffff_ffff],
        size: meta.len(),
        modified: (meta.mtime() as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(meta.mtime_nsec() as u64),
        directory: meta.is_dir(),
        links: meta.nlink(),
    })
}

pub(crate) fn file_id(path: &Path) -> Result<FileId> {
    Ok(info(path)?.id)
}

#[cfg(unix)]
pub(crate) fn opened_file_id(file: &fs::File) -> Result<FileId> {
    Ok(handle_info(file)?.id)
}

/// Hold a read handle from the first byte of a checksum until the final
/// non-replacing rename. Windows sharing excludes writers. Unix uses a
/// shared advisory lock plus a check that the staged name still matches.
pub(crate) fn for_verification(path: &Path) -> Result<fs::File> {
    #[cfg(windows)]
    let file = storage::retry_lock(|| {
        fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    })?;
    #[cfg(unix)]
    let file = {
        let file = unix_fs::open_regular(path)?;
        file.try_lock_shared().context("The download is in use")?;
        file
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && plain(&meta) && handle_info(&file)?.links == 1,
        "Expected a regular download to verify"
    );
    Ok(file)
}

/// Pin the staging directory before consulting its owner marker.
fn check_owner(dir: &Path, id: Uuid) -> Result<Option<fs::File>> {
    match fs::symlink_metadata(dir) {
        Ok(m) => ensure!(m.is_dir() && plain(&m), "Unsafe staging location"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let (guard, info) = inspect_member(dir)?;
    ensure!(info.directory, "Unsafe staging location");
    #[cfg(unix)]
    {
        let meta = guard.metadata()?;
        // SAFETY: geteuid takes no arguments and cannot fail.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            meta.uid() == uid && meta.mode() & 0o022 == 0,
            "Unsafe staging folder permissions"
        );
    }
    let owner = dir.join("owner");
    let meta = fs::symlink_metadata(&owner).context("This partial download has no owner marker")?;
    ensure!(
        plain(&meta) && meta.is_file() && meta.len() == 16,
        "Invalid owner marker"
    );
    // The actor can retry on a later tick. Do not sleep here if a scanner
    // temporarily holds the marker, and always bound reads of the marker.
    #[cfg(windows)]
    let mut marker = fs::File::open(owner)?;
    #[cfg(unix)]
    let mut marker = unix_fs::open_regular(&owner)?;
    let mut bytes = [0; 16];
    marker.read_exact(&mut bytes)?;
    ensure!(
        handle_info(&marker)?.links == 1 && &bytes == id.as_bytes(),
        "This partial download belongs to a different job"
    );
    #[cfg(unix)]
    unix_fs::check_path(dir, &guard)?;
    Ok(Some(guard))
}

fn owned(job: &Job) -> Result<fs::File> {
    check_owner(&job.temp(), job.id)?.context("The staging folder disappeared")
}

pub fn prepare(job: &Job) -> Result<PathBuf> {
    destination::validate(&job.folder)?;
    fs::create_dir_all(&job.folder).context("Could not create the download folder")?;
    let dir = job.temp();
    #[cfg(unix)]
    let created = fs::DirBuilder::new().mode(0o700).create(&dir);
    #[cfg(windows)]
    let created = fs::create_dir(&dir);
    match created {
        Ok(()) => {
            let mut marker = fs::File::create_new(dir.join("owner"))?;
            marker.write_all(job.id.as_bytes())?;
            marker.sync_all()?;
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let _stage = owned(job)?;
            for item in fs::read_dir(&dir)? {
                let entry = item?;
                if job.torrent.is_some() && entry.file_name() == TORRENT_DATA {
                    torrent_tree(&entry.path())?;
                } else {
                    regular(&entry.path())?;
                }
            }
        }
        Err(e) => return Err(e).context("Cannot prepare a partial download"),
    }
    Ok(dir)
}

struct Member {
    path: PathBuf,
    info: FileInfo,
    // Windows can deny renames with an open handle. On Unix, keeping every
    // directory open would consume file descriptors without preventing moves.
    #[cfg(windows)]
    directory: Option<fs::File>,
}

fn inspect_member(path: &Path) -> Result<(fs::File, FileInfo)> {
    #[cfg(windows)]
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    #[cfg(unix)]
    let file = if fs::symlink_metadata(path)?.is_dir() {
        unix_fs::pin_directory(path)?
    } else {
        unix_fs::open_regular(path)?
    };
    let info = handle_info(&file)?;
    ensure!(
        info.directory || info.links == 1,
        "A torrent file has multiple names"
    );
    Ok((file, info))
}

/// Validate the complete tree before marking or deleting any member. Walk
/// iteratively, with stable sibling order for the publication fingerprint.
fn torrent_tree(root: &Path) -> Result<Vec<Member>> {
    let mut entries = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let (file, info) = inspect_member(&path)?;
        let directory = info.directory;
        ensure!(directory || path != root, "Expected a torrent data folder");
        if directory {
            let start = pending.len();
            for child in fs::read_dir(&path)? {
                let child = child?.path();
                ensure!(
                    child.parent() == Some(path.as_path()) && child.starts_with(root),
                    "Invalid torrent path"
                );
                destination::check_syntax(&child)?;
                pending.push(child);
            }
            pending[start..].sort_unstable();
            #[cfg(unix)]
            unix_fs::check_path(&path, &file)?;
        }
        entries.push(Member {
            path,
            info,
            #[cfg(windows)]
            directory: directory.then_some(file),
        });
    }
    Ok(entries)
}

impl Member {
    fn size(&self) -> u64 {
        self.info.size
    }

    fn unchanged_file(&self) -> Result<fs::File> {
        let (handle, now) = inspect_member(&self.path)?;
        ensure!(
            !now.directory
                && now.id == self.info.id
                && now.size == self.info.size
                && now.modified == self.info.modified,
            "A torrent file changed during this operation"
        );
        Ok(handle)
    }
}

/// A pending deletion never needs to retain a link, a file name or media data.
/// The directory is derived from the job ID and its ownership is checked again
/// on every attempt. Do not scan other profiles' staging folders.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cleanup {
    pub id: Uuid,
    folder: PathBuf,
    #[serde(default)]
    torrent: bool,
}

impl From<&Job> for Cleanup {
    fn from(job: &Job) -> Self {
        Self {
            id: job.id,
            folder: job.folder.clone(),
            torrent: job.torrent.is_some(),
        }
    }
}

impl Cleanup {
    pub fn valid(&self) -> bool {
        !self.id.is_nil() && destination::check_syntax(&self.folder).is_ok()
    }

    pub fn run(&self) -> Result<()> {
        destination::validate(&self.folder)?;
        let dir = staging_path(&self.folder, self.id);
        let Some(stage) = check_owner(&dir, self.id)? else {
            return Ok(());
        };
        let mut flat = Vec::new();
        let mut nested = Vec::new();
        for item in fs::read_dir(&dir)? {
            let entry = item?;
            if entry.file_name() == "owner" {
                continue;
            }
            if self.torrent && entry.file_name() == TORRENT_DATA {
                nested = torrent_tree(&entry.path())?;
                continue;
            }
            let meta = fs::symlink_metadata(entry.path())?;
            ensure!(
                plain(&meta) && meta.is_file(),
                "Unexpected item inside transfer data"
            );
            #[cfg(unix)]
            ensure!(meta.nlink() == 1, "A staging file has multiple names");
            flat.push(entry.path());
        }
        // Delete only inspected paths. A newly added child blocks removal of
        // its containing directory and leaves the owner marker for a retry.
        #[cfg(unix)]
        unix_fs::check_path(&dir, &stage)?;
        for member in nested.into_iter().rev() {
            if member.info.directory {
                #[cfg(unix)]
                {
                    let handle = unix_fs::pin_directory(&member.path)?;
                    ensure!(
                        handle_info(&handle)?.id == member.info.id,
                        "A torrent directory changed during cleanup"
                    );
                }
                #[cfg(windows)]
                drop(member.directory);
                fs::remove_dir(member.path)?;
            } else {
                drop(member.unchanged_file()?);
                fs::remove_file(member.path)?;
            }
        }
        for path in flat {
            fs::remove_file(path)?;
        }
        #[cfg(unix)]
        unix_fs::check_path(&dir, &stage)?;
        fs::remove_file(dir.join("owner"))?;
        drop(stage);
        if let Err(e) = fs::remove_dir(&dir) {
            // An open directory handle can block only the very last step.
            // Retain proof of ownership for the next attempt if still empty.
            if fs::symlink_metadata(&dir).is_ok_and(|m| plain(&m) && m.is_dir())
                && fs::read_dir(&dir)?.next().is_none()
                && let Ok(mut file) = fs::File::create_new(dir.join("owner"))
            {
                file.write_all(self.id.as_bytes())?;
            }
            return Err(e.into());
        }
        Ok(())
    }
}

pub fn cleanup(job: &Job) -> Result<()> {
    Cleanup::from(job).run()
}

/// A single GET has no restart checkpoint. Release the useless bytes when a
/// transfer stops, except when a finished file is awaiting its final rename.
pub(crate) fn discard_stream(job: &Job) -> Result<bool> {
    if job.torrent.is_some() || job.quality.is_some() || job.resumable {
        return Ok(false);
    }
    let dir = job.temp();
    let Some(_stage) = check_owner(&dir, job.id)? else {
        return Ok(false);
    };
    if dir.join("ranges.json").try_exists()? || dir.join("publish.json").try_exists()? {
        return Ok(false);
    }
    let part = dir.join("download.part");
    if !regular(&part)? {
        return Ok(false);
    }
    fs::remove_file(part)?;
    Ok(true)
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    storage::write_atomic(path, &serde_json::to_vec(value)?)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Published {
    pub name: String,
    pub size: u64,
    pub hash: Option<String>,
    pub warning: Option<String>,
    identity: FileId,
    #[serde(default)]
    staged: Option<String>,
    #[serde(default)]
    modified: Option<u64>,
    // Present only for a multi-file torrent. A folder's own modified time
    // does not track replacement of a nested file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree: Option<[u8; 32]>,
}

/// Compact metadata check for restart recovery. The torrent engine already
/// verified the pieces. No file contents or path list go into the receipt.
fn folder_stamp(
    entries: &[Member],
    expected_size: u64,
    mark: bool,
) -> Result<([u8; 32], Option<String>)> {
    let root = &entries[0].path;
    let mut files = entries.iter().filter(|m| !m.info.directory).peekable();
    ensure!(files.peek().is_some(), "Empty torrent folder");
    let size = files
        .try_fold(0u64, |n, file| n.checked_add(file.size()))
        .context("Torrent size overflow")?;
    ensure!(
        size == expected_size,
        "Torrent files do not match the expected size"
    );
    let mut digest = Sha256::new();
    let mut warning = None;
    for entry in &entries[1..] {
        let mut info = entry.info;
        if mark && !info.directory {
            let guard = entry.unchanged_file()?;
            if let Err(e) = shell::mark_download(&entry.path)
                && warning.is_none()
            {
                warning = Some(e.to_string());
            }
            // Writing Zone.Identifier can update the base file's timestamp.
            info = handle_info(&guard)?;
        }
        digest.update(
            entry
                .path
                .strip_prefix(root)?
                .as_os_str()
                .as_encoded_bytes(),
        );
        digest.update([0, u8::from(info.directory)]);
        for word in info.id {
            digest.update(word.to_le_bytes());
        }
        if !info.directory {
            digest.update(entry.size().to_le_bytes());
            digest.update(info.modified.to_le_bytes());
        }
    }
    Ok((digest.finalize().into(), warning))
}

/// Only trust a publication record written for this user's job. In
/// particular a partial directory must never be able to nominate another
/// file as a completed download based on name and length alone.
fn publication(job: &Job) -> Option<Published> {
    let _stage = owned(job).ok()?;
    let path = job.temp().join("publish.json");
    if !regular(&path).ok()? || fs::metadata(&path).ok()?.len() > 16 * 1024 {
        return None;
    }
    #[cfg(windows)]
    let source = fs::File::open(path).ok()?;
    #[cfg(unix)]
    let source = unix_fs::open_regular(&path).ok()?;
    let data: String = serde_json::from_reader(source.take(16 * 1024)).ok()?;
    let (id, record): (uuid::Uuid, Published) = crate::privacy::decode(&data).ok()?;
    (id == job.id
        && record.name == names::sanitize(&record.name)
        && record.identity[1..] != [0, 0]
        && record.tree.is_some() == job.torrent.as_ref().is_some_and(|t| t.multi)
        && (record.tree.is_none() || record.staged.as_deref() == Some(TORRENT_DATA))
        && record.hash == job.expected)
        .then_some(record)
}

impl Published {
    fn matches(&self, path: &Path) -> Result<bool> {
        if let Some(stamp) = self.tree {
            // Check the root before walking anything that might belong to another job.
            let (_guard, info) = inspect_member(path)?;
            if info.id != self.identity {
                return Ok(false);
            }
            let entries = torrent_tree(path)?;
            return Ok(folder_stamp(&entries, self.size, false)?.0 == stamp);
        }
        if !regular(path)? {
            return Ok(false);
        }
        let now = info(path)?;
        Ok(now.id == self.identity && now.size == self.size && Some(now.modified) == self.modified)
    }
}

/// A failed final rename should be retried locally, including for sources
/// that only support a single GET. Never infer completion from length alone.
pub fn awaiting_publish(job: &Job) -> Option<(PathBuf, String)> {
    let record = publication(job)?;
    let staged = record.staged.as_deref()?;
    if staged != names::sanitize(staged) {
        return None;
    }
    let source = job.temp().join(staged);
    record
        .matches(&source)
        .ok()?
        .then_some((source, record.name))
}

/// Recovery for a power loss between final rename and saving the queue.
/// A pre-existing file with the same name and size must never count.
pub fn receipt(job: &Job) -> Option<Published> {
    let record = publication(job)?;
    let dest = job.folder.join(&record.name);
    record.matches(&dest).ok()?.then_some(record)
}

pub fn publish(job: &Job, source: &Path, name: &str, hash: Option<String>) -> Result<Published> {
    publish_file(job, source, name, hash, None)
}

pub(crate) fn publish_file(
    job: &Job,
    source: &Path,
    name: &str,
    hash: Option<String>,
    verified: Option<fs::File>,
) -> Result<Published> {
    let _stage = owned(job)?;
    ensure!(
        job.torrent.as_ref().is_none_or(|t| !t.multi)
            && source.parent() == Some(job.temp().as_path())
            && regular(source)?,
        "Invalid transfer output"
    );
    let identity = match verified.as_ref() {
        Some(held) => {
            let id = handle_info(held)?.id;
            ensure!(
                id == file_id(source)?,
                "The verified download changed before it could be saved"
            );
            id
        }
        None => file_id(source)?,
    };
    let warning = shell::mark_download(source).err().map(|e| e.to_string());
    let held = info(source)?;
    ensure!(
        held.id == identity && held.links == 1,
        "The staged download changed before publication"
    );
    let record = Published {
        name: String::new(),
        size: held.size,
        hash,
        warning,
        identity,
        staged: source
            .file_name()
            .and_then(|s| s.to_str())
            .map(String::from),
        modified: Some(held.modified),
        tree: None,
    };
    commit(job, source, name, record)
}

pub fn publish_folder(
    job: &Job,
    source: &Path,
    name: &str,
    expected_size: u64,
) -> Result<Published> {
    let torrent = job.torrent.as_ref().context("Expected a torrent job")?;
    let _stage = owned(job)?;
    ensure!(
        torrent.multi
            && job.expected.is_none()
            && source.as_os_str() == job.temp().join(TORRENT_DATA).as_os_str(),
        "Invalid torrent output folder"
    );
    let entries = torrent_tree(source)?;
    ensure!(
        torrent.files == 0
            || entries.iter().filter(|entry| !entry.info.directory).count() == torrent.files,
        "Torrent folder contains an unexpected number of files"
    );
    let (stamp, warning) = folder_stamp(&entries, expected_size, true)?;
    let record = Published {
        name: String::new(),
        size: expected_size,
        hash: None,
        warning,
        identity: entries[0].info.id,
        staged: Some(TORRENT_DATA.into()),
        modified: None,
        tree: Some(stamp),
    };
    drop(entries); // Release the directory handles before the atomic rename.
    commit(job, source, name, record)
}

#[cfg(windows)]
pub(crate) fn move_new(source: &Path, dest: &Path) -> io::Result<()> {
    let from: Vec<u16> = source.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<u16> = dest.as_os_str().encode_wide().chain([0]).collect();
    storage::retry_lock(|| {
        // SAFETY: both buffers are NUL-terminated and live for the call.
        // Deliberately omit REPLACE_EXISTING, even if the existence check raced.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    })
}

// A dangling symlink occupies a name even when its target is absent.
fn occupied(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn commit(job: &Job, source: &Path, name: &str, mut record: Published) -> Result<Published> {
    let root = job.folder.canonicalize()?;
    // Resolve only the destination root. Never follow a replacement link at
    // the source leaf while converting it to a verbatim Windows path.
    let source =
        staging_path(&root, job.id).join(source.file_name().context("Missing output name")?);
    #[cfg(unix)]
    let stage = owned(job)?;
    for i in 0..10000 {
        record.name = names::numbered(name, i);
        let dest = root.join(&record.name);
        if occupied(&dest)? {
            continue;
        }
        write_json(
            &job.temp().join("publish.json"),
            &crate::privacy::encode(&(job.id, &record))?,
        )?;
        let (guard, info) = inspect_member(&source)?;
        ensure!(
            info.id == record.identity
                && info.directory == record.tree.is_some()
                && (info.directory
                    || (info.size == record.size && Some(info.modified) == record.modified)),
            "The finished download changed before it could be saved"
        );
        #[cfg(unix)]
        {
            unix_fs::check_path(&staging_path(&root, job.id), &stage)?;
            unix_fs::check_path(&source, &guard)?;
        }
        #[cfg(windows)]
        drop(guard);
        let Err(e) = move_new(&source, &dest) else {
            return Ok(record);
        };
        if e.kind() != io::ErrorKind::AlreadyExists && !occupied(&dest)? {
            return Err(e).context("Cannot save the finished download");
        }
    }
    anyhow::bail!("Too many downloads already have that name")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Add, Settings};
    fn example(path: &Path) -> Job {
        Add {
            urls: "https://example.org/file.bin".into(),
            folder: Some(path.into()),
            ..Default::default()
        }
        .prepare(&Settings::default())
        .unwrap()
        .remove(0)
    }
    #[test]
    fn verified_file_stays_read_only_through_publication() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = example(dir.path());
        let path = prepare(&job)?.join("download.part");
        fs::write(&path, b"complete")?;
        let hold = for_verification(&path)?;
        #[cfg(windows)]
        assert!(fs::File::options().write(true).open(&path).is_err());
        #[cfg(unix)]
        assert!(
            fs::File::options()
                .write(true)
                .open(&path)?
                .try_lock()
                .is_err()
        );
        let published = publish_file(&job, &path, &job.name, None, Some(hold))?;
        assert_eq!(fs::read(dir.path().join(published.name))?, b"complete");
        Ok(())
    }

    #[test]
    fn publish_never_replaces_and_can_recover() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = example(dir.path());
        let path = prepare(&job)?.join("file.part");
        fs::write(&path, b"new")?;
        fs::write(job.path(), b"old")?;
        let published = publish(&job, &path, "file.bin", None)?;
        assert_eq!(published.name, "file (1).bin");
        assert_eq!(receipt(&job).unwrap().name, published.name);
        // Neither a copied receipt from a different job nor raw JSON should
        // cause a file in the destination to be treated as this job's output.
        let marker = job.temp().join("publish.json");
        write_json(
            &marker,
            &crate::privacy::encode(&(uuid::Uuid::new_v4(), &published))?,
        )?;
        assert!(receipt(&job).is_none());
        write_json(&marker, &published)?;
        assert!(receipt(&job).is_none());
        cleanup(&job)?;
        assert_eq!(fs::read(job.path())?, b"old");
        assert_eq!(fs::read(dir.path().join(published.name))?, b"new");
        Ok(())
    }
    #[test]
    fn pending_rename_can_finish_without_another_download() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = example(dir.path());
        let path = prepare(&job)?.join("download.part");
        fs::write(&path, b"complete")?;
        #[cfg(windows)]
        {
            let _lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(3)
                .open(&path)?;
            assert!(publish(&job, &path, &job.name, None).is_err());
        }
        #[cfg(unix)]
        {
            // Recreate the state after writing the receipt but before the
            // rename. An advisory file lock cannot block a Unix rename.
            let saved = publish(&job, &path, &job.name, None)?;
            move_new(&job.folder.join(&saved.name), &path)?;
            assert!(receipt(&job).is_none());
        }
        let (staged, name) = awaiting_publish(&job).unwrap();
        assert_eq!(staged, path);
        assert_eq!(name, job.name);
        fs::write(&path, b"changed data")?;
        assert!(awaiting_publish(&job).is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_staging_rejects_replacement_after_verification() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = example(dir.path());
        let stage = prepare(&job)?;
        assert_eq!(fs::metadata(&stage)?.mode() & 0o077, 0);
        let path = stage.join("download.part");
        fs::write(&path, b"complete")?;
        let hold = for_verification(&path)?;
        move_new(&path, &stage.join("old"))?;
        fs::write(&path, b"replaced")?;
        assert!(publish_file(&job, &path, &job.name, None, Some(hold)).is_err());
        assert!(!job.path().exists());
        assert!(awaiting_publish(&job).is_none());
        Ok(())
    }
    #[test]
    fn foreign_directory_is_not_used_or_deleted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = example(dir.path());
        fs::create_dir(job.temp())?;
        fs::write(job.temp().join("owner"), b"foreign")?;
        assert!(prepare(&job).is_err());
        assert!(cleanup(&job).is_err());
        assert!(job.temp().exists());
        Ok(())
    }

    fn collection(root: &Path) -> Result<(Job, PathBuf)> {
        let mut job = example(root);
        let torrent = job.torrent.get_or_insert_with(Default::default);
        torrent.multi = true;
        torrent.files = 3;
        let data = prepare(&job)?.join(TORRENT_DATA);
        fs::create_dir_all(data.join("part/notes"))?;
        fs::write(data.join("index.txt"), b"index")?;
        fs::write(data.join("part/notes/readme.txt"), b"notes")?;
        fs::write(data.join("part/empty"), b"")?;
        Ok((job, data))
    }

    #[test]
    fn folder_publish_marks_files_preserves_collisions_and_detects_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (job, data) = collection(dir.path())?;
        fs::create_dir(dir.path().join("Album"))?;
        fs::write(dir.path().join("Album/index.txt"), b"old")?;
        let published = publish_folder(&job, &data, "Album", 10)?;
        assert_eq!(published.name, "Album (1)");
        assert_eq!(receipt(&job).unwrap().size, 10);
        assert!(awaiting_publish(&job).is_none());
        let mut other = job.clone();
        other.torrent = None;
        assert!(receipt(&other).is_none());
        let dest = dir.path().join(&published.name);
        #[cfg(windows)]
        if published.warning.is_none() {
            for leaf in ["index.txt", "part/notes/readme.txt", "part/empty"] {
                let mut stream = dest.join(leaf).into_os_string();
                stream.push(":Zone.Identifier");
                assert!(fs::read_to_string(stream)?.contains("ZoneId=3"));
            }
        }
        let nested = dest.join("part/notes/readme.txt");
        fs::rename(&nested, dir.path().join("old.txt"))?;
        fs::write(&nested, b"other")?;
        assert!(receipt(&job).is_none());
        cleanup(&job)?;
        assert_eq!(fs::read(nested)?, b"other");
        assert_eq!(fs::read(dir.path().join("Album/index.txt"))?, b"old");
        Ok(())
    }

    #[test]
    fn pending_folder_can_finish_locally_but_only_with_original_contents() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (job, data) = collection(dir.path())?;
        #[cfg(windows)]
        {
            let (_lock, _) = inspect_member(&data)?;
            assert!(publish_folder(&job, &data, "Collection", 10).is_err());
        }
        #[cfg(unix)]
        {
            let saved = publish_folder(&job, &data, "Collection", 10)?;
            move_new(&job.folder.join(&saved.name), &data)?;
            assert!(receipt(&job).is_none());
        }
        prepare(&job)?;
        let (source, name) = awaiting_publish(&job).context("Missing pending folder")?;
        assert_eq!((&source, name.as_str()), (&data, "Collection"));
        fs::rename(data.join("index.txt"), data.join("changed.txt"))?;
        assert!(awaiting_publish(&job).is_none());
        fs::rename(data.join("changed.txt"), data.join("index.txt"))?;
        publish_folder(&job, &source, &name, 10)?;
        assert_eq!(receipt(&job).unwrap().name, name);
        Ok(())
    }

    #[test]
    fn folder_requires_multi_file_job_exact_source_and_complete_size() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut job, data) = collection(dir.path())?;
        assert!(publish_folder(&job, &data, "Album", 11).is_err());
        assert!(publish_folder(&job, &data.join("part"), "Album", 5).is_err());
        assert!(publish(&job, &data, "Album", None).is_err());
        assert!(!job.temp().join("publish.json").exists());
        job.torrent.as_mut().unwrap().multi = false;
        assert!(publish_folder(&job, &data, "Album", 10).is_err());
        assert!(publish(&job, &data.join("index.txt"), "index.txt", None).is_err());
        let single = job.temp().join("torrent.bin");
        fs::rename(data.join("index.txt"), &single)?;
        publish(&job, &single, "index.txt", None)?;
        assert_eq!(receipt(&job).unwrap().size, 5);
        cleanup(&job)?;
        assert!(!job.temp().exists());
        Ok(())
    }

    #[test]
    fn cleanup_preflights_all_members_and_requires_a_torrent_ticket() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (job, data) = collection(dir.path())?;
        let legacy: Cleanup = serde_json::from_value(serde_json::json!({
            "id": job.id, "folder": job.folder,
        }))?;
        assert!(!legacy.torrent);
        assert!(legacy.run().is_err());
        let ticket: Cleanup =
            crate::privacy::decode(&crate::privacy::encode(&Cleanup::from(&job))?)?;
        let unrelated = job.temp().join("other");
        fs::create_dir(&unrelated)?;
        assert!(ticket.run().is_err());
        assert!(unrelated.is_dir());
        fs::remove_dir(unrelated)?;
        let outside = dir.path().join("outside");
        fs::write(&outside, b"keep")?;
        let link = data.join("part/notes/linked");
        fs::hard_link(&outside, &link)?;
        assert!(prepare(&job).is_err());
        assert!(publish_folder(&job, &data, "Album", 14).is_err());
        assert!(ticket.run().is_err());
        assert_eq!(fs::read(data.join("index.txt"))?, b"index");
        assert_eq!(fs::read(&link)?, b"keep");
        fs::remove_file(link)?;
        ticket.run()?;
        ticket.run()?;
        assert_eq!(fs::read(outside)?, b"keep");
        assert!(!job.temp().exists());
        Ok(())
    }

    #[test]
    fn torrent_directory_links_are_never_traversed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (job, data) = collection(dir.path())?;
        let outside = dir.path().join("unrelated");
        fs::create_dir(&outside)?;
        fs::write(outside.join("keep.txt"), b"private")?;
        let link = data.join("part/shortcut");
        #[cfg(windows)]
        match std::os::windows::fs::symlink_dir(&outside, &link) {
            Ok(()) => {}
            // Some Windows accounts lack the privilege to create symlinks.
            Err(e) if e.raw_os_error() == Some(1314) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link)?;
        assert!(prepare(&job).is_err());
        assert!(publish_folder(&job, &data, "Album", 10).is_err());
        assert!(cleanup(&job).is_err());
        assert_eq!(fs::read(data.join("index.txt"))?, b"index");
        assert_eq!(fs::read(outside.join("keep.txt"))?, b"private");
        #[cfg(windows)]
        fs::remove_dir(link)?;
        #[cfg(unix)]
        fs::remove_file(link)?;
        cleanup(&job)?;
        assert_eq!(fs::read(outside.join("keep.txt"))?, b"private");
        Ok(())
    }
}
