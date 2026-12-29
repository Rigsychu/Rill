//! Shared code for Rill and its Chrome Native Messaging host.
pub mod appearance;
pub mod checksum;
pub mod child;
pub mod client;
mod connectivity;
pub mod destination;
pub mod engine;
pub mod http;
pub mod inbox;
pub mod instance;
pub mod limiter;
pub mod links;
pub mod media;
pub mod model;
pub mod names;
pub mod power;
pub mod preflight;
mod privacy;
pub mod probe;
pub mod protocol;
pub mod quality;
pub mod ranges;
pub mod registration;
pub mod retry;
pub mod routing;
pub mod shell;
pub mod speed;
pub mod storage;
pub mod torrent;
mod transfer;
pub mod tray;
pub mod update;
pub mod wire;
pub mod work;
pub mod zip_select;

use anyhow::{Context, Result};
use std::path::PathBuf;

pub fn app_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("RILL_DATA_DIR") {
        let dir = PathBuf::from(path);
        anyhow::ensure!(dir.is_absolute(), "RILL_DATA_DIR must be an absolute path");
        return Ok(dir);
    }
    Ok(dirs::data_local_dir()
        .context("Cannot find local app data")?
        .join("Rill"))
}
