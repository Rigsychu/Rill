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
use std::path::PathBuf;

pub const APP_NAME: &str = if cfg!(rill_labs_preview) {
    "Rill Labs"
} else {
    "Rill"
};

pub fn app_dir() -> Result<PathBuf> {
    let dir = if let Some(path) = std::env::var_os("RILL_DATA_DIR") {
        let dir = PathBuf::from(path);
        anyhow::ensure!(dir.is_absolute(), "RILL_DATA_DIR must be an absolute path");
        dir
    } else {
        dirs::data_local_dir()
            .context("Cannot find local app data")?
            .join(APP_NAME)
    };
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
