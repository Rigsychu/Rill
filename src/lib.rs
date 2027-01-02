//! Shared code for Rill and its Chrome Native Messaging host.
pub mod appearance;
pub mod checksum;
#[cfg_attr(unix, path = "unix_child.rs")]
pub mod child;
pub mod client;
mod connectivity;
pub mod destination;
pub mod engine;
pub mod fusion;
pub mod http;
pub mod inbox;
pub mod instance;
pub mod lan;
pub mod limiter;
pub mod links;
pub mod media;
pub mod model;
pub mod names;
mod pacing;
pub mod power;
pub mod preflight;
mod privacy;
pub mod probe;
pub mod protocol;
pub mod quality;
pub mod ranges;
pub mod recipes;
pub mod registration;
pub mod retry;
pub mod routing;
pub mod shell;
pub mod speed;
pub mod storage;
pub mod torrent;
mod transfer;
pub mod transport;
pub mod tray;
#[cfg(unix)]
pub(crate) mod unix_fs;
pub mod update;
pub mod wire;
pub mod work;
pub mod zip_select;

use anyhow::{Context, Result};
use std::{ffi::OsString, path::PathBuf};

pub const APP_NAME: &str = if cfg!(rill_labs_preview) {
    "Rill Labs"
} else {
    "Rill"
};

const DATA_DIR_VAR: &str = "RILL_DATA_DIR";

// The shell and a long-running browser may have different environments.
// Keep the recovery selection in Rill's own folder so both see the same
// queue. Never search for or activate an old backup automatically.
#[cfg(windows)]
fn selected_profile(root: PathBuf) -> Result<PathBuf> {
    use std::{
        fs,
        io::{ErrorKind, Read},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    let selector = root.join("active-profile.txt");
    let file = match fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&selector)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(root),
        Err(e) => return Err(e).context("Cannot read Rill's active profile"),
    };
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Expected a regular Rill profile selector"
    );
    let mut value = String::new();
    file.take(129).read_to_string(&mut value)?;
    let name = value.trim_end_matches(['\r', '\n']);
    anyhow::ensure!(
        value.len() <= 128
            && !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && names::sanitize(name) == name,
        "Invalid folder name in {}",
        selector.display()
    );
    let dir = root.join(name);
    let meta = fs::symlink_metadata(&dir).context("Cannot find Rill's selected profile")?;
    anyhow::ensure!(
        meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Expected a local Rill profile folder"
    );
    anyhow::ensure!(
        dir.join("queue.json").try_exists()? || dir.join("queue.json.bak").try_exists()?,
        "The selected Rill profile has no queue. Check {} before continuing.",
        dir.display()
    );
    Ok(dir)
}

fn resolve_data_dir(
    process: Option<OsString>,
    default: impl FnOnce() -> Result<PathBuf>,
) -> Result<PathBuf> {
    if let Some(path) = process {
        let dir = PathBuf::from(path);
        anyhow::ensure!(dir.is_absolute(), "RILL_DATA_DIR must be an absolute path");
        return Ok(dir);
    }
    let root = default()?;
    #[cfg(windows)]
    let root = selected_profile(root)?;
    Ok(root)
}

pub fn app_dir() -> Result<PathBuf> {
    let dir = resolve_data_dir(std::env::var_os(DATA_DIR_VAR), || {
        Ok(dirs::data_local_dir()
            .context("Cannot find local app data")?
            .join(APP_NAME))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let metadata = unix_fs::pin_directory(&dir)?.metadata()?;
        // SAFETY: geteuid has no arguments.
        anyhow::ensure!(
            metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0,
            "Rill needs a data folder owned by you that other users cannot change"
        );
    }
    Ok(dir)
}

/// Resource directory of the current installation. Keep the Mac app bundle
/// read-only and keep its data in the user's Application Support directory.
pub fn install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let directory = exe.parent().context("Missing Rill install folder")?;
    #[cfg(target_os = "macos")]
    if directory.ends_with("Contents/MacOS") {
        return Ok(directory.with_file_name("Resources"));
    }
    Ok(directory.to_owned())
}

pub fn extension_dir() -> Result<PathBuf> {
    let path = install_dir()?.join("extension");
    #[cfg(debug_assertions)]
    let path = if path.is_dir() {
        path
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("extension")
    };
    anyhow::ensure!(
        path.join("manifest.json").is_file(),
        "The browser extension is missing. Install the complete Rill package."
    );
    Ok(path)
}

#[cfg(all(test, windows))]
mod profile_tests {
    use super::*;
    use std::fs;

    #[test]
    fn stale_launcher_uses_saved_profile_without_changing_explicit_overrides() -> Result<()> {
        let root = tempfile::tempdir()?;
        let default = || Ok(root.path().to_owned());
        assert_eq!(resolve_data_dir(None, default)?, root.path());
        let saved = root.path().join("recovered-1");
        fs::create_dir(&saved)?;
        fs::write(saved.join("queue.json.bak"), b"{}")?;
        fs::write(root.path().join("active-profile.txt"), "recovered-1\r\n")?;
        assert_eq!(resolve_data_dir(None, default)?, saved);
        fs::rename(saved.join("queue.json.bak"), saved.join("queue.json"))?;
        assert_eq!(resolve_data_dir(None, default)?, saved);
        let isolated = root.path().join("isolated");
        assert_eq!(
            resolve_data_dir(Some(isolated.clone().into_os_string()), || {
                panic!("An explicit profile must not read the profile selector")
            })?,
            isolated
        );
        Ok(())
    }

    #[test]
    fn invalid_or_missing_profile_does_not_open_an_empty_queue() -> Result<()> {
        let base = tempfile::tempdir()?;
        let root = base.path().join("profiles");
        fs::create_dir_all(root.join("empty"))?;
        fs::write(base.path().join("queue.json"), b"{}")?;
        for name in [
            "",
            "..",
            "../",
            r"C:\outside",
            "empty",
            "missing",
            "a\nb",
            &"a".repeat(129),
        ] {
            fs::write(root.join("active-profile.txt"), name)?;
            assert!(selected_profile(root.clone()).is_err());
        }
        assert!(resolve_data_dir(Some("relative".into()), || Ok(root.clone())).is_err());
        assert!(!root.join("queue.json").exists());
        assert!(!root.join("missing").exists());
        Ok(())
    }
}
