use super::{
    HOST,
    host::{bridge_path, manifest, owned},
    user_file::{Change, apply, read},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

// Chromium looks up native hosts in the browser's user data directory,
// alongside (not inside) its individual profiles.
#[cfg(target_os = "linux")]
const BROWSERS: [&str; 3] = ["google-chrome", "chromium", "microsoft-edge"];
#[cfg(target_os = "macos")]
const BROWSERS: [&str; 3] = ["Google/Chrome", "Chromium", "Microsoft Edge"];
#[cfg(target_os = "linux")]
const DERIVATIVES: &[&str] = &[
    "BraveSoftware/Brave-Browser",
    "vivaldi",
    "net.imput.helium",
    "google-chrome-beta",
    "google-chrome-unstable",
    "google-chrome-for-testing",
    "microsoft-edge-beta",
    "microsoft-edge-dev",
];
#[cfg(target_os = "macos")]
const DERIVATIVES: &[&str] = &[
    "BraveSoftware/Brave-Browser",
    "Vivaldi",
    "net.imput.helium",
    "Google/Chrome Beta",
    "Google/Chrome Dev",
    "Google/Chrome Canary",
    "Google/Chrome for Testing",
    "Microsoft Edge Beta",
    "Microsoft Edge Dev",
    "Microsoft Edge Canary",
];

fn location() -> Result<(PathBuf, PathBuf)> {
    let base = dirs::config_dir().context("Cannot locate your browser settings directory")?;
    ensure!(
        base.is_absolute(),
        "Expected an absolute settings directory"
    );
    Ok((base, bridge_path(&std::env::current_exe()?)))
}

fn hosts(base: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    BROWSERS
        .into_iter()
        .chain(
            DERIVATIVES
                .iter()
                .copied()
                .filter(|name| base.join(name).is_dir()),
        )
        .map(|name| {
            base.join(name)
                .join("NativeMessagingHosts")
                .join(format!("{HOST}.json"))
        })
}

fn expected(bridge: &Path) -> Result<Value> {
    let meta = fs::symlink_metadata(bridge)
        .with_context(|| format!("Cannot find {}", bridge.display()))?;
    ensure!(
        meta.is_file() && meta.permissions().mode() & 0o111 != 0,
        "Rill's browser bridge must be an executable file"
    );
    manifest(bridge)
}

fn installed(base: &Path, bridge: &Path) -> Result<bool> {
    let wanted = expected(bridge)?;
    for path in hosts(base) {
        let Some(bytes) = read(&path)? else {
            return Ok(false);
        };
        if serde_json::from_slice::<Value>(&bytes)? != wanted {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn enabled() -> bool {
    location()
        .and_then(|(base, bridge)| installed(&base, &bridge))
        .unwrap_or(false)
}

fn configure(base: &Path, bridge: &Path, enable: bool) -> Result<()> {
    // A moved installation can be unregistered even if the bridge is gone.
    let after = if enable {
        Some(serde_json::to_vec_pretty(&expected(bridge)?)?)
    } else {
        None
    };
    let mut changes = Vec::new();
    let mut cleanup = Ok(());
    for path in hosts(base) {
        let before = match read(&path) {
            Ok(bytes) => bytes,
            Err(e) if !enable => {
                cleanup = cleanup.and(Err(e));
                continue;
            }
            Err(e) => return Err(e),
        };
        if let Some(bytes) = &before
            && !serde_json::from_slice::<Value>(bytes).is_ok_and(|v| owned(&v))
        {
            ensure!(
                !enable,
                "Another host owns {}. No changes made",
                path.display()
            );
            continue;
        }
        let change = Change {
            path,
            before,
            after: after.clone(),
        };
        if enable {
            changes.push(change);
        } else {
            // Revoke every verified registration, even if another browser's
            // directory isn't accessible.
            cleanup = cleanup.and(apply(&[change]));
        }
    }
    apply(&changes)?;
    cleanup
}

pub fn set_enabled(enable: bool) -> Result<()> {
    let (base, bridge) = location()?;
    configure(&base, &bridge, enable).context("Cannot update Rill browser integration")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn fixture(dir: &Path) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let path = dir.join("rill-bridge");
        fs::write(&path, b"fixture")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        Ok(path)
    }

    #[test]
    fn registers_only_per_user_hosts_and_can_refresh_or_remove_them() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("browser settings");
        let first = fixture(&temp.path().join("Rill.app/Contents/MacOS"))?;
        let other = fixture(&temp.path().join("new path"))?;
        assert!(!installed(&base, &first)?);
        assert!(!base.exists());
        fs::create_dir_all(base.join(DERIVATIVES[0]))?;
        configure(&base, &first, true)?;
        configure(&base, &first, true)?;
        assert_eq!(hosts(&base).count(), 4);
        assert!(!base.join(DERIVATIVES[1]).exists());
        assert!(installed(&base, &first)?);
        assert!(!installed(&base, &other)?);
        for path in hosts(&base) {
            assert!(path.ends_with("NativeMessagingHosts/com.rill.downloads.json"));
            assert_eq!(fs::metadata(path)?.permissions().mode() & 0o077, 0);
        }
        configure(&base, &other, true)?;
        assert!(installed(&base, &other)?);
        fs::remove_file(&other)?;
        configure(&base, &other, false)?;
        assert!(hosts(&base).all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn refuses_foreign_or_redirected_hosts_and_rolls_back_install() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("settings");
        let bridge = fixture(&temp.path().join("app"))?;
        let first = hosts(&base).next().unwrap();
        let last = hosts(&base).last().unwrap();
        let dir = last.parent().unwrap();
        fs::create_dir_all(dir)?;
        fs::write(&last, b"foreign")?;
        assert!(configure(&base, &bridge, true).is_err());
        assert!(!first.exists());
        fs::remove_file(&last)?;
        fs::remove_dir(dir)?;
        symlink(temp.path(), dir)?;
        assert!(configure(&base, &bridge, true).is_err());
        assert!(!first.exists() && !last.exists());
        fs::remove_file(dir)?;
        configure(&base, &bridge, true)?;
        fs::write(&last, b"foreign")?;
        configure(&base, &bridge, false)?;
        assert!(!first.exists());
        assert_eq!(fs::read(&last)?, b"foreign");
        Ok(())
    }
}
