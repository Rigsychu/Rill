#![cfg_attr(windows, windows_subsystem = "windows")]

mod desktop;
mod playback;
use anyhow::{Result, bail};
use rill::{app_dir, instance, protocol, registration, torrent};

/// Desktop file associations deliver a file URL on macOS and sometimes Linux.
/// All launch routes stop at the same confirmation or file selection screen.
fn activation(input: &str) -> Result<String> {
    if input.starts_with("rill:") {
        return protocol::parse_registered(input);
    }
    #[cfg(unix)]
    if input.starts_with("file:") {
        let url = url::Url::parse(input)?;
        anyhow::ensure!(
            url.query().is_none() && url.fragment().is_none(),
            "Choose a local .torrent file"
        );
        let path = url
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("Choose a local .torrent file"))?;
        return torrent::launch_file(
            path.to_str()
                .ok_or_else(|| anyhow::anyhow!("Choose a Unicode torrent path"))?,
        );
    }
    if !input.contains("://")
        && !input.to_ascii_lowercase().starts_with("magnet:")
        && input.to_ascii_lowercase().ends_with(".torrent")
    {
        return torrent::launch_file(input);
    }
    torrent::confirmation(input)
}

fn launch() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let background = matches!(args.as_slice(), [flag] if flag == "--background");
    let mut updated = None;
    let link = match args.as_slice() {
        [] => None,
        [flag, ..] if cfg!(rill_labs_preview) && flag.starts_with("--") => {
            bail!("Use the installed version of Rill for browser integration and updates.")
        }
        [_] if background => None,
        [flag] if flag == "--welcome" => None,
        [flag, id] if flag == "--updated" => {
            updated = Some(uuid::Uuid::parse_str(id)?);
            None
        }
        [flag] if flag == "--enable-browser" => return registration::set_enabled(true),
        [flag] if flag == "--setup-chrome" => return desktop::setup_chrome(),
        [flag] if flag == "--disable-browser" => return registration::set_enabled(false),
        #[cfg(windows)]
        [flag, uri] if flag == "--link" => Some(protocol::parse_registered(uri)?),
        #[cfg(unix)]
        [flag, uri] if flag == "--link" => Some(activation(uri)?),
        [url] => Some(activation(url)?),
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
    #[cfg(debug_assertions)]
    if let Err(error) = desktop::check_test_dir() {
        // Startup diagnostics must never be written into a rejected profile.
        eprintln!("{error:#}");
        std::process::exit(1);
    }
    if let Err(error) = launch() {
        desktop::show_error(&error);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_routes_keep_web_links_and_local_torrent_files_distinct() -> Result<()> {
        let url = "https://example.test/collection.torrent";
        assert_eq!(activation(url)?, url);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            activation("rill://add?url=https%3A%2F%2Fexample.test%2Fcollection.torrent")?,
            url
        );
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
        assert_eq!(activation(magnet)?, torrent::confirmation(magnet)?);
        let folder = tempfile::tempdir()?;
        let file = folder.path().join("雪 #1.TORRENT");
        std::fs::write(&file, b"Test path only")?;
        let text = file.to_str().unwrap();
        let link = activation(text)?;
        assert_eq!(link, format!("torrent-file:{text}"));
        #[cfg(unix)]
        {
            let file_url = url::Url::from_file_path(&file).unwrap();
            assert_eq!(activation(file_url.as_str())?, link);
            assert!(activation(&format!("{file_url}?q=extra")).is_err());
            assert!(activation("file:///tmp/notes.txt").is_err());
        }
        Ok(())
    }
}
