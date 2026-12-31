//! Batch summaries use the permanent Rill icon. Only NIF_INFO is changed, so
//! badges, tooltips, Explorer restarts and icon removal stay with tray-icon.

use tray_icon::{
    TrayIcon,
    menu::{ContextMenu, Menu, MenuItem},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, S_OK, WPARAM},
    UI::{
        Shell::{
            DefSubclassProc, NIF_INFO, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIIF_WARNING,
            NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, QUNS_ACCEPTS_NOTIFICATIONS,
            RemoveWindowSubclass, SHQueryUserNotificationState, SetWindowSubclass,
            Shell_NotifyIconW,
        },
        WindowsAndMessaging::{GetMenuItemID, PostMessageW, WM_COMMAND, WM_NCDESTROY},
    },
};

// tray-icon 0.29.0's Windows backend exposes the HWND but not uID or the
// callback message. Its default builder takes "pid-counter", then build()
// takes the next counter for uID. Entry::new does both on the UI thread.
// Each icon has its own HWND, so a stale ID cannot change another badge.
// Recheck both details on upgrades. tests/desktop_tray.py also uses 6002.
const TRAY_MESSAGE: u32 = 6002;

fn shell_id(id: &str) -> Option<u32> {
    let (pid, counter) = id.split_once('-')?;
    if pid.parse::<u32>().ok()? != std::process::id() {
        return None;
    }
    counter.parse::<u32>().ok()?.checked_add(1)
}

fn wide<const N: usize>(text: &str) -> [u16; N] {
    let mut units = [0; N];
    for (to, from) in units.iter_mut().zip(text.encode_utf16().take(N - 1)) {
        *to = from;
    }
    units
}

fn summary(completed: usize, failed: usize) -> Option<NOTIFYICONDATAW> {
    let mut lines = Vec::with_capacity(2);
    for (count, outcome) in [(completed, "completed"), (failed, "failed")] {
        if count != 0 {
            let noun = if count == 1 { "download" } else { "downloads" };
            lines.push(format!("{count} {noun} {outcome}."));
        }
    }
    if lines.is_empty() {
        return None;
    }
    let level = if failed == 0 { NIIF_INFO } else { NIIF_WARNING };
    Some(NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_RESPECT_QUIET_TIME | level,
        szInfoTitle: wide(crate::APP_NAME),
        szInfo: wide(&lines.join("\n")),
        ..Default::default()
    })
}

pub(super) fn notify(icon: &TrayIcon, completed: usize, failed: usize) {
    let Some(mut data) = summary(completed, failed) else {
        return;
    };
    let Some(id) = shell_id(icon.id().as_ref()) else {
        return;
    };
    data.hWnd = icon.window_handle();
    data.uID = id;
    let mut state = 0;
    // SAFETY: The borrowed icon keeps the HWND alive. The Shell copies the
    // inline strings during this call. Never add an icon or retry a refusal.
    unsafe {
        if SHQueryUserNotificationState(&mut state) == S_OK && state == QUNS_ACCEPTS_NOTIFICATIONS {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
}

pub(super) fn listen(icon: &TrayIcon, menu: &Menu, show: &MenuItem) {
    let Some(id) = shell_id(icon.id().as_ref()) else {
        return;
    };
    let Some(index) = menu.items().iter().position(|item| item.id() == show.id()) else {
        return;
    };
    // SAFETY: The UI thread owns both handles. Store only integer IDs in
    // the subclass, never Rust pointers or an extra reference to the tray.
    unsafe {
        let command = GetMenuItemID(menu.hpopupmenu() as _, index as i32);
        if (1..=u32::from(u16::MAX)).contains(&command) {
            SetWindowSubclass(icon.window_handle(), Some(callback), id as _, command as _);
        }
    }
}

fn clicked(message: u32, wparam: WPARAM, lparam: LPARAM, id: usize) -> bool {
    message == TRAY_MESSAGE && wparam == id && lparam == NIN_BALLOONUSERCLICK as LPARAM
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    show: usize,
) -> LRESULT {
    // SAFETY: Windows supplies the subclassed HWND. Route only a deliberate
    // balloon click through the existing Show Rill command, even if the
    // primary icon has since been reassigned to another download.
    unsafe {
        if clicked(message, wparam, lparam, id) {
            PostMessageW(hwnd, WM_COMMAND, show, 0);
            return 0;
        }
        if message == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(callback), id);
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::{
        Shell::{NIN_BALLOONHIDE, NIN_BALLOONSHOW, NIN_BALLOONTIMEOUT},
        WindowsAndMessaging::WM_LBUTTONDOWN,
    };

    fn text<const N: usize>(units: [u16; N]) -> String {
        let end = units.iter().position(|&u| u == 0).unwrap();
        String::from_utf16(&units[..end]).unwrap()
    }

    #[test]
    fn one_summary_contains_only_nonzero_counts() {
        assert!(summary(0, 0).is_none());
        for (done, failed, expected) in [
            (1, 0, "1 download completed."),
            (3, 0, "3 downloads completed."),
            (0, 1, "1 download failed."),
            (0, 4, "4 downloads failed."),
            (1, 2, "1 download completed.\n2 downloads failed."),
            (2, 1, "2 downloads completed.\n1 download failed."),
        ] {
            let data = summary(done, failed).unwrap();
            assert_eq!(text(data.szInfoTitle), crate::APP_NAME);
            assert_eq!(text(data.szInfo), expected);
            // Copy fields before borrowing them. The x86 SDK layout is packed.
            let (flags, info_flags) = (data.uFlags, data.dwInfoFlags);
            assert_eq!(flags, NIF_INFO);
            let level = if failed > 0 { NIIF_WARNING } else { NIIF_INFO };
            assert_eq!(info_flags, NIIF_RESPECT_QUIET_TIME | level);
        }
    }

    #[test]
    fn maximum_counts_fit_without_adding_or_truncating() {
        let n = usize::MAX;
        let data = summary(n, n).unwrap();
        assert_eq!(
            text(data.szInfo),
            format!("{n} downloads completed.\n{n} downloads failed.")
        );
    }

    #[test]
    fn default_builder_identity_is_recognized_without_creating_an_icon() {
        let builder = tray_icon::TrayIconBuilder::new();
        assert!(shell_id(builder.id().as_ref()).is_some());
        let pid = std::process::id();
        assert_eq!(shell_id(&format!("{pid}-1")), Some(2));
        assert_eq!(shell_id(&format!("{pid}-{}", u32::MAX)), None);
        assert_eq!(shell_id("custom-icon"), None);
        assert_eq!(shell_id("0-1"), None);
    }

    #[test]
    fn only_a_balloon_click_for_the_attached_icon_opens_rill() {
        let click = NIN_BALLOONUSERCLICK as LPARAM;
        assert!(clicked(TRAY_MESSAGE, 2, click, 2));
        assert!(!clicked(TRAY_MESSAGE, 3, click, 2));
        assert!(!clicked(WM_COMMAND, 2, click, 2));
        for event in [
            NIN_BALLOONSHOW,
            NIN_BALLOONHIDE,
            NIN_BALLOONTIMEOUT,
            WM_LBUTTONDOWN,
        ] {
            assert!(!clicked(TRAY_MESSAGE, 2, event as LPARAM, 2));
        }
    }
}
