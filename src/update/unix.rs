//! Portable Linux folders and Mac bundles can be swapped in one filesystem
//! operation. Keep the old tree until the new process owns the queue.
use super::sha256;
use crate::unix_fs::{check_path, open_regular, pin_directory};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeSet,
    ffi::CString,
    fs::{self, File},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;
use uuid::Uuid;

const FILES: &str = include_str!("../../assets/core-files.txt");
const LAYOUT: &str = "Keep Rill in its own folder with the original package files. To update a custom installation, download the latest release from GitHub.";
const PACKAGE: &str = "This package does not match this copy of Rill. No files were installed.";
#[cfg(target_os = "linux")]
const BUNDLE: &str = "Rill";
#[cfg(target_os = "macos")]
const BUNDLE: &str = "Rill.app";

pub(super) fn root(exe: &Path) -> Result<PathBuf> {
    ensure!(exe.file_name().is_some_and(|n| n == "Rill"), LAYOUT);
    #[cfg(target_os = "macos")]
    {
        ensure!(exe.ends_with("Contents/MacOS/Rill"), LAYOUT);
        Ok(exe.ancestors().nth(3).context(LAYOUT)?.to_owned())
    }
    #[cfg(target_os = "linux")]
    {
        let root = exe.parent().context(LAYOUT)?;
        ensure!(
            root != Path::new("/opt/rill"),
            "This copy is managed by your system. Install the new Rill .deb package from GitHub to update."
        );
        Ok(root.to_owned())
    }
}

fn member(name: &str) -> String {
    #[cfg(target_os = "linux")]
    return name.strip_suffix(".exe").unwrap_or(name).to_owned();
    #[cfg(target_os = "macos")]
    match name.strip_suffix(".exe") {
        Some(bin) => format!("Contents/MacOS/{bin}"),
        None => format!("Contents/Resources/{name}"),
    }
}

fn files() -> BTreeSet<String> {
    let files = FILES.lines().map(member);
    #[cfg(target_os = "macos")]
    let files = files.chain(
        [
            "Contents/Info.plist",
            "Contents/Resources/Rill.icns",
            "Contents/_CodeSignature/CodeResources",
        ]
        .map(String::from),
    );
    files.collect()
}

fn prefix(id: Uuid) -> String {
    format!(".rill-update-{id}")
}

/// Require exactly a package, including its directories. Refuse to exchange
/// an installation containing the user's own files, links or extra folders.
fn layout(root: &Path) -> Result<File> {
    let handle = pin_directory(root).context(LAYOUT)?;
    let meta = handle.metadata()?;
    // SAFETY: geteuid takes no parameters.
    ensure!(
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o002 == 0,
        LAYOUT
    );
    let mut expected = files();
    let mut directories = BTreeSet::new();
    for name in &expected {
        directories.extend(
            Path::new(name)
                .ancestors()
                .skip(1)
                .filter(|path| !path.as_os_str().is_empty())
                .map(PathBuf::from),
        );
    }
    let mut scan = vec![root.to_owned()];
    while let Some(directory) = scan.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root)?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                ensure!(directories.remove(relative), LAYOUT);
                scan.push(path);
            } else {
                ensure!(
                    kind.is_file() && expected.remove(relative.to_str().context(LAYOUT)?),
                    LAYOUT
                );
                open_regular(&path).context(LAYOUT)?;
            }
        }
    }
    ensure!(expected.is_empty() && directories.is_empty(), LAYOUT);
    check_path(root, &handle)?;
    Ok(handle)
}

fn executable(bytes: &[u8]) -> bool {
    #[cfg(target_os = "linux")]
    return bytes.starts_with(b"\x7fELF\x02\x01") && bytes.get(18..20) == Some(&[62, 0]);
    #[cfg(target_os = "macos")]
    {
        let cpu = if cfg!(target_arch = "aarch64") { 12 } else { 7 };
        bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe, cpu, 0, 0, 1])
    }
}

fn swap(a: &Path, b: &Path) -> Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both directory names are live NUL-terminated strings. Only
    // exchange existing trees, never fall back to overwriting a path.
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    // SAFETY: same path and lifetime guarantees as the Linux call.
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error())
            .context("Cannot exchange the Rill app on this volume");
    }
    Ok(())
}

#[derive(Debug)]
pub struct Staged {
    root: PathBuf,
    current: File,
    stage: TempDir,
    id: Uuid,
    hashes: Vec<(String, String)>,
}

impl Staged {
    pub(super) fn new(root: &Path, bytes: &[u8], digest: &str, version: &str) -> Result<Self> {
        let current = layout(root)?;
        let id = Uuid::new_v4();
        let stage = tempfile::Builder::new()
            .prefix(&prefix(id))
            .rand_bytes(0)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root.parent().context(LAYOUT)?)
            .context("Move Rill to a folder you can write to before updating")?;
        let bundle = stage.path().join(BUNDLE);
        let mut allowed = files();
        let mut hashes = vec![];
        let manifest = member("extension/manifest.json");
        let app = member("Rill.exe");
        let bridge = member("rill-bridge.exe");
        let base = format!("{BUNDLE}/");
        crate::zip_select::package(
            bytes,
            digest,
            allowed.len(),
            160 * 1024 * 1024,
            |path, data| {
                let name = allowed
                    .take(path.strip_prefix(&base).context(PACKAGE)?)
                    .context(PACKAGE)?;
                ensure!(!data.is_empty(), PACKAGE);
                if name == manifest {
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
                let program = name == app || name == bridge;
                ensure!(!program || executable(data), PACKAGE);
                let path = bundle.join(&name);
                fs::create_dir_all(path.parent().context(PACKAGE)?)?;
                let mut out = File::create_new(&path)?;
                out.write_all(data)?;
                out.set_permissions(fs::Permissions::from_mode(if program {
                    0o755
                } else {
                    0o644
                }))?;
                out.sync_all()?;
                hashes.push((name, sha256(data)));
                Ok(())
            },
        )
        .context("Could not unpack the verified Core update")?;
        ensure!(allowed.is_empty(), PACKAGE);
        layout(&bundle)?;
        #[cfg(target_os = "macos")]
        ensure!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(&bundle)
                .status()?
                .success(),
            "macOS could not verify the new app bundle"
        );
        Ok(Self {
            root: root.to_owned(),
            current,
            stage,
            id,
            hashes,
        })
    }

    pub(crate) fn install(self) -> Result<()> {
        self.commit(|exe, id| {
            Command::new(exe)
                .current_dir(exe.parent().context(LAYOUT)?)
                .args(["--updated", &id.to_string()])
                .spawn()
                .context("Could not start the updated Rill")?;
            Ok(())
        })
    }

    fn commit(self, launch: impl FnOnce(&Path, Uuid) -> Result<()>) -> Result<()> {
        let replacement = self.stage.path().join(BUNDLE);
        layout(&self.root)?;
        check_path(&self.root, &self.current)?;
        let incoming = layout(&replacement)?;
        swap(&self.root, &replacement)?;
        // Once the previous app is in staging, never let TempDir discard it.
        let backup = self.stage.keep();
        let result = (|| {
            check_path(&self.root, &incoming)?;
            check_path(&replacement, &self.current)?;
            for (name, hash) in &self.hashes {
                let mut bytes = Vec::new();
                open_regular(&self.root.join(name))?
                    .take(160 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)?;
                ensure!(
                    sha256(&bytes) == *hash,
                    "The installed files changed during the update"
                );
            }
            launch(&self.root.join(member("Rill.exe")), self.id)
        })();
        if let Err(error) = result {
            if swap(&self.root, &replacement).is_err() {
                bail!(
                    "Rill could not restore the previous version. Keep the backup in {}. {error}",
                    backup.display()
                );
            }
            let _ = cleanup(&backup);
            return Err(error.context("Update stopped. The previous version is still in place."));
        }
        Ok(())
    }
}

pub fn finish(id: Uuid) -> Result<()> {
    let folder = root(&std::env::current_exe()?)?;
    cleanup(&folder.with_file_name(prefix(id)))
}

fn cleanup(backup: &Path) -> Result<()> {
    if !backup.try_exists()? {
        return Ok(());
    }
    let handle = pin_directory(backup)?;
    let bundle = backup.join(BUNDLE);
    let previous = layout(&bundle)?;
    check_path(backup, &handle)?;
    check_path(&bundle, &previous)?;
    let mut directories = BTreeSet::new();
    for name in files() {
        let path = bundle.join(name);
        fs::remove_file(&path)?;
        directories.extend(
            path.ancestors()
                .skip(1)
                .take_while(|dir| dir.starts_with(&bundle))
                .map(PathBuf::from),
        );
    }
    for dir in directories.iter().rev() {
        fs::remove_dir(dir)?;
    }
    fs::remove_dir(backup)?;
    Ok(())
}

#[cfg(test)]
fn fixture(parent: &Path) -> Result<PathBuf> {
    let bundle = parent.join(BUNDLE);
    for name in files() {
        let path = bundle.join(&name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, format!("original {name}"))?;
    }
    Ok(bundle)
}

#[cfg(test)]
pub(super) fn exercise_package(bytes: &[u8], version: &str) -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = fixture(parent.path())?;
    let digest = sha256(bytes);
    ensure!(Staged::new(&root, bytes, &digest, "99.999.999").is_err());
    let stage = Staged::new(&root, bytes, &digest, version)?;
    ensure!(stage.commit(|_, _| bail!("simulated failure")).is_err());
    for name in files() {
        assert_eq!(
            fs::read_to_string(root.join(&name))?,
            format!("original {name}")
        );
    }
    let stage = Staged::new(&root, bytes, &digest, version)?;
    let backup = stage.stage.path().to_owned();
    stage.commit(|exe, _| {
        ensure!(exe.metadata()?.mode() & 0o111 != 0);
        ensure!(executable(&fs::read(exe)?));
        Ok(())
    })?;
    cleanup(&backup)?;
    ensure!(!backup.exists());
    layout(&root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_requires_only_plain_package_files() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let dir = fixture(parent.path())?;
        layout(&dir)?;
        assert_eq!(super::root(&dir.join(member("Rill.exe")))?, dir);
        fs::write(dir.join("personal-file"), "keep")?;
        assert!(layout(&dir).is_err());
        fs::remove_file(dir.join("personal-file"))?;
        let app = dir.join(member("Rill.exe"));
        fs::remove_file(&app)?;
        std::os::unix::fs::symlink("other", &app)?;
        assert!(layout(&dir).is_err());
        Ok(())
    }
}
