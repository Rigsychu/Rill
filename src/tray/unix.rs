use anyhow::Result;
use tray_icon::menu::{Menu, MenuItem};

#[cfg(target_os = "linux")]
pub(super) fn tray_available() -> bool {
    use gtk::{
        gio::{self, prelude::*},
        glib::Variant,
    };
    // AppIndicator can construct an invisible icon on a desktop without a
    // StatusNotifier host. A hidden Rill window must always be recoverable.
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
        return false;
    };
    let watcher = "org.kde.StatusNotifierWatcher";
    let args = (watcher, "IsStatusNotifierHostRegistered").to_variant();
    let host = bus
        .call_sync(
            Some(watcher),
            "/StatusNotifierWatcher",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&args),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            500,
            None::<&gio::Cancellable>,
        )
        .ok()
        .and_then(|reply| reply.get::<(Variant,)>()?.0.get::<bool>());
    if host != Some(true) {
        return false;
    }
    // libappindicator-sys lazily loads these names and panics if both fail.
    // Probe first so installations without the optional tray still launch.
    [c"libayatana-appindicator3.so.1", c"libappindicator3.so.1"]
        .iter()
        .any(|name| {
            // SAFETY: these fixed, NUL-terminated library names are the same ones
            // used by the tray backend. No symbols escape the probe.
            unsafe {
                let library = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                if library.is_null() {
                    return false;
                }
                libc::dlclose(library);
                true
            }
        })
}

// Each AppIndicator needs its own GTK menu. Linux opens the menu on a
// primary click, so its first item identifies and reveals this transfer.
#[cfg(target_os = "linux")]
pub(super) fn indicator_menu(
    source: &Menu,
    id: &tray_icon::TrayIconId,
) -> Result<(Menu, MenuItem)> {
    let show = MenuItem::with_id(
        format!("rill-transfer-{}", id.as_ref()),
        "Show Rill",
        true,
        None,
    );
    let menu = Menu::with_items(&[&show])?;
    for child in source.items().into_iter().skip(1) {
        if let Some(item) = child.as_menuitem() {
            menu.append(item)?;
        } else if let Some(separator) = child.as_predefined_menuitem() {
            menu.append(separator)?;
        }
    }
    Ok((menu, show))
}

#[cfg(target_os = "macos")]
pub(super) fn app_menu(show: &MenuItem, quit: &MenuItem) -> Result<Menu> {
    use tray_icon::menu::{
        PredefinedMenuItem as Standard, Submenu,
        accelerator::{Accelerator, CMD_OR_CTRL, Code},
    };
    // Route Command-Q through the ordinary queue shutdown path. Native edit
    // selectors let WKWebView handle shortcuts in text fields and dialogs.
    quit.set_accelerator(Some(Accelerator::new(CMD_OR_CTRL, Code::KeyQ)))?;
    let app = Submenu::with_items(
        "Rill",
        true,
        &[
            show,
            &Standard::separator(),
            &Standard::hide(None),
            &Standard::hide_others(None),
            &Standard::show_all(None),
            &Standard::separator(),
            quit,
        ],
    )?;
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &Standard::undo(None),
            &Standard::redo(None),
            &Standard::separator(),
            &Standard::cut(None),
            &Standard::copy(None),
            &Standard::paste(None),
            &Standard::select_all(None),
        ],
    )?;
    let menu = Menu::with_items(&[&app, &edit])?;
    menu.init_for_nsapp();
    Ok(menu)
}

/// Native completion notices work independently of the desktop's tray.
pub fn notify(completed: usize, failed: usize) {
    let mut lines = Vec::with_capacity(2);
    for (count, outcome) in [(completed, "completed"), (failed, "failed")] {
        if count > 0 {
            let noun = if count == 1 { "download" } else { "downloads" };
            lines.push(format!("{count} {noun} {outcome}."));
        }
    }
    if !lines.is_empty() {
        send_notification(&lines.join("\n"));
    }
}

#[cfg(target_os = "linux")]
fn send_notification(text: &str) {
    use gtk::{
        gio::{self, prelude::*},
        glib::Variant,
    };
    use std::collections::HashMap;
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
        return;
    };
    let args = (
        "Rill",
        0u32,
        "app.rill.downloads",
        "Rill",
        text,
        Vec::<String>::new(),
        HashMap::<String, Variant>::new(),
        -1i32,
    )
        .to_variant();
    let service = "org.freedesktop.Notifications";
    bus.call(
        Some(service),
        "/org/freedesktop/Notifications",
        service,
        "Notify",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        None::<&gio::Cancellable>,
        |_| {},
    );
}

#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn send_notification(text: &str) {
    use objc2_foundation::{NSBundle, NSString, NSUserNotification, NSUserNotificationCenter};
    // An unbundled development binary has no notification identity.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return;
    }
    let notice = NSUserNotification::new();
    notice.setTitle(Some(&NSString::from_str("Rill")));
    notice.setInformativeText(Some(&NSString::from_str(text)));
    NSUserNotificationCenter::defaultUserNotificationCenter().deliverNotification(&notice);
}
