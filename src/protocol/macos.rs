//! Launch Services learns the rill scheme from CFBundleURLTypes. The
//! declaration cannot be removed from a signed application, so an explicit
//! per-user opt-in also gates every received URL.
use crate::registration::user_file::{Change, apply, read};
use anyhow::{Context, Result, ensure};
use objc2::rc::Retained;
use objc2_foundation::{NSBundle, NSString};
use std::path::{Path, PathBuf};

const BUNDLE: &str = "app.rill.downloads";
const CONSENT: &[u8] = b"app.rill.downloads/rill-v1\n";

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyDefaultHandlerForURLScheme(scheme: *const NSString) -> *mut NSString;
    fn LSSetDefaultHandlerForURLScheme(scheme: *const NSString, bundle: *const NSString) -> i32;
}

fn register() -> Result<()> {
    let bundle = NSBundle::mainBundle()
        .bundleIdentifier()
        .filter(|id| id.to_string() == BUNDLE)
        .context("Open the installed Rill.app to enable Rill links")?;
    let scheme = NSString::from_str("rill");
    // SAFETY: NSString and CFString are toll-free bridged. Copy returns a
    // retained object (or null), owned here by Retained until the check ends.
    let previous = unsafe { Retained::from_raw(LSCopyDefaultHandlerForURLScheme(&*scheme)) };
    if let Some(other) = previous {
        ensure!(
            other == bundle,
            "Another application already handles Rill links"
        );
    } else {
        // SAFETY: both strings remain live throughout the synchronous call.
        let status = unsafe { LSSetDefaultHandlerForURLScheme(&*scheme, &*bundle) };
        ensure!(
            status == 0,
            "macOS could not register Rill links ({status})"
        );
    }
    Ok(())
}

fn consent_file() -> Result<PathBuf> {
    Ok(crate::app_dir()?.join("url-handler"))
}

fn opted_in(path: &Path) -> bool {
    read(path).is_ok_and(|entry| entry.as_deref() == Some(CONSENT))
}

fn configure(path: &Path, enable: bool, register: impl FnOnce() -> Result<()>) -> Result<()> {
    let before = read(path)?;
    ensure!(
        before.as_deref().is_none_or(|value| value == CONSENT),
        "Rill's link preference has been modified"
    );
    if enable {
        register()?;
    }
    apply(&[Change {
        path: path.to_owned(),
        before,
        after: enable.then(|| CONSENT.to_vec()),
    }])
}

pub fn enabled() -> bool {
    consent_file().is_ok_and(|path| opted_in(&path))
}

pub fn set_enabled(enable: bool) -> Result<()> {
    configure(&consent_file()?, enable, register)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_require_explicit_consent_and_successful_registration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("url-handler");
        assert!(!opted_in(&file));
        assert!(configure(&file, true, || anyhow::bail!("conflict")).is_err());
        assert!(!opted_in(&file));
        configure(&file, true, || Ok(()))?;
        assert!(opted_in(&file));
        configure(&file, false, || {
            panic!("disable should not change defaults")
        })?;
        assert!(!file.exists());
        std::fs::write(&file, b"other")?;
        assert!(!opted_in(&file));
        assert!(configure(&file, true, || panic!("unexpected registration")).is_err());
        assert_eq!(std::fs::read(file)?, b"other");
        Ok(())
    }
}
