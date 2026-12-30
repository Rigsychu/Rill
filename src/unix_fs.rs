//! Unix primitives shared by staging, torrent storage and the updater.
use std::{
    ffi::CString,
    fs::{self, File},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

fn valid(meta: &fs::Metadata) -> bool {
    meta.is_dir() || (meta.is_file() && meta.nlink() == 1)
}

/// Unix descriptors keep an inode open, but do not prevent another rename.
/// Recheck the directory entry before acting on a previously inspected path.
pub(crate) fn check_path(path: &Path, handle: &File) -> io::Result<()> {
    let entry = fs::symlink_metadata(path)?;
    let held = handle.metadata()?;
    if !valid(&entry) || (entry.dev(), entry.ino()) != (held.dev(), held.ino()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "A download path changed while in use",
        ));
    }
    Ok(())
}

pub(crate) fn pin_directory(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    check_path(path, &file)?;
    Ok(file)
}

enum Access {
    Read,
    Update,
    CreateOrUpdate,
}

fn open_file(path: &Path, access: Access) -> io::Result<File> {
    let create = matches!(access, Access::CreateOrUpdate);
    // Never open a device or block on a FIFO. Check the actual handle as
    // well, before allowing any writes to a resumed download.
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.nlink() == 1 => (),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a regular file with one name",
            ));
        }
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let file = File::options()
        .read(true)
        .write(!matches!(access, Access::Read))
        .create(create)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a regular file",
        ));
    }
    check_path(path, &file)?;
    Ok(file)
}

pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    open_file(path, Access::Read)
}

pub(crate) fn open_partial(path: &Path) -> io::Result<File> {
    open_file(path, Access::CreateOrUpdate)
}

pub(crate) fn open_saved_partial(path: &Path) -> io::Result<File> {
    open_file(path, Access::Update)
}

/// Each HTTP range needs an independent seek position. File::try_clone
/// shares its cursor on Unix, so reopen only the original partial file.
pub(crate) fn reopen_partial(path: &Path, original: &File) -> io::Result<File> {
    let file = open_saved_partial(path)?;
    let new = file.metadata()?;
    let old = original.metadata()?;
    if (old.dev(), old.ino()) != (new.dev(), new.ino()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The partial file was replaced during the download",
        ));
    }
    Ok(file)
}

/// Atomic publication for both files and directories. Never fall back to
/// ordinary rename if the volume doesn't support an exclusive rename.
pub(crate) fn move_new(source: &Path, dest: &Path) -> io::Result<()> {
    if !valid(&fs::symlink_metadata(source)?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a regular file or folder",
        ));
    }
    let path = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    };
    let from = path(source)?;
    let to = path(dest)?;
    // SAFETY: both buffers are NUL terminated and live throughout the call.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    // SAFETY: same lifetime and string guarantees as the Linux call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::symlink;

    #[test]
    fn range_writers_keep_separate_positions_and_require_the_original_file() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("download.part");
        let file = open_partial(&path)?;
        assert_eq!(file.metadata()?.mode() & 0o077, 0);
        let mut first = reopen_partial(&path, &file)?;
        let mut second = reopen_partial(&path, &file)?;
        second.seek(SeekFrom::Start(3))?;
        first.write_all(b"abc")?;
        second.write_all(b"def")?;
        assert_eq!(fs::read(&path)?, b"abcdef");

        let moved = root.path().join("original");
        fs::rename(&path, &moved)?;
        assert!(reopen_partial(&path, &file).is_err());
        assert!(!path.exists());
        fs::write(&path, b"abcdef")?;
        assert!(reopen_partial(&path, &file).is_err());
        fs::remove_file(&path)?;
        symlink(&moved, &path)?;
        assert!(reopen_partial(&path, &file).is_err());
        assert!(open_partial(&path).is_err());
        fs::remove_file(&path)?;
        fs::hard_link(&moved, &path)?;
        assert!(reopen_partial(&path, &file).is_err());
        assert!(open_partial(&path).is_err());
        assert_eq!(fs::read(&moved)?, b"abcdef");
        Ok(())
    }

    #[test]
    fn exclusive_moves_respect_files_folders_and_dangling_entries() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("partial");
        let dest = root.path().join("exists");
        fs::write(&source, b"new")?;
        fs::write(&dest, b"old")?;
        assert_eq!(
            move_new(&source, &dest).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&dest)?, b"old");
        fs::remove_file(&dest)?;
        symlink("missing", &dest)?;
        assert!(move_new(&source, &dest).is_err());
        assert!(dest.is_symlink());
        fs::remove_file(&dest)?;
        move_new(&source, &dest)?;
        assert_eq!(fs::read(&dest)?, b"new");
        fs::remove_file(&dest)?;
        fs::create_dir(&source)?;
        fs::create_dir(&dest)?;
        assert!(move_new(&source, &dest).is_err());
        fs::remove_dir(&dest)?;
        move_new(&source, &dest)?;
        assert!(dest.is_dir());
        Ok(())
    }
}
