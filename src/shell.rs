//! Windows desktop actions for existing, local downloads. The caller must get
//! confirmation before opening a file, since its default action can run code.

pub(crate) use platform::launch_rill;

#[derive(Debug)]
pub struct MissingHandler;

impl std::fmt::Display for MissingHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The selected Windows app is unavailable")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadApp {
    Default,
    MpcHc,
    Choose,
}

pub use platform::{
    local_file, mark_download, open_app, open_file, open_folder, open_source_page, open_store,
    reveal, reveal_folder,
};

#[cfg(windows)]
mod platform {
    use super::DownloadApp;
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use std::path::{Component, Path, PathBuf, Prefix};
    use std::ptr::{null, null_mut};
    use std::thread;

    use anyhow::{Context, Result, anyhow, bail, ensure};
    use windows_sys::Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            GetDriveTypeW, GetVolumeInformationByHandleW,
        },
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            SystemServices::{FILE_NAMED_STREAMS, SFGAO_FILESYSTEM},
            WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
        },
        UI::{
            Shell::{
                ASSOCF, ASSOCF_INIT_FIXED_PROGID, ASSOCF_VERIFY, ASSOCSTR, ASSOCSTR_APPID,
                ASSOCSTR_EXECUTABLE, AssocQueryStringW, Common::ITEMIDLIST, OAIF_EXEC, OPENASINFO,
                SEE_MASK_CLASSNAME, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC,
                SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, SHOpenWithDialog,
                SHParseDisplayName, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };

    enum Target {
        File,
        Folder,
    }

    enum Action {
        Reveal,
        Open,
        Download { owner: isize, app: DownloadApp },
        StartInTray,
    }

    /// The only parameterized Shell operation targets our sibling executable.
    /// Never accept a path or parameters from a browser or a downloaded file.
    pub(crate) fn launch_rill(background: bool) -> Result<()> {
        let exe = std::env::current_exe()?.with_file_name("Rill.exe");
        let action = if background {
            Action::StartInTray
        } else {
            Action::Open
        };
        dispatch(checked_path(&exe, Target::File)?, action)
    }

    pub fn reveal(path: &Path) -> Result<()> {
        dispatch(checked_path(path, Target::File)?, Action::Reveal)
    }

    pub fn reveal_folder(path: &Path) -> Result<()> {
        dispatch(checked_path(path, Target::Folder)?, Action::Reveal)
    }

    pub fn open_folder(path: &Path) -> Result<()> {
        dispatch(checked_path(path, Target::Folder)?, Action::Open)
    }

    pub fn local_file(path: &Path) -> Result<PathBuf> {
        let leaf = fs::symlink_metadata(local_path(path)?)
            .context("The downloaded file is missing or unavailable")?;
        ensure!(
            leaf.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "The downloaded file has been replaced by a link or placeholder"
        );
        checked_path(path, Target::File)
    }

    // A Windows app chooser or security prompt can stay open indefinitely.
    // Its STA must not hold up the event loop or the runtime's shutdown.
    async fn with_download<T: Send + 'static>(
        path: PathBuf,
        action: impl FnOnce(&Path) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        thread::Builder::new()
            .name("rill-open".into())
            .spawn(move || {
                let result = local_file(&path).and_then(|file| action(&file));
                let _ = tx.send(result);
            })
            .context("Cannot start the Windows Shell worker")?;
        rx.await
            .context("Windows Shell worker stopped unexpectedly")?
    }

    // This read-only lookup lets the confirmation name the player before
    // consent. The subsequent open validates the job, file and choice again.
    pub async fn open_app(path: PathBuf) -> Result<DownloadApp> {
        with_download(path, |file| Ok(preferred_app(file))).await
    }

    pub async fn open_file(path: PathBuf, owner: isize, app: DownloadApp) -> Result<()> {
        ensure!(owner != 0, "Missing owner window");
        with_download(path, move |file| {
            ensure!(
                app == DownloadApp::Choose || app == preferred_app(file),
                "The app for this file changed. Select Open file again."
            );
            shell_action(file, Action::Download { owner, app })
        })
        .await
    }

    const MPC_HC: &str = "MPC-HC.File";

    fn association(key: &str, flags: ASSOCF, field: ASSOCSTR) -> Option<String> {
        let key = wide(key);
        let verb = if field == ASSOCSTR_EXECUTABLE {
            windows_sys::core::w!("open")
        } else {
            null()
        };
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        // SAFETY: key and verb are NUL-terminated or null. length describes
        // the writable UTF-16 buffer. Ignore errors and incomplete results.
        let hr = unsafe {
            AssocQueryStringW(
                flags,
                field,
                key.as_ptr(),
                verb,
                buffer.as_mut_ptr(),
                &mut length,
            )
        };
        if hr != 0 {
            return None;
        }
        let value = buffer.get(..length as usize)?.strip_suffix(&[0])?;
        String::from_utf16(value).ok()
    }

    fn media_extension(file: &Path) -> Option<String> {
        let name = file.file_name()?.to_str()?;
        if !matches!(crate::names::category(name), "video" | "audio") {
            return None;
        }
        Some(format!(".{}", file.extension()?.to_str()?))
    }

    fn is_windows_player(app_id: &str) -> bool {
        app_id.eq_ignore_ascii_case("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic")
            || app_id.eq_ignore_ascii_case("Microsoft.ZuneVideo_8wekyb3d8bbwe!Microsoft.ZuneVideo")
    }

    fn is_mpc_hc(exe: &Path) -> bool {
        let Some(name) = exe.file_name().and_then(OsStr::to_str) else {
            return false;
        };
        (name.eq_ignore_ascii_case("mpc-hc.exe") || name.eq_ignore_ascii_case("mpc-hc64.exe"))
            && local_file(exe).is_ok()
    }

    // Some codec pack installations register MPC-HC for a media extension
    // while Windows still routes opens to a packaged player that can hang.
    // Resolve this conflict before dispatch. Never retry a pending launch.
    fn preferred_app(file: &Path) -> DownloadApp {
        let Some(ext) = media_extension(file) else {
            return DownloadApp::Default;
        };
        let registered = winreg::HKCR
            .open_subkey(&ext)
            .and_then(|key| key.get_value::<String, _>(""));
        if !registered.is_ok_and(|class| class.eq_ignore_ascii_case(MPC_HC))
            || !association(&ext, 0, ASSOCSTR_APPID)
                .as_deref()
                .is_some_and(is_windows_player)
        {
            return DownloadApp::Default;
        }
        // Verify the fixed class has a local MPC-HC open verb. Never launch
        // an executable path or command line obtained from the registry.
        let executable = association(
            MPC_HC,
            ASSOCF_INIT_FIXED_PROGID | ASSOCF_VERIFY,
            ASSOCSTR_EXECUTABLE,
        );
        if executable.is_some_and(|exe| is_mpc_hc(Path::new(&exe))) {
            return DownloadApp::MpcHc;
        }
        DownloadApp::Default
    }

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value.as_ref().encode_wide().chain([0]).collect()
    }

    // Rebuild a normal DOS path for Shell, including when canonicalize returned
    // a verbatim drive path. Never strip a prefix from a UNC or device path.
    fn local_path(path: &Path) -> Result<PathBuf> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            bail!("An absolute local drive path is required");
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            bail!("Network and device paths are not supported");
        };
        ensure!(
            drive.is_ascii_alphabetic() && parts.next() == Some(Component::RootDir),
            "An absolute local drive path is required"
        );
        let mut result = PathBuf::from(format!("{}:\\", char::from(drive)));
        let root = wide(&result);
        for part in parts {
            let Component::Normal(name) = part else {
                bail!("Unexpected relative path component");
            };
            let text = name.to_string_lossy();
            ensure!(
                !text.ends_with([' ', '.'])
                    && !text.contains([':', '"', '<', '>', '|', '?', '*', '/', '\\'])
                    && !text.chars().any(|c| c < ' ')
                    && !device_name(&text),
                "Invalid Windows path component"
            );
            result.push(name);
        }
        // SAFETY: root is an owned, NUL-terminated drive root, including its backslash.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        ensure!(
            matches!(
                kind,
                DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK | DRIVE_CDROM
            ),
            "The path must be on a local drive"
        );
        Ok(result)
    }

    fn device_name(name: &str) -> bool {
        let base = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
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

    fn checked_path(path: &Path, target: Target) -> Result<PathBuf> {
        // Reject mapped network drives before touching the path. Check again
        // after resolving junctions and symbolic links, then use that result.
        let path = local_path(path)?;
        let resolved = fs::canonicalize(path).context("Cannot locate the local item")?;
        let resolved = local_path(&resolved)?;
        let metadata = fs::metadata(&resolved).context("Cannot inspect the local item")?;
        match target {
            Target::File => ensure!(metadata.is_file(), "Expected a local file"),
            Target::Folder => ensure!(metadata.is_dir(), "Expected a local folder"),
        }
        Ok(resolved)
    }

    fn dispatch(path: PathBuf, action: Action) -> Result<()> {
        on_shell_thread(move || shell_action(&path, action))
    }

    /// The extension listing is a fixed application destination. Callers
    /// cannot pass an address, parameters or a shell verb.
    pub fn open_store() -> Result<()> {
        let url = crate::registration::store_page().context("This build has no Store pairing")?;
        browser(url.to_owned()).context("Could not open the Chrome Web Store")
    }

    /// Read the destination from a captured job. A renderer request can name
    /// only an existing job, never a shell destination.
    pub fn open_source_page(job: &crate::model::Job) -> Result<()> {
        let page = job
            .source_page
            .as_deref()
            .filter(|_| {
                job.capture.is_some()
                    && matches!(
                        job.status,
                        crate::model::Status::Paused | crate::model::Status::Failed
                    )
            })
            .and_then(|p| crate::links::source_page(p, &job.url))
            .context("No saved source page is available for this download")?;
        browser(page)
    }

    fn browser(url: String) -> Result<()> {
        on_shell_thread(move || {
            let url = wide(url);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                nShow: SW_SHOWNORMAL,
                lpVerb: windows_sys::core::w!("open"),
                lpFile: url.as_ptr(),
                ..Default::default()
            };
            // SAFETY: this checked, NUL-terminated URL and COM apartment remain
            // live through ShellExecuteExW. Windows handles default browser selection.
            if unsafe { ShellExecuteExW(&mut info) } == 0 {
                return Err(io::Error::last_os_error())
                    .context("Could not open the default browser");
            }
            Ok(())
        })
    }

    fn on_shell_thread(task: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
        // A fresh STA works even if the calling runtime uses multithreaded COM.
        thread::Builder::new()
            .name("rill-shell".into())
            .spawn(move || {
                let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
                // SAFETY: the reserved argument is null. Both S_OK and S_FALSE need cleanup.
                let hr = unsafe { CoInitializeEx(null(), flags) };
                ensure!(hr >= 0, "Cannot initialize Windows Shell (0x{hr:08X})");
                let _apartment = Apartment;
                task()
            })
            .context("Cannot start the Windows Shell worker")?
            .join()
            .map_err(|_| anyhow!("Windows Shell worker stopped unexpectedly"))?
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: constructed only after successful initialization on this thread.
            unsafe { CoUninitialize() };
        }
    }

    struct Item(*mut ITEMIDLIST);
    impl Drop for Item {
        fn drop(&mut self) {
            // SAFETY: this is the unique PIDL returned by SHParseDisplayName.
            unsafe { CoTaskMemFree(self.0.cast()) };
        }
    }

    fn shell_action(path: &Path, action: Action) -> Result<()> {
        let name = wide(path);
        let mut pidl = null_mut();
        let mut attributes = 0;
        // SAFETY: name has a single trailing NUL and both out pointers are valid.
        let hr = unsafe {
            SHParseDisplayName(
                name.as_ptr(),
                null_mut(),
                &mut pidl,
                SFGAO_FILESYSTEM,
                &mut attributes,
            )
        };
        ensure!(
            hr >= 0 && !pidl.is_null(),
            "Cannot identify the Shell item (0x{hr:08X})"
        );
        let item = Item(pidl);
        ensure!(
            attributes & SFGAO_FILESYSTEM != 0,
            "Windows Shell did not resolve a filesystem item"
        );
        match action {
            Action::Reveal => {
                // SAFETY: a zero count selects the single absolute PIDL in its parent.
                let hr = unsafe { SHOpenFolderAndSelectItems(item.0, 0, null(), 0) };
                ensure!(hr >= 0, "Cannot select the file in Explorer (0x{hr:08X})");
            }
            Action::Download {
                owner,
                app: DownloadApp::Choose,
            } => {
                let info = OPENASINFO {
                    pcszFile: name.as_ptr(),
                    oaifInFlags: OAIF_EXEC,
                    ..Default::default()
                };
                // SAFETY: the desktop owns the window and the UTF-16 path
                // stays alive until the modal Windows chooser returns.
                let hr = unsafe { SHOpenWithDialog(owner as _, &info) };
                if hr < 0 && hr as u32 != 0x800704c7 {
                    bail!("Windows could not show the app chooser (0x{hr:08X})");
                }
            }
            Action::Open | Action::StartInTray | Action::Download { .. } => {
                let (owner, flags) = match action {
                    // Report ordinary errors in Rill. Windows still shows its
                    // security prompts, with Rill as their owner.
                    Action::Download { owner, .. } => (owner as _, SEE_MASK_FLAG_NO_UI),
                    _ => (null_mut(), 0),
                };
                let mut info = SHELLEXECUTEINFOW {
                    cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                    hwnd: owner,
                    fMask: SEE_MASK_NOASYNC | flags,
                    nShow: SW_SHOWNORMAL,
                    ..Default::default()
                };
                let class;
                if matches!(
                    action,
                    Action::Download {
                        app: DownloadApp::MpcHc,
                        ..
                    }
                ) {
                    class = wide(MPC_HC);
                    info.fMask |= SEE_MASK_CLASSNAME;
                    info.lpClass = class.as_ptr();
                    info.lpVerb = windows_sys::core::w!("open");
                    info.lpFile = name.as_ptr();
                } else {
                    info.fMask |= SEE_MASK_IDLIST;
                    info.lpIDList = item.0.cast();
                    if matches!(action, Action::StartInTray) {
                        info.lpParameters = windows_sys::core::w!("--background");
                    }
                }
                // SAFETY: the item, strings and COM apartment live through this synchronous call.
                if unsafe { ShellExecuteExW(&mut info) } == 0 {
                    let error = io::Error::last_os_error();
                    if matches!(action, Action::Download { .. }) {
                        match error.raw_os_error().map(|code| code as u32) {
                            Some(1223) => return Ok(()), // ERROR_CANCELLED
                            // Missing association, module, RPC endpoint or COM class.
                            // A stale packaged player can also return an HRESULT.
                            Some(
                                1155 | 1157 | 1753 | 0x800106d9 | 0x800706d9 | 0x80040154
                                | 0x80040111,
                            ) => {
                                return Err(error).context(super::MissingHandler);
                            }
                            Some(2 | 3) if path.is_file() => {
                                return Err(error).context(super::MissingHandler);
                            }
                            _ => {}
                        }
                    }
                    return Err(error).context("Windows could not open the item");
                }
            }
        }
        Ok(())
    }

    fn supports_streams(file: &File) -> Result<bool> {
        let mut flags = 0;
        // SAFETY: file owns the handle. The only requested output is flags.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error())
                .context("Cannot check alternate data stream support");
        }
        Ok(flags & FILE_NAMED_STREAMS != 0)
    }

    /// Write only the Internet zone. A failed mark is a warning for the caller
    /// to surface separately from a successful transfer, e.g. on FAT/exFAT.
    pub fn mark_download(path: &Path) -> Result<()> {
        let path = checked_path(path, Target::File)?;
        // Keep the base file open without delete sharing while writing its ADS.
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .context("Cannot open the download for Internet zone marking")?;
        ensure!(
            supports_streams(&file)?,
            "Cannot mark this download. The filesystem does not support alternate data streams (Zone.Identifier)"
        );
        let mut stream = path.into_os_string();
        stream.push(":Zone.Identifier");
        fs::write(stream, b"[ZoneTransfer]\r\nZoneId=3\r\n")
            .context("Cannot write the Zone.Identifier alternate data stream")
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tempfile::tempdir;

        #[test]
        fn only_media_extensions_and_exact_packaged_player_ids_qualify() {
            for ext in ["mp4", "WEBM", "mkv", "MP3", "m4a", "opus"] {
                let name = format!("clip.{ext}");
                assert_eq!(media_extension(Path::new(&name)), Some(format!(".{ext}")));
            }
            for name in [
                "clip.mp4.exe",
                "clip.mp3.lnk",
                "clip.m3u8",
                "file.pdf",
                "file",
                ".mp4",
            ] {
                assert_eq!(media_extension(Path::new(name)), None);
                assert_eq!(preferred_app(Path::new(name)), DownloadApp::Default);
            }
            for app in ["ZuneMusic", "ZuneVideo"] {
                let id = format!("Microsoft.{app}_8wekyb3d8bbwe!Microsoft.{app}");
                assert!(is_windows_player(&id));
                assert!(!is_windows_player(&format!("{id}.Other")));
                assert!(!is_windows_player(&id.replace("8wekyb3d8bbwe", "unknown")));
            }
            for id in ["", "VLC", "MPC-HC.File", "Microsoft.ZuneMusic"] {
                assert!(!is_windows_player(id));
            }
        }

        #[test]
        fn only_an_existing_local_mpc_hc_executable_qualifies() -> Result<()> {
            let dir = tempdir()?;
            for (name, allowed) in [
                ("mpc-hc.exe", true),
                ("MPC-HC64.EXE", true),
                ("player.exe", false),
                ("mpc-hc.exe.cmd", false),
            ] {
                let file = dir.path().join(name);
                assert!(!is_mpc_hc(&file));
                fs::write(&file, b"fixture")?;
                assert_eq!(is_mpc_hc(&file), allowed);
            }
            assert!(!is_mpc_hc(Path::new(r"\\server\share\mpc-hc.exe")));
            assert!(!is_mpc_hc(Path::new("mpc-hc64.exe")));
            Ok(())
        }

        #[test]
        fn rejects_commands_namespaces_and_streams_before_shell_dispatch() {
            for input in [
                "",
                "cmd.exe /c echo",
                r"C:relative.txt",
                r"\rooted",
                "https://example.invalid/file",
                "shell:Downloads",
                r"\\server\share\file",
                r"\\?\UNC\server\share\file",
                r"\\.\PhysicalDrive0",
                r"\\?\GLOBALROOT\Device\HarddiskVolume1\file",
                r"C:\Downloads\..\other",
                r"C:\Downloads\file:stream",
                r"C:\Downloads\NUL.txt",
                r"C:\Downloads\COM¹.log",
                r"C:\Downloads\file. ",
                "C:\\Downloads\\file\" --arg",
                "C:\\Downloads\\file\0hidden",
            ] {
                assert!(local_path(Path::new(input)).is_err(), "{input:?}");
            }
        }

        #[test]
        fn verifies_type_and_keeps_literal_names_without_opening_anything() -> Result<()> {
            let dir = tempdir()?;
            let file = dir.path().join("a, b & %PATH% (資料).txt");
            fs::write(&file, b"content")?;
            let checked = checked_path(&file, Target::File)?;
            assert_eq!(checked.file_name(), file.file_name());
            assert_eq!(checked_path(&file.canonicalize()?, Target::File)?, checked);
            checked_path(dir.path(), Target::Folder)?;
            assert!(checked_path(dir.path(), Target::File).is_err());
            assert!(checked_path(&file, Target::Folder).is_err());
            assert!(mark_download(dir.path()).is_err());
            let missing = dir.path().join("missing");
            assert!(mark_download(&missing).is_err());
            assert!(!missing.exists());
            Ok(())
        }

        #[test]
        fn mark_replaces_only_the_zone_stream_and_contains_no_urls() -> Result<()> {
            let dir = tempdir()?;
            let file = dir.path().join("download.bin");
            fs::write(&file, b"payload")?;
            let mut stream = file.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            if supports_streams(&File::open(&file)?)? {
                fs::write(&stream, b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=stale\r\n")?;
                mark_download(&file)?;
                mark_download(&file)?;
                assert_eq!(fs::read(&stream)?, b"[ZoneTransfer]\r\nZoneId=3\r\n");
            } else {
                let error = mark_download(&file).unwrap_err();
                assert!(error.to_string().contains("alternate data streams"));
            }
            assert_eq!(fs::read(&file)?, b"payload");
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use anyhow::{Result, bail};

    pub fn reveal(_: &Path) -> Result<()> {
        bail!("File selection in Explorer is available only on Windows")
    }

    pub fn reveal_folder(_: &Path) -> Result<()> {
        bail!("Folder selection in Explorer is available only on Windows")
    }

    pub fn open_store() -> Result<()> {
        bail!("Browser integration is available only on Windows")
    }
    pub fn open_source_page(_: &crate::model::Job) -> Result<()> {
        bail!("Browser integration is available only on Windows")
    }

    pub fn open_folder(_: &Path) -> Result<()> {
        bail!("Opening folders is available only on Windows")
    }

    pub fn local_file(_: &Path) -> Result<std::path::PathBuf> {
        bail!("Local playback is available only on Windows")
    }

    pub async fn open_app(_: std::path::PathBuf) -> Result<super::DownloadApp> {
        bail!("Opening downloads is available only on Windows")
    }

    pub async fn open_file(_: std::path::PathBuf, _: isize, _: super::DownloadApp) -> Result<()> {
        bail!("Opening downloads is available only on Windows")
    }

    pub fn mark_download(_: &Path) -> Result<()> {
        // Never create a real sibling named "file:Zone.Identifier" on Unix.
        Ok(())
    }
}
