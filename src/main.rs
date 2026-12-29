#![windows_subsystem = "windows"]

mod desktop;
mod playback;
use anyhow::{Result, bail};
use rill::{app_dir, instance, protocol, registration, torrent};

fn launch() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let background = matches!(args.as_slice(), [flag] if flag == "--background");
    let mut updated = None;
    let link = match args.as_slice() {
        [] => None,
        [_] if background => None,
        [flag] if flag == "--welcome" => None,
        [flag, id] if flag == "--updated" => {
            updated = Some(uuid::Uuid::parse_str(id)?);
            None
        }
        [flag] if flag == "--enable-browser" => return registration::set_enabled(true),
        [flag] if flag == "--setup-chrome" => return desktop::setup_chrome(),
        [flag] if flag == "--disable-browser" => return registration::set_enabled(false),
        [flag, uri] if flag == "--link" => Some(protocol::parse(uri)?),
        [value]
            if !value.contains("://")
                && !value.to_ascii_lowercase().starts_with("magnet:")
                && value.to_ascii_lowercase().ends_with(".torrent") =>
        {
            Some(torrent::launch_file(value)?)
        }
        [url] => Some(torrent::confirmation(url)?),
        _ => bail!("Open Rill or pass one web link, magnet link or .torrent file"),
    };
    let dir = app_dir()?;
    let owner = if updated.is_some() {
        instance::claim_after_update(&dir)?
    } else if background {
        instance::claim_background(&dir)?
    } else {
        instance::claim(&dir, link.as_deref())?
    };
    let Some(owner) = owner else {
        return Ok(());
    };
    desktop::run(dir, owner, link, background, updated)
}

fn main() {
    if let Err(error) = launch() {
        desktop::show_error(&error);
        std::process::exit(1);
    }
}
