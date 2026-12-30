use super::{DownloadApp, MissingHandler};
use crate::unix_fs::{check_path, open_regular, pin_directory};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

fn checked(path: &Path, directory: bool) -> Result<(PathBuf, File)> {
    ensure!(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "An absolute local path is required"
    );
    let file = if directory {
        pin_directory(path)
    } else {
        open_regular(path)
    }
    .context("The downloaded item is unavailable or has been replaced")?;
    let resolved = path.canonicalize()?;
    check_path(&resolved, &file)?;
    Ok((resolved, file))
}

pub fn local_file(path: &Path) -> Result<PathBuf> {
    Ok(checked(path, false)?.0)
}

pub fn reveal(path: &Path) -> Result<()> {
    os::reveal(&local_file(path)?)
}

pub fn reveal_folder(path: &Path) -> Result<()> {
    os::reveal(&checked(path, true)?.0)
}

pub fn open_folder(path: &Path) -> Result<()> {
    let (folder, _) = checked(path, true)?;
    #[cfg(target_os = "macos")]
    if matches!(
        extension(&folder).as_str(),
        "app" | "bundle" | "workflow" | "plugin" | "pkg" | "mpkg" | "kext"
    ) {
        return os::reveal(&folder);
    }
    launch(folder.as_os_str()).context("Could not open the folder")
}

pub(super) fn browser(url: String) -> Result<()> {
    launch(OsStr::new(&url)).context("Could not open the default browser")
}

fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn launch(item: &OsStr) -> Result<()> {
    #[cfg(target_os = "macos")]
    let status = command("/usr/bin/open").arg("--").arg(item).status();
    #[cfg(target_os = "linux")]
    let status = command("xdg-open").arg(item).status();
    if !status.context(MissingHandler)?.success() {
        return Err(MissingHandler.into());
    }
    Ok(())
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .trim()
        .to_ascii_lowercase()
}

fn executable(header: &[u8]) -> bool {
    let magic = header.get(..4);
    header.starts_with(b"#!")
        || header.starts_with(b"MZ")
        || header
            .split(|&b| b == b'\n')
            .any(|line| line.trim_ascii() == b"[Desktop Entry]")
        || matches!(
            magic,
            Some(
                b"\x7fELF"
                    | b"\xfe\xed\xfa\xce"
                    | b"\xfe\xed\xfa\xcf"
                    | b"\xce\xfa\xed\xfe"
                    | b"\xcf\xfa\xed\xfe"
                    | b"\xca\xfe\xba\xbe"
                    | b"\xbe\xba\xfe\xca"
                    | b"\xca\xfe\xba\xbf"
                    | b"\xbf\xba\xfe\xca"
            )
        )
}

// Opening from Rill is for documents. A user can always reveal a downloaded
// program in their file manager and decide how to handle it there.
fn document(path: &Path) -> Result<PathBuf> {
    let (path, file) = checked(path, false)?;
    let mut header = Vec::new();
    (&file).take(4096).read_to_end(&mut header)?;
    ensure!(
        file.metadata()?.permissions().mode() & 0o111 == 0
            && !executable(&header)
            && !matches!(
                extension(&path).as_str(),
                "app"
                    | "appimage"
                    | "desktop"
                    | "command"
                    | "workflow"
                    | "action"
                    | "scpt"
                    | "applescript"
                    | "sh"
                    | "bash"
                    | "zsh"
                    | "csh"
                    | "fish"
                    | "run"
                    | "exe"
                    | "msi"
                    | "bat"
                    | "com"
                    | "cmd"
                    | "lnk"
                    | "ps1"
                    | "py"
                    | "pl"
                    | "rb"
                    | "jar"
                    | "jnlp"
                    | "pkg"
                    | "mpkg"
                    | "webloc"
                    | "url"
                    | "inetloc"
            ),
        "Use Show in folder to inspect a downloaded program or shortcut"
    );
    check_path(&path, &file)?;
    Ok(path)
}

pub async fn open_app(path: PathBuf) -> Result<DownloadApp> {
    tokio::task::spawn_blocking(move || document(&path)).await??;
    Ok(DownloadApp::Default)
}

pub async fn open_file(path: PathBuf, _: isize, app: DownloadApp) -> Result<()> {
    ensure!(
        app != DownloadApp::MpcHc,
        "Choose a local app for this file"
    );
    let file = tokio::task::spawn_blocking(move || document(&path)).await??;
    if app == DownloadApp::Choose {
        return os::choose(file).await;
    }
    worker(move || launch(document(&file)?.as_os_str())).await
}

// A picker or a desktop opener can wait for the external app to close.
// Never hold the main event loop or the runtime's shutdown open for it.
async fn worker(task: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("rill-open".into())
        .spawn(move || {
            let _ = tx.send(task());
        })?;
    rx.await
        .context("The desktop opener stopped unexpectedly")?
}

/// Never carry execute or set-ID permissions into a published download.
/// Linux has no portable equivalent of the macOS quarantine attribute.
pub fn mark_download(path: &Path) -> Result<()> {
    let (path, file) = checked(path, false)?;
    let mode = file.metadata()?.permissions().mode();
    if mode & 0o7111 != 0 {
        file.set_permissions(fs::Permissions::from_mode(mode & 0o666))
            .context("Could not remove executable permissions from the download")?;
    }
    #[cfg(target_os = "macos")]
    os::quarantine(&path)?;
    check_path(&path, &file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn permits_documents_and_never_dispatches_programs_or_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a 'literal' - file & text.pdf");
        fs::write(&path, b"%PDF document")?;
        assert_eq!(document(&path)?, path.canonicalize()?);
        for (name, prefix) in [
            ("launch.desktop", b"app".as_slice()),
            ("launch.COMMAND", b"script"),
            ("renamed.txt", b"#!/bin/sh"),
            ("launcher.txt", b"# app\n[Desktop Entry]\n"),
            ("program", b"\x7fELF"),
            ("renamed.jpg", b"\xcf\xfa\xed\xfe"),
        ] {
            let file = dir.path().join(name);
            fs::write(&file, prefix)?;
            assert!(document(&file).is_err());
            assert!(local_file(&file).is_ok());
        }
        let link = dir.path().join("shortcut");
        symlink(&path, &link)?;
        assert!(document(&link).is_err());
        assert!(local_file(dir.path()).is_err());
        assert!(local_file(Path::new("relative")).is_err());
        assert!(local_file(&dir.path().join("anything/../program")).is_err());
        Ok(())
    }

    #[test]
    fn marking_does_not_change_content_and_removes_execute_bits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("document.part");
        fs::write(&file, b"unchanged")?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        assert!(document(&file).is_err());
        mark_download(&file)?;
        mark_download(&file)?;
        #[cfg(target_os = "macos")]
        {
            let mark = Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&file)
                .output()?;
            assert!(mark.status.success() && !mark.stdout.is_empty());
        }
        assert_eq!(fs::read(&file)?, b"unchanged");
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o644);
        assert!(document(&file).is_ok());
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
