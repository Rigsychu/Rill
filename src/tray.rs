use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod badge;
mod mark;
#[cfg(windows)]
mod notice;
#[cfg(unix)]
mod unix;
use crate::model::ThemeColors;
use anyhow::{Context, Result, ensure};
pub use mark::icon_pixels;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent, TrayIconId,
    menu::{Menu, MenuEvent, MenuEventHandler, MenuItem, PredefinedMenuItem},
};
#[cfg(unix)]
pub use unix::notify;
use uuid::Uuid;

// tray-icon accepts only the first event handler for the entire process.
static MOUNTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Show(Option<Uuid>),
    PauseAll,
    ResumeAll,
    Quit,
}

fn idle_tip() -> String {
    format!("{} · Show downloads", crate::APP_NAME)
}

pub struct Transfer<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub status: &'a str,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
}

impl Transfer<'_> {
    fn percent(&self) -> Option<u8> {
        let total = u128::from(self.total.filter(|&n| n > 0)?);
        let done = u128::from(self.done);
        // Same rounding rule as the queue. A file isn't at 100 until the
        // expected bytes have arrived, even at the end of a very large file.
        Some(if done >= total {
            100
        } else {
            ((done * 100 + total / 2) / total).min(99) as u8
        })
    }

    fn tooltip(&self) -> String {
        let phase = match self.status {
            "connecting" => "Connecting".to_owned(),
            "retrying" => "Retrying".to_owned(),
            "verifying" => "Verifying".to_owned(),
            "finishing" => "Finishing".to_owned(),
            "pausing" => "Pausing".to_owned(),
            _ if self.speed >= 1024 * 1024 => format!("{:.1} MB/s", self.speed as f64 / 1048576.0),
            _ if self.speed >= 1024 => format!("{} KB/s", self.speed / 1024),
            _ => format!("{} B/s", self.speed),
        };
        let progress = self
            .percent()
            .map(|n| format!("{n}% · "))
            .unwrap_or_default();
        let header = format!("{} · {progress}{phase}\n", crate::APP_NAME);
        // NOTIFYICONDATAW has 128 UTF-16 units including the terminator.
        // When space is tight, retain both the beginning and file extension.
        let left = 127 - header.encode_utf16().count();
        if self.name.encode_utf16().count() <= left {
            return header + self.name;
        }
        let end: Vec<_> = self.name.chars().rev().take(15).collect();
        let mut budget = left - end.iter().map(|c| c.len_utf16()).sum::<usize>() - 1;
        let mut text = header;
        for ch in self.name.chars() {
            if ch.len_utf16() > budget {
                break;
            }
            text.push(ch);
            budget -= ch.len_utf16();
        }
        text.push('…');
        text.extend(end.into_iter().rev());
        text
    }
}

struct Entry {
    icon: TrayIcon,
    #[cfg(target_os = "linux")]
    show: MenuItem,
    badge: Option<(usize, Option<u8>)>,
    tip: String,
    next_tip: Instant,
}

impl Entry {
    fn new(image: Icon, menu: &Menu) -> Result<Self> {
        let builder = TrayIconBuilder::new();
        #[cfg(target_os = "linux")]
        let (menu, show) = unix::indicator_menu(menu, builder.id())?;
        let tip = idle_tip();
        let icon = builder
            .with_icon(image)
            .with_tooltip(&tip)
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(true)
            .build()
            .context("Failed to create the Rill tray icon")?;
        Ok(Self {
            icon,
            #[cfg(target_os = "linux")]
            show,
            badge: None,
            tip,
            next_tip: Instant::now(),
        })
    }

    fn repaint(&mut self, next: Option<(usize, Option<u8>)>, idle: &Icon, colors: &badge::Palette) {
        let image = match next {
            Some((slot, percent)) => {
                Icon::from_rgba(badge::pixels(slot, percent, colors), 32, 32).ok()
            }
            None => Some(idle.clone()),
        };
        if let Some(image) = image
            && self.icon.set_icon(Some(image)).is_ok()
        {
            self.badge = next;
        }
    }

    fn paint(
        &mut self,
        file: Option<(&Transfer<'_>, usize)>,
        idle: &Icon,
        colors: &badge::Palette,
        changed: bool,
    ) {
        let next = file.map(|(job, slot)| (slot, job.percent()));
        if next != self.badge {
            self.repaint(next, idle, colors);
        }
        let now = Instant::now();
        if changed || now >= self.next_tip {
            let tip = file.map_or_else(idle_tip, |(job, _)| job.tooltip());
            if self.tip != tip && self.icon.set_tooltip(Some(&tip)).is_ok() {
                #[cfg(target_os = "linux")]
                self.show.set_text(if file.is_some() {
                    tip.replace('\n', " · ").replace('&', "&&")
                } else {
                    format!("Show {}", crate::APP_NAME)
                });
                self.tip = tip;
            }
            self.next_tip = now + Duration::from_secs(1);
        }
    }
}

// Preserve each running transfer's marker across queue reordering, priority
// changes, and completion of a neighbor. Use the first free color for new work.
fn assign(previous: &[(Uuid, usize)], files: &[Transfer<'_>]) -> Vec<(Uuid, usize)> {
    let mut next: Vec<_> = previous
        .iter()
        .copied()
        .filter(|(id, _)| files.iter().any(|job| job.id == *id))
        .collect();
    for job in files {
        if next.iter().any(|(id, _)| *id == job.id) {
            continue;
        }
        let Some(slot) = (0..badge::SLOTS).find(|i| next.iter().all(|(_, used)| used != i)) else {
            break;
        };
        next.push((job.id, slot));
    }
    next
}

pub struct Tray {
    // Reuse the primary shell icon for the first active job. When idle, only
    // the normal Rill icon remains. The queue has at most 12 active jobs.
    entries: Vec<Entry>,
    idle: Icon,
    colors: badge::Palette,
    menu: Menu,
    #[cfg(target_os = "macos")]
    _app_menu: Menu,
    assigned: Vec<(Uuid, usize)>,
    targets: Arc<Mutex<HashMap<TrayIconId, Option<Uuid>>>>,
    retry_after: Instant,
    menu_handler: MenuEventHandler,
    previous_menu_handler: Option<MenuEventHandler>,
}

impl Tray {
    /// Create once on the UI thread and keep alive for the event loop's lifetime.
    pub fn new(theme: ThemeColors, emit: impl Fn(Action) + Send + Sync + 'static) -> Result<Self> {
        #[cfg(target_os = "linux")]
        ensure!(unix::tray_available(), "No desktop tray available");
        let image = Icon::from_rgba(icon_pixels(theme), 64, 64).context("Invalid tray icon")?;
        let show = MenuItem::new(format!("Show {}", crate::APP_NAME), true, None);
        let pause = MenuItem::new("Pause all", true, None);
        let resume = MenuItem::new("Resume all", true, None);
        let quit = MenuItem::new(format!("Quit {}", crate::APP_NAME), true, None);
        let menu = Menu::with_items(&[
            &show,
            &PredefinedMenuItem::separator(),
            &pause,
            &resume,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .context("Failed to create the Rill tray menu")?;
        let actions = [
            (show.id().clone(), Action::Show(None)),
            (pause.id().clone(), Action::PauseAll),
            (resume.id().clone(), Action::ResumeAll),
            (quit.id().clone(), Action::Quit),
        ];

        ensure!(
            !MOUNTED.swap(true, Ordering::Relaxed),
            "Rill tray already initialized"
        );
        let primary = Entry::new(image.clone(), &menu)
            .inspect_err(|_| MOUNTED.store(false, Ordering::Relaxed))?;
        #[cfg(windows)]
        notice::listen(&primary.icon, &menu, &show);
        #[cfg(target_os = "macos")]
        let app_menu = unix::app_menu(&show, &quit)?;
        let targets = Arc::new(Mutex::new(HashMap::from([(
            primary.icon.id().clone(),
            None,
        )])));
        let clicks = Arc::downgrade(&targets);
        let emit = Arc::new(emit);
        let click = Arc::downgrade(&emit);
        TrayIconEvent::set_event_handler(Some(move |event| {
            // Windows sends Down, Up, DoubleClick, Up for a double-click.
            let TrayIconEvent::Click {
                id,
                button: MouseButton::Left,
                button_state: MouseButtonState::Down,
                ..
            } = event
            else {
                return;
            };
            let Some(targets) = clicks.upgrade() else {
                return;
            };
            let target = targets.lock().ok().and_then(|map| map.get(&id).copied());
            if let (Some(emit), Some(job)) = (click.upgrade(), target) {
                emit(Action::Show(job));
            }
        }));

        let previous_menu_handler = MenuEvent::set_event_handler(None);
        let previous = previous_menu_handler.clone();
        #[cfg(target_os = "linux")]
        let indicators = Arc::downgrade(&targets);
        let menu_handler: MenuEventHandler = Arc::new(move |event| {
            #[cfg(target_os = "linux")]
            if let Some(id) = event.id().as_ref().strip_prefix("rill-transfer-") {
                let target = indicators
                    .upgrade()
                    .and_then(|map| map.lock().ok()?.get(&TrayIconId::new(id)).copied());
                if let Some(job) = target {
                    emit(Action::Show(job));
                }
                return;
            }
            if let Some((_, action)) = actions.iter().find(|(id, _)| id == event.id()) {
                emit(*action);
            } else if let Some(handler) = &previous {
                handler(event);
            }
        });
        MenuEvent::set_event_handler(Some(menu_handler.clone()));

        Ok(Self {
            entries: vec![primary],
            idle: image,
            colors: badge::palette(theme.accent),
            menu,
            #[cfg(target_os = "macos")]
            _app_menu: app_menu,
            targets,
            assigned: Vec::new(),
            retry_after: Instant::now(),
            menu_handler,
            previous_menu_handler,
        })
    }

    /// Request one Windows notification for a finished batch on the UI thread.
    #[cfg(windows)]
    pub fn notify(&self, completed: usize, failed: usize) {
        notice::notify(&self.entries[0].icon, completed, failed);
    }

    /// Repaint in place, preserving click targets, percentages and file order.
    pub fn set_theme(&mut self, theme: ThemeColors) {
        let Ok(image) = Icon::from_rgba(icon_pixels(theme), 64, 64) else {
            return;
        };
        self.idle = image;
        self.colors = badge::palette(theme.accent);
        for entry in &mut self.entries {
            entry.repaint(entry.badge, &self.idle, &self.colors);
        }
    }

    pub fn update(&mut self, files: &[Transfer<'_>]) -> bool {
        let mut next = assign(&self.assigned, files);
        self.entries.truncate(next.len().max(1));
        while self.entries.len() < next.len() && Instant::now() >= self.retry_after {
            match Entry::new(self.idle.clone(), &self.menu) {
                Ok(entry) => self.entries.push(entry),
                Err(_) => {
                    self.retry_after = Instant::now() + Duration::from_secs(5);
                    break;
                }
            }
        }
        next.truncate(self.entries.len());
        let changed = self.assigned != next;
        if changed {
            self.assigned = next;
            if let Ok(mut targets) = self.targets.lock() {
                targets.clear();
                for (i, entry) in self.entries.iter().enumerate() {
                    targets.insert(
                        entry.icon.id().clone(),
                        self.assigned.get(i).map(|(id, _)| *id),
                    );
                }
            }
        }
        for (i, entry) in self.entries.iter_mut().enumerate() {
            let file = self.assigned.get(i).and_then(|(id, slot)| {
                files
                    .iter()
                    .find(|job| job.id == *id)
                    .map(|job| (job, *slot))
            });
            entry.paint(file, &self.idle, &self.colors, changed);
        }
        changed
    }

    pub fn colors(&self) -> HashMap<Uuid, String> {
        self.assigned
            .iter()
            .map(|&(id, slot)| {
                let [r, g, b] = self.colors[slot];
                (id, format!("#{r:02x}{g:02x}{b:02x}"))
            })
            .collect()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Preserve any menu handler installed after ours.
        if let Some(current) = MenuEvent::set_event_handler(None) {
            let restore = if Arc::ptr_eq(&current, &self.menu_handler) {
                self.previous_menu_handler.take()
            } else {
                Some(current)
            };
            MenuEvent::set_event_handler(restore);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(index: u128) -> Transfer<'static> {
        Transfer {
            id: Uuid::from_u128(index),
            name: "project.zip",
            status: "downloading",
            done: 13,
            total: Some(20),
            speed: 2 * 1024 * 1024,
        }
    }

    #[test]
    fn percent_is_rounded_and_handles_unknown_or_large_sizes() {
        let mut j = job(1);
        assert_eq!(j.percent(), Some(65));
        assert!(j.tooltip().starts_with(crate::APP_NAME));
        assert!(idle_tip().starts_with(crate::APP_NAME));
        assert!(j.tooltip().contains("65% · 2.0 MB/s\nproject.zip"));
        j.status = "finishing";
        assert!(j.tooltip().contains("65% · Finishing"));
        j.total = Some(u64::MAX);
        j.done = u64::MAX - 1;
        assert_eq!(j.percent(), Some(99));
        j.done += 1;
        assert_eq!(j.percent(), Some(100));
        for size in [None, Some(0)] {
            j.total = size;
            assert_eq!(j.percent(), None);
            assert!(!j.tooltip().contains('%'));
        }
    }

    #[test]
    fn active_file_colors_survive_reorder_and_neighbor_completion() {
        let a = assign(&[], &[job(1), job(2), job(3)]);
        assert_eq!(a, assign(&a, &[job(3), job(1), job(2)]));
        let b = assign(&a, &[job(2), job(4), job(3)]);
        assert_eq!(b[0], a[1]);
        assert_eq!(b[1], a[2]);
        assert_eq!(b[2].1, a[0].1);
        let all = assign(&b, &(1..=12).map(job).collect::<Vec<_>>());
        assert_eq!(
            all.iter()
                .map(|j| j.1)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            12
        );
        assert!(assign(&all, &[]).is_empty());
    }

    #[test]
    fn tooltip_fits_the_shell_and_keeps_unicode_and_extension() {
        let file = format!("🚕{}-🎥.mp4", "界🐟".repeat(65));
        let tip = Transfer {
            name: &file,
            ..job(2)
        }
        .tooltip();
        assert!(tip.encode_utf16().count() <= 127);
        assert!(tip.contains("\n🚕") && tip.contains('…') && tip.ends_with("-🎥.mp4"));
    }
}
