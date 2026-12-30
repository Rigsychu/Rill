//! Explicit, per-user registration and parsing of Rill download links.

use anyhow::{Context, Result, ensure};
use percent_encoding::percent_decode_str;

/// macOS dispatches declared URL schemes to app bundles even before the
/// user opts in. Enforce that choice on both CLI and OpenURLs events.
pub fn parse_registered(input: &str) -> Result<String> {
    #[cfg(target_os = "macos")]
    ensure!(enabled(), "Enable Rill links in Settings first");
    parse(input)
}

/// Accept one encoded component. Splitting a parsed URL into query pairs would
/// silently discard empty fields and accept malformed UTF-8 or repaired paths.
pub fn parse(input: &str) -> Result<String> {
    let encoded = input
        .strip_prefix("rill://add?url=")
        .context("Expected rill://add?url=<encoded HTTP or HTTPS URL>")?;
    // Each byte of the 16 KiB maximum accepted by links::normalize can
    // occupy three bytes in the outer link.
    ensure!(
        !encoded.is_empty() && encoded.len() <= 3 * 16 * 1024,
        "Missing or oversized Rill download URL"
    );
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => ensure!(
                bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                    && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()),
                "Invalid percent escape in Rill link"
            ),
            // Both encodeURIComponent and form-encoded query strings are common.
            b if b.is_ascii_alphanumeric() || b"-_.!~*'()+".contains(&b) => {}
            _ => anyhow::bail!("Expected exactly one encoded url field in the Rill link"),
        }
    }
    let encoded = encoded.replace('+', " ");
    let decoded = percent_decode_str(&encoded)
        .decode_utf8()
        .context("Invalid UTF-8 in Rill link")?;
    let url: &str = &decoded;
    ensure!(
        url.trim() == url && !url.chars().any(char::is_control),
        "Unexpected whitespace or control character in Rill link"
    );
    crate::links::normalize(url)
}

#[cfg(any(windows, test))]
mod handler {
    use super::*;
    use std::path::Path;

    pub(super) const DESCRIPTION: &str = "URL:Rill Download Manager";
    pub(super) const OWNER_PREFIX: &str = "Rill.DownloadManager.v1|";

    pub(super) fn command(exe: &str) -> Result<String> {
        ensure!(
            Path::new(exe).is_absolute()
                && !exe.ends_with(['/', '\\'])
                && !exe.contains('"')
                && !exe.chars().any(char::is_control),
            "Expected an absolute Rill executable path safe to quote"
        );
        Ok(format!(r#""{exe}" --link "%1""#))
    }

    // Bind the marker to the command we wrote. A marker left behind when
    // another app takes over is insufficient, even if it also uses --link.
    pub(super) fn owned_exe<'a>(
        description: &str,
        protocol: &str,
        marker: &'a str,
        actual_command: &str,
    ) -> Result<&'a str> {
        let exe = marker
            .strip_prefix(OWNER_PREFIX)
            .context("The rill protocol is registered to another application")?;
        ensure!(
            description == DESCRIPTION && protocol.is_empty() && actual_command == command(exe)?,
            "The rill protocol registration has been modified"
        );
        Ok(exe)
    }
}

#[cfg(windows)]
pub use registry::{enabled, set_enabled};

#[cfg(windows)]
mod registry {
    use super::handler::{DESCRIPTION, OWNER_PREFIX, command, owned_exe};
    use super::*;
    use std::io::ErrorKind;
    use winreg::{
        HKCR, HKCU, RegKey,
        enums::{KEY_READ, KEY_SET_VALUE, REG_CREATED_NEW_KEY, REG_OPTION_OPEN_LINK},
        types::{FromRegValue, ToRegValue},
    };

    const KEY: &str = r"Software\Classes\rill";
    const OWNER: &str = "Rill.Owner";
    const PROTOCOL: &str = "URL Protocol";
    const CONFLICT: &str =
        "The existing rill protocol registration could not be verified as Rill's. No changes made";

    fn executable() -> Result<String> {
        std::env::current_exe()
            .context("Cannot locate the Rill executable")?
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Rill's executable path is not valid Unicode"))
    }

    // An access error must never be interpreted as a vacant registration.
    fn open(parent: &RegKey, name: &str, access: u32) -> Result<Option<RegKey>> {
        match parent.open_subkey_with_options_flags(name, REG_OPTION_OPEN_LINK, access) {
            Ok(key) => Ok(Some(key)),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err).context("Cannot open the rill protocol registry key"),
        }
    }

    fn string(key: &RegKey, name: &str) -> Result<String> {
        let raw = key.get_raw_value(name)?;
        let text = String::from_reg_value(&raw)?;
        // Require an exact REG_SZ, including its terminator. String conversions
        // alone also accept expandable strings and repair malformed UTF-16.
        ensure!(raw == text.to_reg_value(), "Unexpected registry value");
        Ok(text)
    }

    fn check_shape(key: &RegKey, values: u32, children: u32) -> Result<()> {
        let info = key.query_info()?;
        ensure!(
            info.values == values && info.sub_keys == children,
            "Unexpected keys or values in the rill registration"
        );
        Ok(())
    }

    fn inspect(root: &RegKey, access: u32) -> Result<(String, RegKey)> {
        check_shape(root, 3, 1)?;
        let marker = string(root, OWNER)?;
        let shell = open(root, "shell", KEY_READ)?.context("Missing shell key")?;
        check_shape(&shell, 0, 1)?;
        let verb = open(&shell, "open", KEY_READ)?.context("Missing open key")?;
        check_shape(&verb, 0, 1)?;
        let target = open(&verb, "command", access)?.context("Missing command key")?;
        check_shape(&target, 1, 0)?;
        let exe = owned_exe(
            &string(root, "")?,
            &string(root, PROTOCOL)?,
            &marker,
            &string(&target, "")?,
        )?;
        Ok((exe.to_owned(), target))
    }

    /// Read only. A moved installation must be explicitly enabled again.
    pub fn enabled() -> bool {
        let Ok(Some(root)) = open(HKCU, KEY, KEY_READ) else {
            return false;
        };
        let Ok((old, _)) = inspect(&root, KEY_READ) else {
            return false;
        };
        executable().is_ok_and(|current| old == current)
    }

    fn new_key(parent: &RegKey, name: &str) -> Result<RegKey> {
        let (key, disposition) = parent
            .create_subkey(name)
            .with_context(|| format!("Cannot create Rill registry key {name}"))?;
        ensure!(
            disposition == REG_CREATED_NEW_KEY,
            "The rill registration changed while being created. Refusing to overwrite it"
        );
        Ok(key)
    }

    fn create(exe: &str) -> Result<()> {
        let activation = command(exe)?;
        // Do not shadow an existing machine-wide registration either.
        ensure!(
            open(HKCR, "rill", KEY_READ)?.is_none(),
            "Another application already registered the rill protocol"
        );
        let root = new_key(HKCU, KEY)?;
        root.set_value(OWNER, &format!("{OWNER_PREFIX}{exe}"))
            .context("Cannot record Rill's location")?;
        root.set_value("", &DESCRIPTION)
            .context("Cannot name the rill protocol")?;
        let shell = new_key(&root, "shell")?;
        let verb = new_key(&shell, "open")?;
        let target = new_key(&verb, "command")?;
        target
            .set_value("", &activation)
            .context("Cannot write Rill's open command")?;
        // Publish the protocol only after the command is in place.
        root.set_value(PROTOCOL, &"")
            .context("Cannot publish the rill protocol")?;
        Ok(())
    }

    /// Called only in response to an explicit change in the user's settings.
    pub fn set_enabled(enable: bool) -> Result<()> {
        let access = if enable {
            KEY_READ | KEY_SET_VALUE
        } else {
            KEY_READ
        };
        let Some(root) = open(HKCU, KEY, access)? else {
            if enable {
                create(&executable()?)?;
            }
            return Ok(());
        };
        let (old, target) = inspect(&root, access).context(CONFLICT)?;
        if !enable {
            // Never recursively delete a tree. Only remove the verified keys,
            // leaves first, so an unexpected new subkey stops removal.
            drop(target);
            for key in [r"shell\open\command", r"shell\open", "shell"] {
                root.delete_subkey(key)
                    .context("Cannot remove Rill's open command")?;
            }
            check_shape(&root, 3, 0)?;
            HKCU.delete_subkey(KEY)
                .context("Cannot unregister the rill protocol")?;
            return Ok(());
        }

        let exe = executable()?;
        if old != exe {
            let activation = command(&exe)?;
            root.set_value(OWNER, &format!("{OWNER_PREFIX}{exe}"))
                .context("Cannot update Rill's registered location")?;
            if let Err(err) = target.set_value("", &activation) {
                root.set_value(OWNER, &format!("{OWNER_PREFIX}{old}"))
                    .context("Cannot update the command or restore the previous Rill location")?;
                return Err(err).context("Cannot update Rill's open command");
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{enabled, set_enabled};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{enabled, set_enabled};

#[cfg(test)]
mod tests {
    use super::handler::{DESCRIPTION, OWNER_PREFIX, command, owned_exe};
    use super::parse;

    #[test]
    fn decodes_once_and_normalizes_without_rebuilding_signed_queries() {
        let input = concat!(
            "rill://add?url=HTTPS%3a%2f%2fExample.COM%3A443%2Fa%252Fb",
            "%3Fsig%3Da%252Bb%2Bc%26n%3D1%26n%3D2%23fragment"
        );
        assert_eq!(
            parse(input).unwrap(),
            "https://example.com/a%2Fb?sig=a%2Bb+c&n=1&n=2"
        );
        assert_eq!(
            parse("rill://add?url=http%3A%2F%2Flocalhost%3A8080%2Fa+b").unwrap(),
            "http://localhost:8080/a%20b"
        );
    }

    #[test]
    fn accepts_only_the_single_encoded_field_and_exact_route() {
        let url = "https%3A%2F%2Fexample.com";
        for prefix in [
            "https://add?url=",
            "rill:add?url=",
            "rill://other?url=",
            "rill://user@add?url=",
            "rill://@add?url=",
            "rill://add:80?url=",
            "rill://add/?url=",
            "rill://add/..?url=",
            "rill://add?&url=",
            "rill://add?other=",
            "rill://add?%75rl=",
            " rill://add?url=",
        ] {
            assert!(parse(&format!("{prefix}{url}")).is_err(), "{prefix}");
        }
        for suffix in [
            "&", "&url=x", "&extra=1", "#", "#frag", "?", " ", "\n", "%", "%a", "%xz", "%FF",
        ] {
            assert!(
                parse(&format!("rill://add?url={url}{suffix}")).is_err(),
                "{suffix:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_targets_and_credentials_without_echoing_them() {
        for value in [
            "",
            "https://example.com",
            "file%3A%2F%2F%2Ftemp",
            "ftp%3A%2F%2Fexample.com",
            "https%253A%252F%252Fexample.com",
            "http%3A%2F%2F%40example.com",
            "https%3A%2F%2Fname%3Asecret%40example.com",
            "http%3A%2F%2Fexample.com%0D%0A",
            "%00https%3A%2F%2Fexample.com",
        ] {
            let error = parse(&format!("rill://add?url={value}")).unwrap_err();
            assert!(!format!("{error:#}").contains("secret"));
        }
    }

    #[test]
    fn quotes_both_arguments_and_rejects_ambiguous_executables() {
        let exe = if cfg!(windows) {
            r"C:\My Apps\Rill.exe"
        } else {
            "/My Apps/Rill.exe"
        };
        assert_eq!(command(exe).unwrap(), format!("\"{exe}\" --link \"%1\""));
        for bad in [
            "Rill.exe",
            "",
            &format!("{exe}\" --other"),
            &format!("{exe}\0"),
        ] {
            assert!(command(bad).is_err());
        }
    }

    #[test]
    fn old_location_is_owned_only_when_the_entire_registration_agrees() {
        let old = if cfg!(windows) {
            r"C:\Old\Rill.exe"
        } else {
            "/old/Rill.exe"
        };
        let marker = format!("{OWNER_PREFIX}{old}");
        let activation = command(old).unwrap();
        let other = command(&old.replace("Rill", "Other")).unwrap();
        assert_eq!(
            owned_exe(DESCRIPTION, "", &marker, &activation).unwrap(),
            old
        );
        assert!(owned_exe(DESCRIPTION, "", "", &activation).is_err());
        assert!(owned_exe(DESCRIPTION, "", &marker, &other).is_err());
        assert!(owned_exe("URL:Other", "", &marker, &activation).is_err());
        assert!(owned_exe(DESCRIPTION, "changed", &marker, &activation).is_err());
        assert!(owned_exe(DESCRIPTION, "", &marker, &format!("{activation} extra")).is_err());
    }
}
