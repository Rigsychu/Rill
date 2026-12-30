use super::{document, open_folder};
use anyhow::{Context, Result, ensure};
use gtk::{gio, glib, prelude::*};
use std::path::{Path, PathBuf};

fn show_item(path: &Path) -> Result<()> {
    let uri = gio::File::for_path(path).uri();
    let connection = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)?;
    connection.call_sync(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        "ShowItems",
        Some(&(vec![uri.as_str()], "").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1500,
        None::<&gio::Cancellable>,
    )?;
    Ok(())
}

pub(super) fn reveal(path: &Path) -> Result<()> {
    // Not all desktops implement FileManager1. The fallback only opens
    // the parent directory, never the downloaded item itself.
    show_item(path).or_else(|_| open_folder(path.parent().unwrap_or(path)))
}

pub(super) async fn choose(path: PathBuf) -> Result<()> {
    ensure!(
        gtk::is_initialized(),
        "The desktop app chooser is unavailable"
    );
    let (tx, rx) = tokio::sync::oneshot::channel();
    // The request originates in a Tokio worker. Construct and operate the
    // entire GTK dialog on the default main loop owned by Tao.
    glib::idle_add_once(move || {
        let _ = tx.send(choose_on_main(&path));
    });
    rx.await
        .context("The desktop app chooser closed unexpectedly")?
}

fn choose_on_main(path: &Path) -> Result<()> {
    let file = gio::File::for_path(path);
    let dialog = gtk::AppChooserDialog::new(None::<&gtk::Window>, gtk::DialogFlags::MODAL, &file);
    let response = dialog.run();
    let selected = dialog.app_info();
    dialog.close();
    if response == gtk::ResponseType::Ok {
        document(path)?;
        selected
            .context("No application was selected")?
            .launch(&[file], None::<&gio::AppLaunchContext>)?;
    }
    Ok(())
}
