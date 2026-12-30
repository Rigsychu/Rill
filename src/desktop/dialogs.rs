//! Keep native dialog construction on the window's main thread. Rill's
//! workers can continue polling the queue while a picker is open.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::PathBuf};
use tao::window::Window;

pub(super) enum Message {
    Error,
    Confirm,
    Recover,
}

#[cfg(not(target_os = "linux"))]
pub(super) fn message(title: &str, detail: &str, kind: Message) -> bool {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
    let (level, buttons) = match kind {
        Message::Error => (MessageLevel::Error, MessageButtons::Ok),
        Message::Confirm => (MessageLevel::Info, MessageButtons::OkCancel),
        Message::Recover => (MessageLevel::Warning, MessageButtons::YesNo),
    };
    matches!(
        MessageDialog::new()
            .set_title(title)
            .set_level(level)
            .set_description(detail)
            .set_buttons(buttons)
            .show(),
        MessageDialogResult::Ok | MessageDialogResult::Yes
    )
}

#[cfg(target_os = "linux")]
pub(super) fn message(title: &str, detail: &str, kind: Message) -> bool {
    use gtk::{ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType, prelude::*};
    if !gtk::is_initialized() && gtk::init().is_err() {
        eprintln!("{title}: {detail}");
        return false;
    }
    let (level, buttons) = match kind {
        Message::Error => (MessageType::Error, ButtonsType::Ok),
        Message::Confirm => (MessageType::Info, ButtonsType::OkCancel),
        Message::Recover => (MessageType::Warning, ButtonsType::YesNo),
    };
    let dialog = MessageDialog::new(
        None::<&gtk::Window>,
        DialogFlags::MODAL,
        level,
        buttons,
        detail,
    );
    dialog.set_title(title);
    let answer = dialog.run();
    dialog.close();
    matches!(answer, ResponseType::Ok | ResponseType::Yes)
}

#[derive(Clone, Copy)]
pub(super) enum Pick {
    Lan,
    Map,
    Original,
    PeerMetadata,
    CreateMap,
    Folder,
    Torrent,
    Links,
}

impl Pick {
    pub(super) fn choose(
        self,
        parent: &Window,
        request: &Value,
    ) -> impl Future<Output = Option<PathBuf>> + Send + use<> {
        let (title, filter): (_, Option<(&str, &[&str])>) = match self {
            Self::Lan => ("Choose a file to share on your network", None),
            Self::Map => (
                "Choose a trusted block map",
                Some(("Rill block map", &["rillmap"])),
            ),
            Self::Original => ("Reuse matching data from a local file", None),
            Self::PeerMetadata => (
                "Choose a matching torrent",
                Some(("BitTorrent files", &["torrent"])),
            ),
            Self::CreateMap => ("Create a .rillmap beside this file", None),
            Self::Folder => ("Choose a download folder", None),
            Self::Torrent => ("Open a torrent", Some(("BitTorrent files", &["torrent"]))),
            Self::Links => (
                "Import download links",
                Some(("Text links", &["txt", "list"])),
            ),
        };
        let directory = request["folder"]
            .as_str()
            .map(PathBuf::from)
            .filter(|path| {
                matches!(self, Self::Folder) && rill::destination::validate(path).is_ok()
            });
        #[cfg(not(target_os = "linux"))]
        {
            use std::pin::Pin;
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title(title)
                .set_parent(parent);
            if let Some(directory) = directory {
                dialog = dialog.set_directory(directory);
            }
            let pending: Pin<Box<dyn Future<Output = Option<rfd::FileHandle>> + Send>> =
                if let Some((label, extensions)) = filter {
                    Box::pin(dialog.add_filter(label, extensions).pick_file())
                } else if matches!(self, Self::Folder) {
                    Box::pin(dialog.pick_folder())
                } else {
                    Box::pin(dialog.pick_file())
                };
            async move { pending.await.map(|file| file.path().to_owned()) }
        }
        #[cfg(target_os = "linux")]
        {
            use gtk::{FileChooserAction, FileChooserNative, FileFilter, ResponseType, prelude::*};
            use tao::platform::unix::WindowExtUnix;
            let action = if !matches!(self, Self::Folder) {
                FileChooserAction::Open
            } else {
                FileChooserAction::SelectFolder
            };
            let dialog =
                FileChooserNative::new(Some(title), Some(parent.gtk_window()), action, None, None);
            dialog.set_modal(true);
            if let Some(directory) = directory {
                dialog.set_current_folder(directory);
            }
            if let Some((label, extensions)) = filter {
                let filter = FileFilter::new();
                filter.set_name(Some(label));
                for ext in extensions {
                    filter.add_pattern(&format!("*.{ext}"));
                    filter.add_pattern(&format!("*.{}", ext.to_ascii_uppercase()));
                }
                dialog.add_filter(filter);
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            gtk::glib::MainContext::default().spawn_local(async move {
                let selected = (dialog.run_future().await == ResponseType::Accept)
                    .then(|| dialog.filename())
                    .flatten();
                dialog.destroy();
                let _ = tx.send(selected);
            });
            async move { rx.await.ok().flatten() }
        }
    }

    pub(super) fn read(self, path: Option<PathBuf>) -> Result<Value> {
        let Some(path) = path else {
            return Ok(Value::Null);
        };
        match self {
            Self::Folder => Ok(serde_json::to_value(path)?),
            Self::Lan => rill::lan::select_file(path),
            Self::Map | Self::Original | Self::PeerMetadata => Ok(json!(path)),
            Self::CreateMap => {
                let mut dest = path.as_os_str().to_owned();
                dest.push(".rillmap");
                let output = PathBuf::from(dest);
                ensure!(!output.try_exists()?, "A map with this name already exists");
                let info = rill::fusion::create_map(&path, &output)?;
                Ok(json!({"map": output, "sha256": info.sha256, "size": info.size}))
            }
            Self::Torrent => rill::torrent::preview(&path),
            Self::Links => {
                let mut list = String::new();
                File::open(path)?
                    .take(4 * 1024 * 1024 + 1)
                    .read_to_string(&mut list)
                    .context("Choose a UTF-8 text file")?;
                ensure!(list.len() <= 4 * 1024 * 1024, "The link list exceeds 4 MB");
                Ok(json!(rill::links::parse_batch(&list)?.join("\n")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_cancel_and_native_paths_round_trip_without_ui() -> Result<()> {
        for picker in [Pick::Links, Pick::Folder, Pick::Torrent] {
            assert!(picker.read(None)?.is_null());
        }
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("My downloads 雪");
        assert_eq!(Pick::Folder.read(Some(path.clone()))?, json!(path));
        let file = temp.path().join("batch.list");
        let url = "https://example.test/one";
        std::fs::write(&file, format!("# List\r\n{url}\r\n{url}\n"))?;
        assert_eq!(Pick::Links.read(Some(file.clone()))?, url);
        std::fs::write(&file, [0xff, 0xfe])?;
        assert!(Pick::Links.read(Some(file)).is_err());
        Ok(())
    }
}
