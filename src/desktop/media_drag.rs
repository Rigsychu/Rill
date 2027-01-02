//! Offer one completed video or image as a copy-only Windows Shell file drag.
use anyhow::{Context, Result, ensure};
use rill::{
    engine::{Command, Service},
    model::{Job, Status},
    names, shell,
};
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT_COPY, OleInitialize, OleUninitialize},
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON},
            Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
            WindowsAndMessaging::{GetForegroundWindow, GetSystemMetrics, SM_SWAPBUTTON},
        },
    },
    core::PCWSTR,
};

/// The renderer supplies only an ID. Look up the real destination and keep
/// filesystem work off both the download manager and the window thread.
pub(super) async fn prepare(service: Service, id: serde_json::Value) -> Result<PathBuf> {
    let id = serde_json::from_value(id)?;
    let job: Job = serde_json::from_value(service.call(Command::Target { id }).await?)?;
    tokio::task::spawn_blocking(move || media_path(&job)).await?
}

fn media_path(job: &Job) -> Result<PathBuf> {
    ensure!(
        job.status == Status::Completed,
        "Choose a completed download"
    );
    ensure!(
        !job.torrent.as_ref().is_some_and(|t| t.multi)
            && job.name == names::sanitize(&job.name)
            && matches!(names::category(&job.name), "video" | "images"),
        "Choose a single downloaded video or image"
    );
    let path = shell::local_file(&job.path())?;
    ensure!(
        path.file_name() == Some(job.name.as_ref())
            && path.metadata()?.len() == job.total.unwrap_or(job.done),
        "The saved file has changed. Check it in its folder before sharing."
    );
    Ok(path)
}

pub(super) fn held(owner: isize) -> bool {
    // GetAsyncKeyState reports the physical button, including for left-handed
    // users. Recheck after looking up the path in case the user already let go.
    // SAFETY: these functions take only system-defined constants.
    unsafe {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetForegroundWindow() == HWND(owner as _)
            && GetAsyncKeyState(primary.0.into()) < 0
            && GetAsyncKeyState(VK_ESCAPE.0.into()) >= 0
    }
}

fn with_file<T>(path: &Path, use_file: impl FnOnce(&IDataObject) -> Result<T>) -> Result<T> {
    struct Ole;
    impl Drop for Ole {
        fn drop(&mut self) {
            // SAFETY: balance every successful initialization on this thread,
            // including when WebView2 had already initialized the apartment.
            unsafe { OleUninitialize() };
        }
    }
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: wide holds the validated, NUL-terminated local path. The Shell
    // interfaces are used and released in this apartment before OLE teardown.
    unsafe {
        OleInitialize(None).context("Windows could not start the file drag")?;
        let _ole = Ole;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
            .context("Windows could not find the saved file")?;
        let data: IDataObject = item
            .BindToHandler(None, &BHID_DataObject)
            .context("Windows could not prepare the file for dragging")?;
        use_file(&data)
    }
}

pub(super) fn start(owner: isize, path: &Path) -> Result<()> {
    if !held(owner) {
        return Ok(());
    }
    with_file(path, |data| {
        if held(owner) {
            // SAFETY: the window and the Shell data object live throughout
            // this synchronous drag. Windows supplies the default drop source
            // and handles Escape. Cancellation is a normal successful return.
            unsafe { SHDoDragDrop(Some(HWND(owner as _)), data, None, DROPEFFECT_COPY) }
                .context("Windows could not drag the file")?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rill::model::{Add, Settings};
    use std::{ffi::OsString, fs, os::windows::ffi::OsStringExt};
    use windows::Win32::{
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL},
            Ole::{CF_HDROP, ReleaseStgMedium},
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };

    fn saved(dir: &Path, name: &str) -> Result<Job> {
        let mut job = Add {
            urls: "https://example.org/download".into(),
            folder: Some(dir.to_owned()),
            ..Default::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        job.set_name(name.into());
        job.status = Status::Completed;
        job.done = 4;
        job.total = Some(4);
        fs::write(job.path(), b"test")?;
        Ok(job)
    }

    fn check_file_drop(path: &Path) -> Result<()> {
        with_file(path, |data| {
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
                ptd: std::ptr::null_mut(),
            };
            struct Medium(STGMEDIUM);
            impl Drop for Medium {
                fn drop(&mut self) {
                    // SAFETY: this guard owns the medium returned by GetData.
                    unsafe { ReleaseStgMedium(&mut self.0) };
                }
            }
            // SAFETY: request the same HDROP a receiving app reads and keep
            // the backing medium alive for the duration of all queries.
            unsafe {
                let medium = Medium(data.GetData(&format)?);
                assert_eq!(medium.0.tymed, format.tymed);
                let drop = HDROP(medium.0.u.hGlobal.0);
                assert_eq!(DragQueryFileW(drop, u32::MAX, None), 1);
                let len = DragQueryFileW(drop, 0, None);
                let mut name = vec![0; len as usize + 1];
                assert_eq!(DragQueryFileW(drop, 0, Some(&mut name)), len);
                assert_eq!(OsString::from_wide(&name[..len as usize]), path.as_os_str());
            }
            Ok(())
        })
    }

    #[test]
    fn shell_offers_the_original_video_gif_or_image_as_one_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for name in [
            "Café 🎥 1.MP4",
            "Loop ✨.GiF",
            "צילום.png",
            "Photo.JPG",
            "Motion.webp",
        ] {
            let job = saved(dir.path(), name)?;
            let path = media_path(&job)?;
            assert_eq!(path, job.path());
            check_file_drop(&path)?;
            assert_eq!(fs::read(job.path())?, b"test");
        }
        Ok(())
    }

    #[test]
    fn refuses_incomplete_nonmedia_folder_missing_and_changed_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut job = saved(dir.path(), "loop.gif")?;
        job.status = Status::Downloading;
        assert!(media_path(&job).is_err());
        job.status = Status::Completed;
        job.torrent = Some(Default::default());
        job.torrent.as_mut().unwrap().multi = true;
        assert!(media_path(&job).is_err());
        job.torrent = None;
        let saved = job.name.clone();
        // A cached image category must never be enough by itself.
        for name in ["loop.gif.exe", "photo.png.lnk", "song.mp3", "notes.pdf"] {
            job.name = name.into();
            fs::write(job.path(), b"test")?;
            assert!(media_path(&job).is_err());
        }
        job.name = saved;
        job.total = None;
        assert!(media_path(&job).is_ok());
        fs::write(job.path(), b"short")?;
        assert!(media_path(&job).is_err());
        fs::remove_file(job.path())?;
        assert!(media_path(&job).is_err());
        fs::create_dir(job.path())?;
        assert!(media_path(&job).is_err());
        Ok(())
    }
}
