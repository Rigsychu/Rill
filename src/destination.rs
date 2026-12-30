//! Read-only checks for download folders. Directory creation belongs to the transfer.

use std::fs;
use std::io::ErrorKind;
#[cfg(windows)]
use std::path::{Component, Prefix};
use std::path::{Path, PathBuf, is_separator};

use anyhow::{Context, Result, bail, ensure};

/// Accept an existing local folder or a new folder below one.
pub fn validate(path: &Path) -> Result<()> {
    existing_directory(path).map(|_| ())
}

/// Bytes available to the current user, including when the folder is still missing.
/// An invalid destination or a failed space query returns None, distinct from zero.
pub fn free_space(path: &Path) -> Option<u64> {
    fs2::available_space(existing_directory(path).ok()?).ok()
}

/// Prefer the OS setting, which may point to a relocated Downloads folder.
pub fn default_folder() -> PathBuf {
    dirs::download_dir()
        .into_iter()
        .chain(dirs::home_dir().map(|home| home.join("Downloads")))
        .find(|dir| validate(dir).is_ok())
        .unwrap_or_else(|| std::env::temp_dir().join("Downloads"))
}

fn existing_directory(path: &Path) -> Result<PathBuf> {
    check_syntax(path)?;
    #[cfg(windows)]
    check_local_drive(path)?;

    // Strip a trailing separator before testing for a file. Walk up only for
    // missing entries; an inaccessible folder or broken link is a real error.
    for candidate in path.components().as_path().ancestors() {
        let meta = match fs::symlink_metadata(candidate) {
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            result => result.with_context(|| format!("Cannot inspect {}", candidate.display()))?,
        };
        let meta = if meta.is_symlink() {
            fs::metadata(candidate)
                .with_context(|| format!("Cannot follow folder link {}", candidate.display()))?
        } else {
            meta
        };
        ensure!(meta.is_dir(), "{} is not a folder", candidate.display());

        // Query the target volume even if a link crosses drives. On Windows
        // canonicalization adds a verbatim prefix and can reveal a UNC target.
        let resolved = fs::canonicalize(candidate)
            .with_context(|| format!("Cannot resolve {}", candidate.display()))?;
        #[cfg(windows)]
        check_local_drive(&resolved)?;
        return Ok(resolved);
    }
    bail!("The download drive is unavailable")
}

#[cfg(windows)]
fn check_local_drive(path: &Path) -> Result<()> {
    // A mapped network drive has the same lexical prefix as a local disk.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        bail!("Choose a folder on a local drive");
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        bail!("Choose a folder on a local drive");
    };
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: root is a live, NUL-terminated UTF-16 drive root for this call.
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        2 | 3 | 5 | 6 => Ok(()), // Removable, fixed, optical or RAM disk.
        4 => bail!("Choose a local download folder instead of a network drive"),
        _ => bail!("The download drive is unavailable"),
    }
}

pub(crate) fn check_syntax(path: &Path) -> Result<()> {
    ensure!(!path.as_os_str().is_empty(), "Choose a download folder");
    ensure!(path.is_absolute(), "Enter an absolute download folder path");

    // Inspect the original spelling before Path::components normalizes away
    // interior '.' and repeated separators. Keep the original Path for all I/O.
    let text = path
        .to_str()
        .context("Choose a folder with a valid Unicode path")?;
    #[cfg(windows)]
    let tail = {
        ensure!(
            matches!(path.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_))),
            "Choose a local drive path, such as C:\\Downloads"
        );
        &text[3..] // Absolute disk prefix and one separator.
    };
    #[cfg(unix)]
    let tail = &text[1..]; // Leading slash.

    for name in tail.split_terminator(is_separator) {
        ensure!(
            !matches!(name, "." | ".."),
            "Enter the full folder path without . or .. components"
        );
        ensure!(
            !name.is_empty() && !name.contains(char::is_control),
            "Avoid empty folder names and control characters"
        );
        #[cfg(windows)]
        {
            ensure!(
                name.trim() == name && !name.ends_with('.'),
                "Avoid leading or trailing spaces and trailing dots"
            );
            ensure!(
                !name.contains(['<', '>', ':', '"', '\\', '|', '?', '*']),
                "The download folder contains an invalid character"
            );
            ensure!(!reserved(name), "{name} is a reserved device name");
            ensure!(
                name.encode_utf16().count() <= 255,
                "A folder name is too long"
            );
        }
        #[cfg(unix)]
        ensure!(name.len() <= 255, "A folder name exceeds 255 UTF-8 bytes");
    }
    Ok(())
}

#[cfg(windows)]
fn reserved(name: &str) -> bool {
    // Device names still apply before an extension, even with padding.
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn prefers_the_configured_download_folder_if_usable() {
        let folder = default_folder();
        assert!(folder.is_absolute());
        if let Some(configured) = dirs::download_dir().filter(|dir| validate(dir).is_ok()) {
            assert_eq!(folder, configured);
        } else if let Some(home) = dirs::home_dir() {
            let fallback = home.join("Downloads");
            if validate(&fallback).is_ok() {
                assert_eq!(folder, fallback);
            }
        }
    }

    #[test]
    fn missing_folders_use_the_closest_directory_without_creating_anything() {
        let base = tempdir().unwrap();
        let folder = base.path().join("new folder").join("資料");
        validate(base.path()).unwrap();
        validate(&folder).unwrap();
        assert_eq!(
            existing_directory(&folder).unwrap(),
            base.path().canonicalize().unwrap()
        );
        assert!(free_space(&folder).is_some());
        assert!(!base.path().join("new folder").exists());
    }

    #[test]
    fn file_cannot_be_a_folder_or_its_ancestor() {
        let base = tempdir().unwrap();
        let file = base.path().join("file");
        fs::write(&file, b"keep").unwrap();
        for path in [file.clone(), file.join(""), file.join("child")] {
            assert!(validate(&path).is_err(), "{path:?}");
            assert_eq!(free_space(&path), None);
        }
        assert_eq!(fs::read(file).unwrap(), b"keep");
    }

    #[test]
    fn rejects_relative_network_and_device_paths_before_io() {
        for input in [
            "",
            " ",
            ".",
            "..",
            "downloads",
            "C:",
            r"C:relative",
            r"\rooted",
            r"\\server\share",
            "//server/share",
            r"\\?\C:\downloads",
            r"\\?\UNC\host\share",
            r"\\.\PhysicalDrive0",
            r"\??\C:\downloads",
        ] {
            assert!(check_syntax(Path::new(input)).is_err(), "{input:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn rejects_ambiguous_and_reserved_components_at_any_depth() {
        let base = tempdir().unwrap();
        for name in [
            "a/../b",
            "a/./b",
            "a//b",
            "a/..",
            "a/.",
            "bad.",
            "bad ",
            " bad",
            "folder:stream",
            "folder::$DATA",
            "bad\u{0}",
            "bad\n",
            "a?",
            "a*",
            "a|b",
            "a<b",
            "a>b",
            "a\"b",
            "nul",
            "aUx.txt",
            "CON .txt",
            "prn.a.b",
            "ConIn$",
            "CONOUT$",
            "CLOCK$",
            "lpt1",
            "COM9.zip",
            "COM¹",
            "LPT².txt",
            "com³",
        ] {
            let path = base.path().join(name).join("next");
            assert!(check_syntax(&path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn allows_roots_trailing_separator_and_unreserved_names() {
        let base = tempdir().unwrap();
        check_syntax(base.path().ancestors().last().unwrap()).unwrap();
        for name in [
            ".cache",
            "foo..bar",
            "My Downloads/",
            "COM10",
            "auxiliary",
            "nulled",
        ] {
            validate(&base.path().join(name)).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn accepts_drive_roots_and_mixed_separators_but_no_hidden_traversal() {
        for path in [r"C:\", "d:/", r"C:\Users/me\Downloads"] {
            check_syntax(Path::new(path)).unwrap();
        }
        for path in [
            r"C:\..\out",
            r"C:\dir\.\nested",
            r"C:\dir\\nested",
            r"C:\dir\D:\out",
            r"C:\dir:name",
            r"C:\dir\foo::$DATA",
        ] {
            assert!(check_syntax(Path::new(path)).is_err(), "{path}");
        }
        let root = Path::new(r"C:\");
        check_syntax(&root.join("a".repeat(255))).unwrap();
        assert!(check_syntax(&root.join("🗂".repeat(128))).is_err());
        assert!(check_local_drive(Path::new(r"\\?\UNC\host\share")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unix_components_use_bytes_and_allow_native_punctuation() {
        let base = tempdir().unwrap();
        for name in [
            "a/../b",
            "a/./b",
            "a//b",
            "bad\u{0}",
            "bad\n",
            &"📦".repeat(64),
        ] {
            assert!(check_syntax(&base.path().join(name)).is_err(), "{name}");
        }
        for name in [
            "Screenshots: 2026",
            "Code | notes",
            "NUL",
            "notes.",
            &"雪".repeat(85),
        ] {
            check_syntax(&base.path().join(name)).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn follows_directory_links_but_rejects_broken_links() {
        use std::os::unix::fs::symlink;

        let base = tempdir().unwrap();
        let link = base.path().join("link");
        symlink(base.path(), &link).unwrap();
        validate(&link.join("child")).unwrap();
        let broken = base.path().join("broken");
        symlink(base.path().join("missing"), &broken).unwrap();
        assert!(validate(&broken.join("child")).is_err());
    }
}
