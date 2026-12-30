//! Opt-in native messaging for the current user.

pub const HOST: &str = "com.rill.downloads";
pub const EXTENSION_ID: &str = include_str!("../assets/extension-id.txt");
/// Empty until the publisher pairs the public key from the Web Store draft.
/// Neither browser messages nor local settings can extend this list at runtime.
pub const STORE_ID: &str = include_str!("../assets/store-extension-id.txt").trim_ascii();

fn approved_ids(store: &str) -> impl Iterator<Item = &str> {
    std::iter::once(EXTENSION_ID).chain(
        (store.len() == 32
            && store.bytes().all(|b| (b'a'..=b'p').contains(&b))
            && store != EXTENSION_ID)
            .then_some(store),
    )
}

/// Only the ID paired at build time can be a Store destination.
pub fn store_page() -> Option<String> {
    approved_ids(STORE_ID)
        .nth(1)
        .map(|id| format!("https://chromewebstore.google.com/detail/{id}"))
}

/// The Store edition has no YouTube provider. Enforce that scope in the
/// native host and toolbar controls as well as in the packaged extension.
pub fn store_excluded(url: &str) -> bool {
    url::Url::parse(url).ok().is_some_and(|u| {
        u.host_str().is_some_and(|host| {
            let host = host.trim_end_matches('.');
            [
                "youtube.com",
                "youtube-nocookie.com",
                "youtu.be",
                "googlevideo.com",
                "ytimg.com",
                "youtubeeducation.com",
            ]
            .iter()
            .any(|domain| {
                host == *domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
            })
        })
    })
}

pub fn check_origin(origin: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        approved_ids(STORE_ID).any(|id| crate::wire::check_origin(origin, id).is_ok()),
        "Unexpected native messaging origin"
    );
    Ok(())
}

mod host {
    use super::{EXTENSION_ID, HOST, STORE_ID, approved_ids};
    use anyhow::{Context, Result, ensure};
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};

    const BRIDGE: &str = if cfg!(windows) {
        "rill-bridge.exe"
    } else {
        "rill-bridge"
    };

    #[cfg(windows)]
    pub(super) fn keys() -> [String; 3] {
        [r"Google\Chrome", r"Microsoft\Edge", "Chromium"]
            .map(|browser| format!(r"Software\{browser}\NativeMessagingHosts\{HOST}"))
    }

    #[cfg(windows)]
    pub(super) fn manifest_path(local: &Path) -> PathBuf {
        local
            .join("Rill")
            .join("native")
            .join(format!("{HOST}.json"))
    }

    pub(super) fn bridge_path(exe: &Path) -> PathBuf {
        exe.with_file_name(BRIDGE)
    }

    pub(super) fn manifest(bridge: &Path) -> Result<Value> {
        let path = bridge
            .to_str()
            .context("Rill's bridge path is not valid Unicode")?;
        ensure!(
            bridge.is_absolute()
                && bridge.ends_with(BRIDGE)
                && path.ends_with(BRIDGE)
                && !path.contains('\0'),
            "Expected an absolute path to {BRIDGE}"
        );
        ensure!(
            EXTENSION_ID.len() == 32 && EXTENSION_ID.bytes().all(|b| (b'a'..=b'p').contains(&b)),
            "Invalid Rill extension ID"
        );
        let origins: Vec<_> = approved_ids(STORE_ID)
            .map(|id| format!("chrome-extension://{id}/"))
            .collect();
        Ok(json!({
            "name": HOST,
            "description": "Rill download manager",
            "path": path,
            "type": "stdio",
            "allowed_origins": origins,
        }))
    }

    // The previous bridge may no longer exist after moving the installation.
    // Accept the exact bundled-only manifest when upgrading to a store build.
    pub(super) fn owned(value: &Value) -> bool {
        value["path"].as_str().is_some_and(|old| {
            manifest(Path::new(old)).is_ok_and(|mut expected| {
                if expected == *value {
                    return true;
                }
                expected["allowed_origins"] =
                    json!([format!("chrome-extension://{EXTENSION_ID}/")]);
                expected == *value
            })
        })
    }
}

#[cfg(windows)]
pub use registry::{enabled, set_enabled};

#[cfg(windows)]
mod registry {
    use super::host::{bridge_path, keys, manifest, manifest_path, owned};
    use anyhow::{Context, Result, bail, ensure};
    use serde_json::Value;
    use std::fs;
    use std::io::{self, ErrorKind};
    use std::path::{Path, PathBuf};
    use tempfile::NamedTempFile;
    use winreg::{
        HKCU, RegKey,
        enums::{KEY_QUERY_VALUE, KEY_SET_VALUE, REG_CREATED_NEW_KEY, REG_OPTION_OPEN_LINK},
        types::ToRegValue,
    };

    fn location() -> Result<PathBuf> {
        let local = dirs::data_local_dir().context("Cannot locate the local app data folder")?;
        ensure!(local.is_absolute(), "Expected an absolute app data path");
        Ok(manifest_path(&local))
    }

    fn current() -> Result<Value> {
        let bridge = bridge_path(&std::env::current_exe()?);
        ensure!(bridge.is_file(), "Cannot find {}", bridge.display());
        manifest(&bridge)
    }

    fn existing(path: &Path) -> Result<Option<Value>> {
        let info = match fs::symlink_metadata(path) {
            Ok(info) => info,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            info.is_file(),
            "Expected a regular native messaging manifest"
        );
        let value = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            owned(&value),
            "The existing native messaging manifest is not Rill's"
        );
        Ok(Some(value))
    }

    fn open(name: &str, access: u32) -> io::Result<Option<RegKey>> {
        match HKCU.open_subkey_with_options_flags(name, REG_OPTION_OPEN_LINK, access) {
            Ok(key) => Ok(Some(key)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    // Compare the full REG_SZ, including its type and terminating NUL.
    fn points_to(key: &RegKey, path: &Path) -> io::Result<bool> {
        match key.get_raw_value("") {
            Ok(value) => Ok(value == path.as_os_str().to_reg_value()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    enum Entry {
        Missing,
        Ours,
        Other,
    }

    fn inspect(name: &str, path: &Path) -> io::Result<Entry> {
        Ok(match open(name, KEY_QUERY_VALUE)? {
            None => Entry::Missing,
            Some(key) if points_to(&key, path)? => Entry::Ours,
            Some(_) => Entry::Other,
        })
    }

    /// Read-only. Re-enabling after a move refreshes the shared manifest.
    pub fn enabled() -> bool {
        let Ok(path) = location() else { return false };
        let Ok(Some(saved)) = existing(&path) else {
            return false;
        };
        current().is_ok_and(|expected| saved == expected)
            && keys()
                .iter()
                .all(|name| matches!(inspect(name, &path), Ok(Entry::Ours)))
    }

    fn remove_if_empty(name: &str, key: &RegKey) -> io::Result<()> {
        let info = key.query_info()?;
        if info.values == 0 && info.sub_keys == 0 {
            HKCU.delete_subkey(name)?;
        }
        Ok(())
    }

    fn unregister(name: &str, path: &Path) -> io::Result<()> {
        // Do not request write access to an unrelated host. Recheck the
        // default on the writable handle in case the registration changed.
        if !matches!(inspect(name, path)?, Entry::Ours) {
            return Ok(());
        }
        if let Some(key) = open(name, KEY_QUERY_VALUE | KEY_SET_VALUE)?
            && points_to(&key, path)?
        {
            key.delete_value("")?;
            remove_if_empty(name, &key)?;
        }
        Ok(())
    }

    fn register(name: &str, path: &Path) -> Result<()> {
        let (key, disposition) =
            HKCU.create_subkey_with_flags(name, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        ensure!(
            disposition == REG_CREATED_NEW_KEY,
            "Registration changed during setup"
        );
        if let Err(e) = key.set_value("", &path.as_os_str()) {
            let _ = remove_if_empty(name, &key);
            return Err(e.into());
        }
        Ok(())
    }

    fn install(path: &Path, previous: Option<&Value>) -> Result<()> {
        let expected = current()?;
        let mut missing = Vec::new();
        for name in keys() {
            match inspect(&name, path)? {
                Entry::Ours => {}
                Entry::Other => bail!("Another host owns HKCU\\{name}"),
                Entry::Missing => missing.push(name),
            }
        }

        let mut pending = None;
        if previous != Some(&expected) {
            let dir = path.parent().context("Missing manifest directory")?;
            fs::create_dir_all(dir)?;
            let mut file = NamedTempFile::new_in(dir)?;
            serde_json::to_writer_pretty(&mut file, &expected)?;
            file.as_file().sync_all()?;
            pending = Some(file);
        }

        // Publish the manifest last. A failed setup may undo only new keys.
        let mut added = Vec::new();
        let result = (|| -> Result<()> {
            for name in missing {
                register(&name, path).with_context(|| format!("Cannot register HKCU\\{name}"))?;
                added.push(name);
            }
            if let Some(file) = pending {
                if previous.is_none() {
                    file.persist_noclobber(path)?;
                } else {
                    ensure!(
                        existing(path)?.as_ref() == previous,
                        "Rill manifest changed during setup"
                    );
                    file.persist(path)?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            for name in added {
                let _ = unregister(&name, path);
            }
        }
        result
    }

    /// Only called when the user explicitly changes browser integration.
    pub fn set_enabled(enabled: bool) -> Result<()> {
        let path = location()?;
        let previous =
            existing(&path).with_context(|| format!("Cannot verify {}", path.display()))?;
        if enabled {
            return install(&path, previous.as_ref())
                .context("Cannot enable Rill browser integration");
        }
        // Try every browser and revoke the shared manifest even if one
        // registry key is inaccessible. Report the first cleanup failure.
        let mut status = Ok(());
        for name in keys() {
            let removed =
                unregister(&name, &path).with_context(|| format!("Cannot unregister HKCU\\{name}"));
            status = status.and(removed);
        }
        if previous.is_some() && existing(&path)? == previous {
            let removed =
                fs::remove_file(&path).with_context(|| format!("Cannot remove {}", path.display()));
            status = status.and(removed);
        }
        status
    }
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) mod user_file;
#[cfg(unix)]
pub use unix::{enabled, set_enabled};

#[cfg(test)]
mod tests {
    use super::host::{bridge_path, manifest, owned};
    #[cfg(windows)]
    use super::host::{keys, manifest_path};
    use super::{EXTENSION_ID, HOST};
    use serde_json::json;
    use std::path::Path;

    fn root() -> &'static Path {
        Path::new(if cfg!(windows) {
            r"C:\Users\Zoë"
        } else {
            "/home/Zoë"
        })
    }

    #[cfg(windows)]
    #[test]
    fn targets_only_the_three_browser_host_keys() {
        assert_eq!(
            keys(),
            [
                r"Software\Google\Chrome\NativeMessagingHosts\com.rill.downloads",
                r"Software\Microsoft\Edge\NativeMessagingHosts\com.rill.downloads",
                r"Software\Chromium\NativeMessagingHosts\com.rill.downloads",
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn manifest_stays_in_local_data_when_the_bridge_moves() {
        let local = root().join("Local AppData");
        assert_eq!(
            manifest_path(&local),
            local.join("Rill/native/com.rill.downloads.json")
        );
        let old = bridge_path(&root().join("Old folder/Rill.exe"));
        let new = bridge_path(&root().join("New folder/Rill.exe"));
        assert_eq!(new, root().join("New folder/rill-bridge.exe"));
        let old = manifest(&old).unwrap();
        let new = manifest(&new).unwrap();
        assert!(owned(&old) && owned(&new));
        assert_ne!(old["path"], new["path"]);
    }

    #[test]
    fn stdio_manifest_allows_only_the_paired_extensions() {
        let bridge = bridge_path(&root().join("Rill apps/Rill"));
        let value = manifest(&bridge).unwrap();
        assert_eq!(value["name"], HOST);
        assert_eq!(value["type"], "stdio");
        assert_eq!(value["path"], bridge.to_str().unwrap());
        let mut bundled = value.clone();
        bundled["allowed_origins"] = json!([format!("chrome-extension://{EXTENSION_ID}/")]);
        assert!(owned(&bundled));
        let origins = value["allowed_origins"].as_array().unwrap();
        assert_eq!(
            origins.len(),
            if super::STORE_ID.is_empty() { 1 } else { 2 }
        );
        assert_eq!(origins[0], format!("chrome-extension://{EXTENSION_ID}/"));
        for origin in origins {
            super::check_origin(origin.as_str().unwrap()).unwrap();
        }
        assert!(super::check_origin("chrome-extension:///").is_err());
    }

    #[test]
    fn store_destination_is_fixed_and_only_the_paired_edition_excludes_video_domains() {
        if !super::STORE_ID.is_empty() {
            assert_eq!(
                super::store_page().unwrap(),
                format!(
                    "https://chromewebstore.google.com/detail/{}",
                    super::STORE_ID
                )
            );
        }
        for url in [
            "https://music.youtube.com/watch?v=test",
            "https://youtu.be/anything",
            "https://www.youtube-nocookie.com./embed/any",
            "https://v1.googlevideo.com/path",
            "https://YouTube.com:8443/",
            "https://i.ytimg.com/vi/any/1.jpg",
        ] {
            assert!(super::store_excluded(url));
        }
        for url in [
            "https://example.org/youtube.com",
            "https://notyoutube.com/",
            "https://x.com/sample/status/1",
            "https://youtu.be.example.org/",
        ] {
            assert!(!super::store_excluded(url));
        }
    }

    #[test]
    fn a_store_pairing_is_optional_and_cannot_admit_arbitrary_origins() {
        for id in ["", "*", "not-an-id", EXTENSION_ID, &"z".repeat(32)] {
            assert_eq!(super::approved_ids(id).collect::<Vec<_>>(), [EXTENSION_ID]);
        }
        let store = "b".repeat(32);
        assert_eq!(
            super::approved_ids(&store).collect::<Vec<_>>(),
            [EXTENSION_ID, store.as_str()]
        );
    }

    #[test]
    fn rejects_foreign_or_modified_manifests() {
        let valid = manifest(&bridge_path(&root().join("Rill/Rill"))).unwrap();
        for (field, replacement) in [
            ("name", json!("another.host")),
            ("path", json!("rill-bridge.exe")),
            ("path", json!(root().join("another.exe"))),
            ("type", json!("socket")),
            ("allowed_origins", json!(["*"])),
            ("other", json!(true)),
        ] {
            let mut changed = valid.clone();
            changed[field] = replacement;
            assert!(!owned(&changed), "{field}");
        }
        let mut expanded = valid;
        expanded["allowed_origins"]
            .as_array_mut()
            .unwrap()
            .push(json!("chrome-extension://other/"));
        assert!(!owned(&expanded));
    }
}
