//! Mini mode reuses the desktop window and its WebView. Only the main thread
//! changes the native window. Neither placement is persisted in the queue.
use serde_json::json;
#[cfg(windows)]
use tao::platform::windows::{MonitorHandleExtWindows, WindowExtWindows};
use tao::{
    dpi::{LogicalPosition, LogicalSize, LogicalUnit, PhysicalPosition, PhysicalSize},
    monitor::MonitorHandle,
    window::{Window, WindowSizeConstraints},
};
#[cfg(windows)]
use windows_sys::Win32::{
    Graphics::Gdi::{GetMonitorInfoW, MONITORINFO},
    UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT},
};
use wry::WebView;

pub(super) const FULL_MIN: LogicalSize<f64> = LogicalSize::new(820., 560.);
const COMPACT: LogicalSize<f64> = LogicalSize::new(376., 116.);

#[derive(Default)]
pub(super) struct Mini {
    full: Option<Full>,
    last_mini: Option<Placement>,
}

struct Full {
    position: Option<Placement>,
    size: LogicalSize<f64>,
    maximized: bool,
    resizable: bool,
    maximizable: bool,
    topmost: bool,
}

/// A client origin relative to the monitor's usable area. A monitor may move
/// to the other side of the primary display or change DPI while Rill is small.
struct Placement {
    display: String,
    offset: LogicalPosition<f64>,
}

struct WorkArea {
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
}

impl WorkArea {
    fn of(monitor: &MonitorHandle) -> Self {
        #[cfg(windows)]
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: Tao supplies the HMONITOR. info is writable for this call
        // and declares its exact size. A just-unplugged display can fail.
        #[cfg(windows)]
        let (origin, size) = if unsafe { GetMonitorInfoW(monitor.hmonitor() as _, &mut info) } != 0
        {
            let rect = info.rcWork;
            (
                PhysicalPosition::new(rect.left, rect.top),
                PhysicalSize::new(
                    (rect.right - rect.left) as u32,
                    (rect.bottom - rect.top) as u32,
                ),
            )
        } else {
            (monitor.position(), monitor.size())
        };
        #[cfg(target_os = "linux")]
        let (origin, size) = {
            use gtk::gdk::prelude::MonitorExt;
            use tao::platform::unix::MonitorHandleExtUnix;
            let rect = monitor.gdk_monitor().workarea();
            let scale = monitor.scale_factor();
            (
                LogicalPosition::new(rect.x(), rect.y()).to_physical(scale),
                LogicalSize::new(rect.width(), rect.height()).to_physical(scale),
            )
        };
        #[cfg(target_os = "macos")]
        let (origin, size) = {
            use objc2::rc::Retained;
            use objc2_app_kit::NSScreen;
            use tao::platform::macos::MonitorHandleExtMacOS;
            let screen = monitor.ns_screen().and_then(|raw| {
                // SAFETY: Tao's ns_screen returns a retained NSScreen via
                // Retained::into_raw on this same main thread.
                unsafe { Retained::<NSScreen>::from_raw(raw.cast()) }
            });
            if let Some(screen) = screen {
                let frame = screen.frame();
                let work = screen.visibleFrame();
                let scale = monitor.scale_factor();
                // Cocoa uses a bottom-left origin. Convert the visible frame
                // offsets back to Tao's top-left display coordinates.
                let mut origin = monitor.position();
                origin.x += ((work.origin.x - frame.origin.x) * scale).round() as i32;
                let top = frame.origin.y + frame.size.height - work.origin.y - work.size.height;
                origin.y += (top * scale).round() as i32;
                let size = LogicalSize::new(work.size.width, work.size.height).to_physical(scale);
                (origin, size)
            } else {
                (monitor.position(), monitor.size())
            }
        };
        Self {
            origin,
            size,
            scale: monitor.scale_factor(),
        }
    }

    fn fit(&self, size: LogicalSize<f64>) -> LogicalSize<f64> {
        let available = self.size.to_logical::<f64>(self.scale);
        LogicalSize::new(
            size.width.min(available.width).max(FULL_MIN.width),
            size.height.min(available.height).max(FULL_MIN.height),
        )
    }

    fn position(
        &self,
        size: LogicalSize<f64>,
        offset: Option<LogicalPosition<f64>>,
        compact: bool,
    ) -> PhysicalPosition<i32> {
        let size = size.to_physical::<u32>(self.scale);
        let x = self.size.width.saturating_sub(size.width) as i32;
        let y = self.size.height.saturating_sub(size.height) as i32;
        let margin = (20. * self.scale).round() as i32;
        let target = match offset {
            Some(saved) => saved.to_physical(self.scale),
            None if compact => PhysicalPosition::new(x - margin, y - margin),
            None => PhysicalPosition::new(x / 2, y / 2),
        };
        PhysicalPosition::new(
            self.origin.x + target.x.clamp(0, x),
            self.origin.y + target.y.clamp(0, y),
        )
    }
}

fn remember(window: &Window) -> Option<Placement> {
    let monitor = window.current_monitor()?;
    let work = WorkArea::of(&monitor);
    let pos = window.inner_position().ok()?;
    let offset = PhysicalPosition::new(pos.x - work.origin.x, pos.y - work.origin.y);
    Some(Placement {
        display: monitor.name()?,
        offset: offset.to_logical(work.scale),
    })
}

fn move_client(window: &Window, mut target: PhysicalPosition<i32>) {
    // An undecorated Tao window can still have invisible DWM borders.
    if let (Ok(outer), Ok(inner)) = (window.outer_position(), window.inner_position()) {
        target.x -= inner.x - outer.x;
        target.y -= inner.y - outer.y;
    }
    window.set_outer_position(target);
}

fn place(window: &Window, saved: Option<&Placement>, mut size: LogicalSize<f64>, compact: bool) {
    let previous = saved.and_then(|s| {
        window
            .available_monitors()
            .find(|m| m.name().as_ref() == Some(&s.display))
    });
    let offset = previous.as_ref().and(saved).map(|s| s.offset);
    let work = previous
        .or_else(|| window.current_monitor())
        .map(|m| WorkArea::of(&m));
    if !compact && let Some(area) = &work {
        size = area.fit(size);
    }
    let position = work.map(|w| w.position(size, offset, compact));
    // Cross monitors while small. Windows then resolves the logical size
    // and the invisible frame using the destination DPI.
    if !compact && let Some(pos) = position {
        move_client(window, pos);
    }
    let min = if compact { COMPACT } else { FULL_MIN };
    let width = LogicalUnit(min.width).into();
    let height = LogicalUnit(min.height).into();
    window.set_inner_size_constraints(WindowSizeConstraints::new(
        Some(width),
        Some(height),
        compact.then_some(width),
        compact.then_some(height),
    ));
    window.set_inner_size(size);
    if let Some(pos) = position {
        move_client(window, pos);
        if window.inner_size() != size.to_physical::<u32>(window.scale_factor()) {
            window.set_inner_size(size);
            move_client(window, pos);
        }
    }
}

impl Mini {
    pub(super) fn active(&self) -> bool {
        self.full.is_some()
    }

    pub(super) fn set(&mut self, window: &Window, view: Option<&WebView>, enabled: bool) {
        if enabled == self.active() {
            return;
        }
        if window.is_minimized() {
            window.set_minimized(false);
        }
        if let Some(full) = self.full.take() {
            self.last_mini = remember(window);
            window.set_always_on_top(full.topmost);
            window.set_resizable(full.resizable);
            window.set_maximizable(full.maximizable);
            place(window, full.position.as_ref(), full.size, false);
            #[cfg(windows)]
            if full.maximized && !window.is_visible() {
                // On close to tray, Tao updates the hidden HWND's style
                // without a ShowWindow call. Read the new normal placement
                // first or Windows can cache the mini size for Restore.
                let mut normal = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                // SAFETY: the window outlives this synchronous query and
                // normal is a valid output buffer with its length set.
                unsafe { GetWindowPlacement(window.hwnd() as _, &mut normal) };
            }
            // Moving or resizing a Tao window clears its maximized flag.
            // Reapply it last so Windows also retains the normal rectangle.
            window.set_maximized(full.maximized);
        } else {
            let maximized = window.is_maximized();
            if maximized {
                window.set_maximized(false);
            }
            self.full = Some(Full {
                position: remember(window),
                size: window.inner_size().to_logical(window.scale_factor()),
                maximized,
                resizable: window.is_resizable(),
                maximizable: window.is_maximizable(),
                topmost: window.is_always_on_top(),
            });
            window.set_maximizable(false);
            // GTK freezes a non-resizable window at its current allocation.
            // Equal min/max hints constrain the mini window while still
            // allowing the programmatic resize to take effect.
            #[cfg(not(target_os = "linux"))]
            window.set_resizable(false);
            place(window, self.last_mini.as_ref(), COMPACT, true);
            window.set_always_on_top(true);
        }
        super::send(view, "mini", json!(enabled));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_tracks_work_area_and_dpi() {
        let left = WorkArea {
            origin: PhysicalPosition::new(-2560, -300),
            size: PhysicalSize::new(2560, 1400),
            scale: 1.5,
        };
        assert_eq!(
            left.position(COMPACT, None, true),
            PhysicalPosition::new(-594, 896)
        );
        let offset = Some(LogicalPosition::new(210., 88.));
        assert_eq!(
            left.position(FULL_MIN, offset, false),
            PhysicalPosition::new(-2245, -168)
        );
        let moved = WorkArea {
            origin: PhysicalPosition::new(1920, 40),
            size: PhysicalSize::new(1920, 1040),
            scale: 1.25,
        };
        assert_eq!(
            moved.position(FULL_MIN, offset, false),
            PhysicalPosition::new(2183, 150)
        );
    }

    #[test]
    fn changed_display_keeps_controls_reachable() {
        let work = WorkArea {
            origin: PhysicalPosition::new(0, 30),
            size: PhysicalSize::new(1344, 900),
            scale: 1.5,
        };
        let size = work.fit(LogicalSize::new(1700., 1120.));
        assert_eq!(size, LogicalSize::new(896., 600.));
        let stale = Some(LogicalPosition::new(2000., -200.));
        assert_eq!(
            work.position(COMPACT, stale, true),
            PhysicalPosition::new(780, 30)
        );
        assert_eq!(work.position(size, stale, false), work.origin);
        let tiny = WorkArea { scale: 2., ..work };
        assert_eq!(tiny.fit(size), FULL_MIN);
        assert_eq!(tiny.position(FULL_MIN, None, false), tiny.origin);
    }
}
