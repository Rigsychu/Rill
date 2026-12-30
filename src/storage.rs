//! Single-writer JSON state. The caller serializes loads (which may repair the
//! primary) and saves. Both files always live beside the portable state path.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

// Bound both generations, including migration and recovery. A limit failure
// is an I/O error, never permission to replace the user's newer queue.
const MAX_STATE_BYTES: u64 = 128 * 1024 * 1024;

fn check_size(bytes: u64) -> io::Result<()> {
    if bytes > MAX_STATE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "Rill's queue exceeds 128 MiB. Keep the original files for recovery.",
        ));
    }
    Ok(())
}

fn read_state(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    #[cfg(windows)]
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    #[cfg(windows)]
    let file = fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    #[cfg(unix)]
    let file = crate::unix_fs::open_regular(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular state file",
        ));
    }
    check_size(meta.len())?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
    check_size(bytes.len() as u64)?;
    Ok(bytes)
}

/// Only an absent primary *and* absent backup mean a fresh installation.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    load_with_recovery(path).map(|(value, _)| value)
}

/// An absent file or a confirmed decoding failure can use the backup.
/// An I/O error might hide a *newer* good file, so never roll back on it.
pub fn load_with_recovery<T: DeserializeOwned + Default>(path: &Path) -> Result<(T, bool)> {
    let backup = backup_path(path)?;
    match inspect(path, &backup)? {
        Snapshot::Empty => Ok((T::default(), false)),
        Snapshot::Primary(value, _) => Ok((value, false)),
        Snapshot::Backup(value, bytes) => {
            if path.try_exists()? {
                preserve(path)?;
            }
            commit(stage(path, &bytes)?, path).with_context(|| {
                format!("Cannot safely restore state from {}", backup.display())
            })?;
            Ok((value, true))
        }
    }
}

/// Keep the exact pre-recovery bytes, protected for the current Windows user.
/// A malformed file may contain cleartext links from an early build.
pub fn preserve(path: &Path) -> Result<PathBuf> {
    let bytes = retry_lock(|| read_state(path))?;
    let name = format!("queue-recovery-{}.dpapi", uuid::Uuid::new_v4().simple());
    let archive = path.with_file_name(name);
    stage(&archive, &crate::privacy::protect(&bytes)?)?
        .persist_noclobber(&archive)
        .map_err(|e| e.error)?;
    Ok(archive)
}

/// After migration, both generations must be encrypted, even on first exit.
pub fn replace_both<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let backup = backup_path(path)?;
    let bytes = serde_json::to_vec(value)?;
    check_size(bytes.len() as u64)?;
    let pending = stage(path, &bytes)?;
    commit(stage(&backup, &bytes)?, &backup)?;
    commit(pending, path)
}

/// A file scanner or sync client may briefly hold a file without sharing
/// read, write or delete access. Retry only those Windows errors, and bound
/// the wait even when the folder really is read-only.
pub(crate) fn retry_lock<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = std::time::Instant::now();
    let mut delay = 20;
    loop {
        match operation() {
            Err(e)
                if cfg!(windows)
                    && matches!(e.raw_os_error(), Some(5 | 32 | 33))
                    && start.elapsed() < std::time::Duration::from_secs(2) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delay));
                delay = (delay * 2).min(160);
            }
            result => return result,
        }
    }
}

/// Keep one previous valid snapshot. The first save seeds both files.
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let backup = backup_path(path)?;
    let bytes = serde_json::to_vec(value)
        .with_context(|| format!("Failed to serialize state for {}", path.display()))?;
    check_size(bytes.len() as u64)?;
    // save has no Deserialize bound. Validate existing JSON before rotating it,
    // and let load perform the stronger application-specific schema check.
    let current = inspect::<serde_json::Value>(path, &backup)?;
    let previous = match current {
        Snapshot::Empty => Some(bytes.as_slice()),
        Snapshot::Primary(_, ref old) => Some(old.as_slice()),
        Snapshot::Backup(_, _) => None,
    };
    // Stage the new data before touching the backup. A serialization error or
    // a full disk during staging therefore leaves both old files untouched.
    let pending = stage(path, &bytes)?;
    if let Some(previous) = previous {
        commit(stage(&backup, previous)?, &backup)?;
    }
    commit(pending, path)
}

fn backup_path(path: &Path) -> Result<PathBuf> {
    let mut name = path
        .file_name()
        .with_context(|| format!("Expected a state file path, got {}", path.display()))?
        .to_os_string();
    name.push(".bak");
    Ok(path.with_file_name(name))
}

enum Snapshot<T> {
    Empty,
    Primary(T, Vec<u8>),
    Backup(T, Vec<u8>),
}

fn inspect<T: DeserializeOwned>(path: &Path, backup: &Path) -> Result<Snapshot<T>> {
    let primary_error =
        match read_json(path) {
            Ok(Some((value, bytes))) => return Ok(Snapshot::Primary(value, bytes)),
            Err(error) if error.is::<io::Error>() => return Err(error.context(
                "Cannot open the current queue. Close any program using the file and try again.",
            )),
            other => other.err(),
        };
    let backup_error = match read_json(backup) {
        Ok(Some((value, bytes))) => return Ok(Snapshot::Backup(value, bytes)),
        Err(error) if error.is::<io::Error>() => {
            return Err(
                error.context("Cannot open the backup queue. Check file access and try again.")
            );
        }
        other => other.err(),
    };
    if primary_error.is_none() && backup_error.is_none() {
        return Ok(Snapshot::Empty);
    }
    let reason = |error: Option<anyhow::Error>| {
        error.map_or_else(|| "missing".to_owned(), |e| format!("{e:#}"))
    };
    Err(Unreadable(format!(
        "No usable state in {} ({}) or {} ({})",
        path.display(),
        reason(primary_error),
        backup.display(),
        reason(backup_error)
    ))
    .into())
}

#[derive(Debug)]
pub struct Unreadable(String);
impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Unreadable {}

/// Only a confirmed user choice may reset a queue with no usable generation.
/// Keep both originals in their original format. This also allows a queue
/// from another Windows account to be recovered by its owner.
pub fn archive_unreadable_queue(root: &Path) -> Result<Option<PathBuf>> {
    use crate::model::Queue;
    let path = root.join("queue.json");
    let backup = backup_path(&path)?;
    match inspect::<Queue>(&path, &backup) {
        Ok(_) => return Ok(None),
        Err(e) if e.is::<Unreadable>() => (),
        Err(e) => return Err(e),
    }
    // Check that this user's Windows data protection works before any change.
    let bytes = serde_json::to_vec(&Queue::default())?;
    let _: Queue = serde_json::from_slice(&bytes)?;
    let recovery = root.join(format!("recovery-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&recovery)?;
    for source in [&path, &backup] {
        if source.try_exists()? {
            let original = retry_lock(|| read_state(source))?;
            let target = recovery.join(source.file_name().context("Missing queue filename")?);
            write_atomic(&target, &original)?;
        }
    }
    // All readable raw bytes are safely archived before replacing either file.
    write_atomic(&backup, &bytes)?;
    write_atomic(&path, &bytes)?;
    Ok(Some(recovery))
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<(T, Vec<u8>)>> {
    // Check the entry itself so dangling links cannot masquerade as fresh state.
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("Cannot inspect {}", path.display())),
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a regular file",
            ))
            .with_context(|| format!("Cannot read {}", path.display()));
        }
        Ok(_) => {}
    }
    let bytes = retry_lock(|| read_state(path))
        .with_context(|| format!("Cannot read {}", path.display()))?;
    let value = serde_json::from_slice(&bytes)?;
    Ok(Some((value, bytes)))
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn stage(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let dir = directory(path);
    fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    // Use an absolute, extended-length directory for the Win32 rename as well
    // as tempfile's own calls to SetFileAttributesW.
    #[cfg(windows)]
    let dir = dir
        .canonicalize()
        .with_context(|| format!("Cannot resolve {}", dir.display()))?;
    let mut temp = NamedTempFile::new_in(dir)
        .with_context(|| format!("Cannot stage state for {}", path.display()))?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .with_context(|| format!("Cannot flush state for {}", path.display()))?;
    Ok(temp)
}

/// Replace a sidecar with the same durable, sharing-aware primitive as the queue.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    commit(stage(path, bytes)?, path)
}

fn commit(temp: NamedTempFile, path: &Path) -> Result<()> {
    replace(temp, path).with_context(|| format!("Cannot replace {}", path.display()))?;
    #[cfg(unix)]
    fs::File::open(directory(path))
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("Cannot sync directory for {}", path.display()))?;
    Ok(())
}

#[cfg(not(windows))]
fn replace(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(windows)]
fn replace(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut text: Vec<_> = path.as_os_str().encode_wide().collect();
        if text.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
        }
        text.push(0);
        Ok(text)
    }

    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let from = wide(temp.path())?;
    let to = wide(&temp.path().with_file_name(name))?;
    // keep clears FILE_ATTRIBUTE_TEMPORARY. tempfile's standard persist does
    // not request a write-through rename on Windows.
    let (file, source) = temp.keep().map_err(|e| e.error)?;
    drop(file);
    let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    if let Err(error) = retry_lock(|| {
        // SAFETY: both buffers are NUL-terminated and live for this synchronous call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }) {
        let _ = fs::remove_file(source);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn fresh_load_has_no_side_effects() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("data/state.json");
        assert_eq!(load::<Vec<String>>(&path)?, Vec::<String>::new());
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        assert_eq!(directory(Path::new("state.json")), Path::new("."));
        Ok(())
    }

    #[test]
    fn oversized_primary_does_not_roll_back_or_overwrite_the_backup() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let backup = backup_path(&path)?;
        fs::File::create(&path)?.set_len(MAX_STATE_BYTES + 1)?;
        fs::write(&backup, b"42")?;
        let err = load::<u32>(&path).unwrap_err();
        assert!(err.is::<io::Error>() && !err.is::<Unreadable>());
        assert!(save(&path, &43).is_err());
        assert_eq!(fs::metadata(&path)?.len(), MAX_STATE_BYTES + 1);
        assert_eq!(fs::read(&backup)?, b"42");
        check_size(MAX_STATE_BYTES)?;
        Ok(())
    }

    #[test]
    fn first_save_seeds_backup_then_rotates_one_generation() -> Result<()> {
        let dir = tempdir()?;
        let folder = dir.path().join("Rill \u{2193}").join("portable");
        let path = folder.join("\u{4e0b}\u{8f7d}.queue.json");
        let backup = folder.join("\u{4e0b}\u{8f7d}.queue.json.bak");
        let first = vec!["one", "\u{1f30a}"];
        save(&path, &first)?;
        assert_eq!(load::<Vec<String>>(&path)?, first);
        assert_eq!(fs::read(&backup)?, fs::read(&path)?);

        let mut expected = fs::read(&path)?;
        for n in 2..=4 {
            let next = vec![format!("item {n}")];
            save(&path, &next)?;
            assert_eq!(load::<Vec<String>>(&path)?, next);
            assert_eq!(fs::read(&backup)?, expected);
            expected = fs::read(&path)?;
        }
        assert_eq!(fs::read_dir(folder)?.count(), 2);
        Ok(())
    }

    #[test]
    fn recovers_exact_backup_bytes_from_missing_corrupt_or_wrong_schema_primary() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state");
        let backup = dir.path().join("state.bak");
        let saved = b" [ 10, 20 ]\n";
        fs::write(&backup, saved)?;
        for bad in [
            None,
            Some("["),
            Some("null"),
            Some("[1] trailing"),
            Some("{}"),
        ] {
            if let Some(bad) = bad {
                fs::write(&path, bad)?;
            }
            assert_eq!(load::<Vec<u32>>(&path)?, [10, 20]);
            assert_eq!(fs::read(&path)?, saved);
            assert_eq!(fs::read(&backup)?, saved);
        }
        save(&path, &[30_u32])?;
        assert_eq!(fs::read(backup)?, saved);
        Ok(())
    }

    #[test]
    fn save_does_not_rotate_a_missing_or_corrupt_primary_over_a_good_backup() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        let backup = backup_path(&path)?;
        fs::write(&backup, b" 7\n")?;
        for broken in [
            None,
            Some(&b""[..]),
            Some(&b"{"[..]),
            Some(&b"\"\xff\""[..]),
        ] {
            if let Some(bytes) = broken {
                fs::write(&path, bytes)?;
            }
            save(&path, &9)?;
            assert_eq!(load::<u32>(&path)?, 9);
            assert_eq!(fs::read(&backup)?, b" 7\n");
        }
        Ok(())
    }

    #[test]
    fn primary_wins_and_next_save_replaces_damaged_backup() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        let backup = backup_path(&path)?;
        fs::write(&path, b"42\n")?;
        fs::write(&backup, b"bad")?;
        assert_eq!(load::<u32>(&path)?, 42);
        save(&path, &43)?;
        assert_eq!(fs::read(backup)?, b"42\n");
        assert_eq!(load::<u32>(&path)?, 43);
        Ok(())
    }

    #[test]
    fn neither_load_nor_save_discards_the_only_evidence_of_state() -> Result<()> {
        for (has_primary, has_backup) in [(true, false), (false, true), (true, true)] {
            let dir = tempdir()?;
            let path = dir.path().join("state.json");
            let backup = backup_path(&path)?;
            if has_primary {
                fs::write(&path, b"[1,")?;
            }
            if has_backup {
                fs::write(&backup, b"\xff")?;
            }
            let error = load::<Vec<u32>>(&path).unwrap_err().to_string();
            assert!(error.contains("state.json.bak"));
            assert!(save(&path, &[2]).is_err());
            assert_eq!(fs::read(&path).ok(), has_primary.then(|| b"[1,".to_vec()));
            assert_eq!(fs::read(&backup).ok(), has_backup.then(|| vec![0xff]));
        }
        Ok(())
    }

    #[test]
    fn valid_json_that_fails_both_schema_checks_is_an_error() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("queue.json");
        let backup = backup_path(&path)?;
        fs::write(&path, b"{}")?;
        fs::write(&backup, b"false")?;
        assert!(load::<Vec<String>>(&path).is_err());
        assert_eq!(fs::read(path)?, b"{}");
        assert_eq!(fs::read(backup)?, b"false");
        Ok(())
    }

    #[test]
    fn explicit_reset_preserves_both_originals_and_ignores_a_healthy_queue() -> Result<()> {
        use crate::model::Queue;
        let root = tempdir()?;
        let path = root.path().join("queue.json");
        let backup = backup_path(&path)?;
        fs::write(&path, b"{")?;
        fs::write(&backup, b"broken")?;
        assert!(load::<Queue>(&path).unwrap_err().is::<Unreadable>());
        let recovery = archive_unreadable_queue(root.path())?.unwrap();
        assert_eq!(fs::read(recovery.join("queue.json"))?, b"{");
        assert_eq!(fs::read(recovery.join("queue.json.bak"))?, b"broken");
        assert_eq!(fs::read(&path)?, fs::read(backup)?);
        assert!(load::<Queue>(&path)?.jobs.is_empty());
        assert!(archive_unreadable_queue(root.path())?.is_none());
        Ok(())
    }

    #[test]
    fn failed_serialization_preserves_both_generations() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        save(&path, &11)?;
        save(&path, &12)?;
        let non_string_keys = std::collections::BTreeMap::from([((1, 2), 3)]);
        assert!(save(&path, &non_string_keys).is_err());
        assert_eq!(fs::read(&path)?, b"12");
        assert_eq!(fs::read(backup_path(&path)?)?, b"11");
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn failed_backup_replacement_aborts_before_primary_and_cleans_staging_files() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        let backup = backup_path(&path)?;
        fs::write(&path, b"10")?;
        fs::create_dir(&backup)?;
        assert!(save(&path, &11).is_err());
        assert_eq!(fs::read(&path)?, b"10");
        assert!(backup.is_dir());
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn interruption_between_commits_leaves_last_committed_state_readable() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        let backup = backup_path(&path)?;
        save(&path, &1)?;
        save(&path, &2)?;
        let pending = stage(&path, b"3")?;
        commit(stage(&backup, &fs::read(&path)?)?, &backup)?;
        // An uncommitted file, even a complete one, must never win on restart.
        assert_eq!(load::<u32>(&path)?, 2);
        assert_eq!(fs::read(&backup)?, b"2");
        drop(pending);
        fs::remove_file(&path)?;
        assert_eq!(load::<u32>(&path)?, 2);
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn inaccessible_primary_never_opens_a_stale_backup() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        fs::create_dir(&path)?;
        assert!(load::<u32>(&path).is_err());
        let backup = backup_path(&path)?;
        fs::write(&backup, b"81")?;
        assert!(load::<u32>(&path).is_err());
        assert!(save(&path, &82).is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read(backup)?, b"81");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn read_only_corrupt_primary_must_be_preserved_before_recovery() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        save(&path, &7)?;
        fs::write(&path, b"[")?;
        let original = fs::metadata(&path)?.permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        fs::set_permissions(&path, locked)?;
        let recovered = load::<u32>(&path);
        fs::set_permissions(&path, original)?;
        assert!(recovered.is_err());
        assert_eq!(fs::read(&path)?, b"[");
        assert_eq!(fs::read(backup_path(&path)?)?, b"7");
        assert_eq!(fs::read_dir(dir.path())?.count(), 3);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn exclusive_windows_lock_never_causes_a_rollback_on_disk() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        save(&path, &1)?;
        save(&path, &2)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)?;
        assert!(load::<u32>(&path).is_err());
        drop(lock);
        assert_eq!(load::<u32>(&path)?, 2);
        assert_eq!(fs::read(backup_path(&path)?)?, b"1");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn transient_lock_reads_newest_generation() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempdir()?;
        let path = root.path().join("state.json");
        save(&path, &1)?;
        save(&path, &2)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)?;
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(170));
            drop(lock);
        });
        assert_eq!(load_with_recovery::<u32>(&path)?, (2, false));
        release.join().unwrap();
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_replaces_the_file_without_truncating_open_readers() -> Result<()> {
        use std::io::Read;

        let dir = tempdir()?;
        let path = dir.path().join("state.json");
        save(&path, &12345)?;
        let mut reader = fs::File::open(&path)?;
        save(&path, &6)?;
        let mut old = String::new();
        reader.read_to_string(&mut old)?;
        assert_eq!(old, "12345");
        assert_eq!(fs::read(path)?, b"6");
        Ok(())
    }
}
