//! A Core update touches only the files that the Windows package owns.
//! Backups and staged files live on the installation volume. A failed move
//! or process launch puts the previous files back in reverse order.
use super::sha256;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Write,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, MoveFileW};

const FILES: &str = include_str!("../../assets/core-files.txt");
const LAYOUT: &str =
    "This copy has a different folder layout. Install the latest Core ZIP in a new folder.";
const PACKAGE: &str = "This package does not match Rill for Windows. No files were installed.";
const APP: &str = "Rill.exe";
const MANIFEST: &str = "extension/manifest.json";

#[derive(Debug)]
pub struct Staged {
    root: PathBuf,
    stage: TempDir,
    id: Uuid,
    files: Vec<(&'static str, String)>,
}

fn ordinary(path: &Path, directory: bool) -> Result<fs::Metadata> {
    let meta = path.symlink_metadata().context(LAYOUT)?;
    ensure!(
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && if directory {
                meta.is_dir()
            } else {
                meta.is_file()
            },
        LAYOUT
    );
    Ok(meta)
}

fn layout(root: &Path) -> Result<()> {
    ordinary(root, true)?;
    ordinary(&root.join("extension"), true)?;
    for name in FILES.lines() {
        ordinary(&root.join(name), false)?;
    }
    Ok(())
}

// Unlike std::fs::rename, never replace an unexpected destination. All
// moves are within one directory tree, so a cross-volume copy is unnecessary.
fn move_file(source: &Path, dest: &Path) -> std::io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    // SAFETY: both UTF-16 buffers are nul-terminated and live through the call.
    if unsafe { MoveFileW(wide(source).as_ptr(), wide(dest).as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn prefix(id: Uuid) -> String {
    format!(".rill-update-{id}")
}

impl Staged {
    pub(super) fn new(root: &Path, bytes: &[u8], digest: &str, version: &str) -> Result<Self> {
        layout(root)?;
        let id = Uuid::new_v4();
        let stage = tempfile::Builder::new()
            .prefix(&prefix(id))
            .rand_bytes(0)
            .tempdir_in(root)
            .context(
                "Cannot write to the Rill folder. Move Rill to a writable folder to update.",
            )?;
        fs::create_dir(stage.path().join("extension"))?;
        fs::create_dir(stage.path().join("previous"))?;
        fs::create_dir(stage.path().join("previous/extension"))?;
        let mut allowed: HashSet<&'static str> = FILES.lines().collect();
        let mut files = Vec::new();
        crate::zip_select::package(
            bytes,
            digest,
            allowed.len(),
            160 * 1024 * 1024,
            |path, data| {
                let name = allowed
                    .take(path.strip_prefix("Rill/").context(PACKAGE)?)
                    .context(PACKAGE)?;
                ensure!(!data.is_empty(), PACKAGE);
                if name == MANIFEST {
                    let incoming: serde_json::Value = serde_json::from_slice(data)?;
                    let current: serde_json::Value =
                        serde_json::from_str(include_str!("../../extension/manifest.json"))?;
                    ensure!(
                        incoming["version"] == version
                            && incoming["key"] == current["key"]
                            && incoming["name"] == "Rill",
                        PACKAGE
                    );
                }
                if name.ends_with(".exe") {
                    ensure!(data.starts_with(b"MZ"), PACKAGE);
                }
                let mut out = File::create_new(stage.path().join(name))?;
                out.write_all(data)?;
                out.sync_all()?;
                files.push((name, sha256(data)));
                Ok(())
            },
        )
        .context("Could not unpack the verified Core update")?;
        ensure!(allowed.is_empty(), PACKAGE);
        // Install the executable last, so a failure on a busy bridge or
        // browser resource will leave the running desktop binary in place.
        files.sort_by_key(|(name, _)| (*name == APP, *name == "rill-bridge.exe"));
        Ok(Self {
            root: root.to_owned(),
            stage,
            id,
            files,
        })
    }

    pub(crate) fn install(self) -> Result<()> {
        self.commit(|exe, id| {
            Command::new(exe)
                .current_dir(exe.parent().context(LAYOUT)?)
                .args(["--updated", &id.to_string()])
                .spawn()
                .context("Windows could not start the updated Rill")?;
            Ok(())
        })
    }

    fn commit(self, launch: impl FnOnce(&Path, Uuid) -> Result<()>) -> Result<()> {
        let dir = self.stage.path();
        let previous = dir.join("previous");
        layout(&self.root)?;
        layout(dir)?;
        ordinary(&previous, true)?;
        ordinary(&previous.join("extension"), true)?;
        let mut moved = Vec::new();
        let apply = (|| {
            for &(name, ref expected) in &self.files {
                let path = self.root.join(name);
                let incoming = dir.join(name);
                let backup = previous.join(name);
                move_file(&path, &backup).with_context(|| {
                    format!("Could not replace {name}. Close any app using it and try again.")
                })?;
                moved.push((name, false));
                move_file(&incoming, &path).with_context(|| format!("Could not install {name}"))?;
                moved.last_mut().unwrap().1 = true;
                // Verify the installed bytes before starting any code.
                ensure!(
                    ordinary(&path, false)?.len() <= 160 * 1024 * 1024
                        && sha256(&fs::read(&path)?) == *expected,
                    "The files changed during installation"
                );
            }
            launch(&self.root.join(APP), self.id)
        })();
        if let Err(error) = apply {
            let mut restored = true;
            for (name, installed) in moved.into_iter().rev() {
                let path = self.root.join(name);
                if installed && move_file(&path, &dir.join(name)).is_err() {
                    restored = false;
                    continue;
                }
                if move_file(&previous.join(name), &path).is_err() {
                    restored = false;
                }
            }
            if !restored {
                let folder = self.stage.keep();
                bail!(
                    "Windows blocked restoration. Keep the backup in {} and reinstall Core. {error}",
                    folder.display()
                );
            }
            return Err(error.context("Update stopped. The previous version is still in place."));
        }
        // The old EXE is still mapped. Keep a complete rollback set until
        // the new process has actually started and obtained the queue lock.
        let _ = self.stage.keep();
        Ok(())
    }
}

/// No paths are accepted from the command line. After getting the queue
/// lock, remove only known Core files and empty directories, never a tree.
pub fn finish(id: Uuid) -> Result<()> {
    let path = std::env::current_exe()?.with_file_name(prefix(id));
    // Windows can release the queue lock just before unmapping the EXE.
    for _ in 0..5 {
        if cleanup(&path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    cleanup(&path)
}

fn cleanup(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    ordinary(path, true)?;
    let old = path.join("previous");
    if old.try_exists()? {
        ordinary(&old, true)?;
        let extension = old.join("extension");
        if extension.try_exists()? {
            ordinary(&extension, true)?;
        }
        for name in FILES.lines() {
            let file = old.join(name);
            if file.try_exists()? {
                ordinary(&file, false)?;
                fs::remove_file(file)?;
            }
        }
        if extension.try_exists()? {
            fs::remove_dir(extension)?;
        }
        fs::remove_dir(old)?;
    }
    let empty = path.join("extension");
    if empty.try_exists()? {
        ordinary(&empty, true)?;
        fs::remove_dir(empty)?;
    }
    fs::remove_dir(path)?;
    Ok(())
}

#[cfg(test)]
fn fixture() -> Result<TempDir> {
    let folder = tempfile::tempdir()?;
    fs::create_dir(folder.path().join("extension"))?;
    for name in FILES.lines() {
        fs::write(folder.path().join(name), format!("before {name}"))?;
    }
    fs::create_dir(folder.path().join("media"))?;
    fs::write(folder.path().join("media/test"), b"media")?;
    fs::write(folder.path().join("user.txt"), b"untouched")?;
    Ok(folder)
}

#[cfg(test)]
pub(super) fn exercise_package(bytes: &[u8], version: &str) -> Result<()> {
    let temp = fixture()?;
    let root = temp.path();
    let digest = sha256(bytes);
    let stage = Staged::new(root, bytes, &digest, version)?;
    ensure!(stage.files.len() == FILES.lines().count());
    let mut corrupt = bytes.to_vec();
    let index = corrupt.len() / 2;
    corrupt[index] ^= 1;
    ensure!(Staged::new(root, &corrupt, &sha256(&corrupt), version).is_err());
    ensure!(Staged::new(root, bytes, &digest, "99.999.999").is_err());
    let outcome = stage.commit(|_, _| bail!("simulated launch failure"));
    ensure!(format!("{:#}", outcome.unwrap_err()).contains("simulated launch failure"));
    for name in FILES.lines() {
        assert_eq!(
            fs::read_to_string(root.join(name))?,
            format!("before {name}")
        );
    }
    // Exercise a sharing violation in the middle of the transaction.
    use std::os::windows::fs::OpenOptionsExt;
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(root.join("rill-bridge.exe"))?;
    let stage = Staged::new(root, bytes, &digest, version)?;
    assert!(
        stage
            .commit(|_, _| panic!("must not launch after lock failure"))
            .is_err()
    );
    drop(held);
    for name in FILES.lines() {
        assert_eq!(
            fs::read_to_string(root.join(name))?,
            format!("before {name}")
        );
    }
    let stage = Staged::new(root, bytes, &digest, version)?;
    let expected = stage.files.clone();
    let scratch = stage.stage.path().to_owned();
    stage.commit(|path, _| {
        assert_eq!(path, root.join(APP));
        Ok(())
    })?;
    assert!(scratch.join("previous/Rill.exe").is_file());
    cleanup(&scratch)?;
    for (name, digest) in expected {
        assert_eq!(sha256(&fs::read(root.join(name))?), digest);
    }
    assert_eq!(fs::read(root.join("media/test"))?, b"media");
    assert_eq!(fs::read(root.join("user.txt"))?, b"untouched");
    assert!(!fs::read_dir(root)?.any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".rill-update-")
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_install_plain_complete_packages() -> Result<()> {
        let folder = fixture()?;
        layout(folder.path())?;
        let digest = sha256(b"");
        for bad in [b"".as_slice(), b"PK\x05\x06", &[0; 128], &[255; 22]] {
            assert!(Staged::new(folder.path(), bad, &digest, "1.0.0").is_err());
        }
        let bridge = folder.path().join("rill-bridge.exe");
        fs::remove_file(&bridge)?;
        assert!(layout(folder.path()).is_err());
        fs::create_dir(&bridge)?;
        assert!(layout(folder.path()).is_err());
        Ok(())
    }

    #[test]
    fn cleanup_is_limited_to_the_previous_package_and_empty_folders() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let old = folder.path().join("previous");
        fs::create_dir(&old)?;
        fs::write(old.join(APP), b"old")?;
        fs::create_dir(old.join("extension"))?;
        fs::write(old.join("extension/manifest.json"), b"old")?;
        fs::write(old.join("THIRD-PARTY-NOTICES.txt"), b"old")?;
        fs::write(old.join("personal.txt"), b"keep")?;
        assert!(cleanup(folder.path()).is_err());
        assert!(!old.join(APP).exists());
        assert!(!old.join("THIRD-PARTY-NOTICES.txt").exists());
        assert!(!old.join("extension").exists());
        assert_eq!(fs::read(old.join("personal.txt"))?, b"keep");
        Ok(())
    }
}
