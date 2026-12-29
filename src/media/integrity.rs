//! Check the full edition's bundled helpers lazily. Opening the window,
//! checking extension status, and ordinary downloads never hash media files.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use tokio::sync::OnceCell;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const PINNED: &str = include_str!("../../media-notices/SHA256SUMS.txt");

fn assets() -> impl Iterator<Item = (&'static str, &'static str)> {
    PINNED
        .lines()
        .map(|line| line.split_once("  ").expect("malformed bundled checksum"))
}

pub(super) fn present(root: &Path) -> bool {
    assets().all(|(_, name)| root.join(name).is_file())
}

struct Verified {
    root: PathBuf,
    // Retain read-only handles so the verified files stay in place. A restart
    // releases them for updates and checks the next set on first use.
    _handles: Vec<File>,
}

static VERIFIED: OnceCell<Verified> = OnceCell::const_new();

pub(super) async fn verify(root: &Path) -> Result<()> {
    let verified = VERIFIED
        .get_or_try_init(|| async {
            let path = root.to_owned();
            tokio::task::spawn_blocking(move || pin(&path, assets()))
                .await
                .context("Could not start media verification")?
        })
        .await
        .context(
            "Couldn’t verify the media tools. Restore the media folder from the full Rill package.",
        )?;
    ensure!(
        verified.root == root,
        "Restart Rill after moving its media folder"
    );
    // The pinned handles keep the approved files in place. Reject extra
    // folder members as well, including ones added since the first use.
    check_members(root, assets())?;
    Ok(())
}

fn check_members<'a>(root: &Path, files: impl Iterator<Item = (&'a str, &'a str)>) -> Result<()> {
    let mut expected = files
        .map(|(_, name)| name)
        .collect::<std::collections::HashSet<_>>();
    for entry in std::fs::read_dir(root)? {
        ensure!(
            entry?
                .file_name()
                .to_str()
                .is_some_and(|name| expected.remove(name)),
            "Unexpected file in Rill’s media folder. Restore the original media folder."
        );
    }
    ensure!(expected.is_empty(), "Rill’s media folder is incomplete");
    Ok(())
}

fn pin<'a>(root: &Path, files: impl Iterator<Item = (&'a str, &'a str)>) -> Result<Verified> {
    let dir = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root)?;
    let meta = dir.metadata()?;
    ensure!(
        meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Invalid media folder"
    );
    let mut handles = vec![dir];
    let mut buffer = vec![0; 256 * 1024];
    for (checksum, name) in files {
        let mut file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root.join(name))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Invalid media file {name}"
        );
        let mut sha = Sha256::new();
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            sha.update(&buffer[..n]);
        }
        ensure!(
            format!("{:x}", sha.finalize()) == checksum,
            "Unexpected contents in {name}"
        );
        handles.push(file);
    }
    Ok(Verified {
        root: root.to_owned(),
        _handles: handles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_helpers_and_releases_files_on_drop() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("example.bin");
        let spec = || {
            std::iter::once((
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "example.bin",
            ))
        };
        assert!(pin(temp.path(), spec()).is_err());
        std::fs::write(&path, b"abc")?;
        check_members(temp.path(), spec())?;
        let extra = temp.path().join("unlisted.txt");
        std::fs::write(&extra, b"other")?;
        assert!(check_members(temp.path(), spec()).is_err());
        std::fs::remove_file(extra)?;
        let held = pin(temp.path(), spec())?;
        assert_eq!(std::fs::read(&path)?, b"abc");
        assert!(File::options().write(true).open(&path).is_err());
        drop(held);
        std::fs::write(&path, b"different")?;
        assert!(pin(temp.path(), spec()).is_err());
        Ok(())
    }

    #[test]
    fn embedded_manifest_covers_the_executables_and_libraries() {
        let mut names = std::collections::HashSet::new();
        for (hash, name) in assets() {
            assert_eq!(crate::checksum::normalize(hash).unwrap(), hash);
            assert_eq!(Path::new(name).file_name().unwrap(), name);
            assert!(names.insert(name));
        }
        assert_eq!(names.len(), 11);
        for name in ["yt-dlp.exe", "deno.exe", "ffmpeg.exe", "ffprobe.exe"] {
            assert!(names.contains(name));
        }
    }
}
