use anyhow::{Context, Result, bail, ensure};
use rill::{
    checksum,
    engine::{Action, Command, Completion, Service},
    extension_dir, inbox,
    instance::Instance,
    links,
    media::Tools,
    model::{Job, Status, ThemeColors},
    protocol, registration, shell, storage, tray,
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[cfg(windows)]
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::{
    dpi::{LogicalSize, PhysicalPosition},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{
        Icon, ProgressBarState, ProgressState, ResizeDirection, Theme, Window, WindowBuilder,
    },
};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;
#[cfg(windows)]
use wry::{MemoryUsageLevel, WebViewBuilderExtWindows, WebViewExtWindows};
use wry::{WebContext, WebView, WebViewBuilder, http::Response};

mod dialogs;
mod mini;
#[cfg(debug_assertions)]
mod smoke;
#[cfg(windows)]
mod video_drag;
#[cfg(debug_assertions)]
pub(crate) use smoke::check_test_dir;

const APP: &str = "rill://localhost/";
const BASE: &str = "http://rill.localhost/";

fn asset(path: &str) -> Response<Cow<'static, [u8]>> {
    let (mime, body): (&str, &[u8]) = match path {
        "/" | "/index.html" => ("text/html", include_bytes!("../ui/index.html")),
        "/app.css" => ("text/css", include_bytes!("../ui/app.css")),
        "/add.css" => ("text/css", include_bytes!("../ui/add.css")),
        "/routing.css" => ("text/css", include_bytes!("../ui/routing.css")),
        "/stats.css" => ("text/css", include_bytes!("../ui/stats.css")),
        "/mini.css" => ("text/css", include_bytes!("../ui/mini.css")),
        "/labs.css" => ("text/css", include_bytes!("../ui/labs.css")),
        "/labs.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/labs.js")),
        ),
        "/lan.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/lan.js")),
        ),
        "/recipes.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/recipes.js")),
        ),
        "/icons.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/icons.js")),
        ),
        "/files.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/files.js")),
        ),
        "/overview.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/overview.js")),
        ),
        "/format.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/format.js")),
        ),
        "/graph.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/graph.js")),
        ),
        "/themes.js" => ("text/javascript", include_bytes!(env!("RILL_THEMES"))),
        "/filter.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/filter.js")),
        ),
        "/routes.js" => ("text/javascript", include_bytes!("../extension/routes.js")),
        "/picker.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/picker.js")),
        ),
        "/batch.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/batch.js")),
        ),
        "/routing.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/routing.js")),
        ),
        "/stats.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/stats.js")),
        ),
        "/updates.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/updates.js")),
        ),
        "/mini.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/mini.js")),
        ),
        "/app.js" => (
            "text/javascript",
            include_bytes!(concat!(env!("RILL_DESKTOP_UI"), "/app.js")),
        ),
        "/rill.svg" => ("image/svg+xml", include_bytes!("../assets/rill.svg")),
        _ => {
            return Response::builder()
                .status(404)
                .body(Cow::Borrowed(&[][..]))
                .unwrap();
        }
    };
    Response::builder().header("Content-Type",format!("{mime}; charset=utf-8"))
        .header("Content-Security-Policy","default-src 'none'; img-src 'self'; media-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'")
        .header("X-Content-Type-Options","nosniff").header("Cache-Control","no-store")
        .body(Cow::Borrowed(body)).unwrap()
}

#[cfg(target_os = "linux")]
fn clipboard() -> gtk::Clipboard {
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD)
}

fn prepare_browser(edge: bool) -> Result<()> {
    let folder = extension_dir()?;
    if !registration::enabled() {
        registration::set_enabled(true)?;
    }
    let url = if edge {
        "edge://extensions"
    } else {
        "chrome://extensions"
    };
    copy_text(url)?;
    shell::reveal_folder(&folder)
}

fn copy_text(text: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        // GTK owns the selection on both X11 and Wayland until another
        // application replaces it. Keep every access on Tao's GTK thread.
        if gtk::is_initialized_main_thread() {
            clipboard().set_text(text);
            clipboard().store();
        } else {
            let text = text.to_owned();
            gtk::glib::idle_add_once(move || clipboard().set_text(&text));
        }
    }
    #[cfg(not(target_os = "linux"))]
    arboard::Clipboard::new()?.set_text(text.to_owned())?;
    Ok(())
}

/// Works even when an earlier copy of Rill owns the running queue.
pub fn setup_chrome() -> Result<()> {
    if dialogs::message(
        "Set up Rill for Chrome",
        "Rill will enable the browser bridge, copy chrome://extensions and show the extension folder.\n\n1. Paste the address into Chrome and press Enter.\n2. Turn on Developer mode and drag the extension folder onto the page.\n\nYou can also use Load unpacked and select the same folder.",
        dialogs::Message::Confirm,
    ) {
        prepare_browser(false)?;
    }
    Ok(())
}
fn integration() -> Value {
    if cfg!(rill_labs_preview) {
        return json!({"media":Tools::find().is_some()});
    }
    // The WebView is recreated when Rill returns from the tray. Show the
    // installer's optional setup panel only once for this desktop process.
    static WELCOME_SHOWN: AtomicBool = AtomicBool::new(false);
    let welcome = std::env::args().nth(1).as_deref() == Some("--welcome")
        && !WELCOME_SHOWN.swap(true, Ordering::Relaxed);
    let enabled = registration::enabled();
    let connected = enabled && rill::app_dir().is_ok_and(|p| p.join("browser-contact").is_file());
    json!({"native":enabled,"connected":connected,"protocol":protocol::enabled(),"extension":extension_dir().ok(),
        "welcome":welcome,"store":registration::store_page().is_some(),
        "media":Tools::find().is_some(),"id":registration::EXTENSION_ID})
}

fn string<'a>(arg: &'a Value, field: &str) -> Result<&'a str> {
    arg[field]
        .as_str()
        .with_context(|| format!("Missing {field}"))
}
async fn handle(service: Service, arg: Value, owner: isize) -> Result<Value> {
    match string(&arg, "cmd")? {
        "integration" | "install_extension" | "setup_browser" | "check_updates"
            if cfg!(rill_labs_preview) =>
        {
            bail!("Use the installed version of Rill for browser integration and updates.")
        }
        "check_updates" => return rill::update::check().await,
        "changelog" => return Ok(json!(rill::update::CHANGELOG)),
        "lan" => return rill::lan::command(arg).await,
        "network_interfaces" => {
            return tokio::task::spawn_blocking(|| {
                Ok(json!({"addresses":rill::transport::interfaces(), "h3":cfg!(feature="http3")}))
            })
            .await?;
        }
        "recipes" | "save_recipe" | "delete_recipe" => {
            return tokio::task::spawn_blocking(move || {
                let dir = rill::app_dir()?;
                let recipes = match string(&arg, "cmd")? {
                    "save_recipe" => {
                        rill::recipes::save(&dir, serde_json::from_value(arg["recipe"].clone())?)?
                    }
                    "delete_recipe" => rill::recipes::delete(
                        &dir,
                        serde_json::from_value(arg["recipe_id"].clone())?,
                    )?,
                    _ => rill::recipes::list(&dir)?,
                };
                Ok(json!(recipes))
            })
            .await?;
        }
        "snapshot" | "settings" | "action" | "add" | "temporary_limit" | "file_limit"
        | "deadline" | "run_recipe" => {
            return service.call(serde_json::from_value(arg)?).await;
        }
        "check_files" => {
            return rill::preflight::check_files(serde_json::from_value(arg["urls"].clone())?)
                .await;
        }
        "folder_space" => {
            let folder = PathBuf::from(string(&arg, "folder")?);
            return tokio::task::spawn_blocking(move || {
                rill::destination::validate(&folder)?;
                Ok(json!(rill::destination::free_space(&folder)))
            })
            .await?;
        }
        "open_source" => {
            ensure!(
                arg["confirmed"] == true,
                "Confirm before opening the source page"
            );
            let id = serde_json::from_value(arg["job"].clone())?;
            let job: Job = serde_json::from_value(service.call(Command::Target { id }).await?)?;
            tokio::task::spawn_blocking(move || shell::open_source_page(&job)).await??;
        }
        "preview_magnet" => return rill::torrent::preview_magnet(string(&arg, "url")?).await,
        "cancel_magnet_preview" => rill::torrent::cancel_magnet_preview(),
        "renew_link" => {
            return service
                .renew_link(
                    serde_json::from_value(arg["job"].clone())?,
                    string(&arg, "url")?,
                )
                .await;
        }
        "inspect_zip" => {
            let url = links::normalize(string(&arg, "url")?)?;
            return Ok(serde_json::to_value(service.inspect_zip(&url).await?)?);
        }
        "playlist" => {
            let url = links::normalize(string(&arg, "url")?)?;
            return Ok(serde_json::to_value(
                Tools::required()?.playlist(&url).await?,
            )?);
        }
        "inspect" => {
            let url = links::normalize(string(&arg, "url")?)?;
            return Ok(serde_json::to_value(
                Tools::required()?.inspect(&url).await?,
            )?);
        }
        "integrations" => return Ok(tokio::task::spawn_blocking(integration).await?),
        "integration" => {
            let enabled = arg["enabled"].as_bool().context("Missing preference")?;
            let change = match string(&arg, "kind")? {
                "native" => registration::set_enabled,
                "protocol" => protocol::set_enabled,
                _ => bail!("Unknown browser integration"),
            };
            return tokio::task::spawn_blocking(move || {
                change(enabled)?;
                Ok(integration())
            })
            .await?;
        }
        #[cfg(target_os = "linux")]
        "open_release" => {
            tokio::task::spawn_blocking(shell::open_release).await??;
        }
        "install_extension" => {
            ensure!(
                registration::store_page().is_some(),
                "The Chrome Web Store item is not configured."
            );
            return tokio::task::spawn_blocking(|| {
                if !registration::enabled() {
                    registration::set_enabled(true)?;
                }
                shell::open_store()?;
                Ok(integration())
            })
            .await?;
        }
        "setup_browser" => {
            let edge = arg["edge"] == true;
            tokio::task::spawn_blocking(move || prepare_browser(edge)).await??;
        }
        "open_downloads" => {
            let state = service.call(Command::Snapshot).await?;
            let path = PathBuf::from(string(&state["settings"], "folder")?);
            tokio::task::spawn_blocking(move || {
                rill::destination::validate(&path)?;
                fs::create_dir_all(&path)?;
                shell::open_folder(&path)
            })
            .await??;
        }
        "read_torrent" => {
            let id = serde_json::from_value(arg["job"].clone())?;
            let job: Job = serde_json::from_value(service.call(Command::Target { id }).await?)?;
            ensure!(
                job.status == Status::Completed,
                "Wait for the torrent file to finish downloading"
            );
            return tokio::task::spawn_blocking(move || rill::torrent::preview(&job.path()))
                .await?;
        }
        #[cfg(not(target_os = "linux"))]
        "paste" => {
            return Ok(json!(
                arboard::Clipboard::new()?
                    .get_text()
                    .context("Copy a link first")?
            ));
        }
        "copy" => copy_text(string(&arg, "text")?)?,
        "open_app" | "open" | "reveal" | "verify" => {
            let id = serde_json::from_value(arg["job"].clone())?;
            let job: Job = serde_json::from_value(service.call(Command::Target { id }).await?)?;
            let path = job.path();
            match string(&arg, "cmd")? {
                "reveal" => {
                    tokio::task::spawn_blocking(move || {
                        if job.status == Status::Completed
                            && job.torrent.as_ref().is_some_and(|t| t.multi)
                            && path.is_dir()
                        {
                            shell::open_folder(&path)
                        } else if job.status == Status::Completed && path.is_file() {
                            shell::reveal(&path)
                        } else {
                            shell::open_folder(&job.folder)
                        }
                    })
                    .await??
                }
                _ if job.status != Status::Completed => bail!("The download is not finished"),
                "verify" => return Ok(json!(checksum::sha256(&path).await?)),
                "open_app" => {
                    let app = shell::open_app(path).await?;
                    return Ok(json!({"mpcHc": app == shell::DownloadApp::MpcHc}));
                }
                "open" => {
                    ensure!(arg["confirmed"] == true, "Confirm before opening the file");
                    let app = if arg["choose"] == true {
                        shell::DownloadApp::Choose
                    } else if arg["mpcHc"] == true {
                        shell::DownloadApp::MpcHc
                    } else {
                        shell::DownloadApp::Default
                    };
                    if let Err(error) = shell::open_file(path, owner, app).await {
                        if error.is::<shell::MissingHandler>() {
                            return Ok(json!({"missingHandler":true}));
                        }
                        return Err(error);
                    }
                }
                _ => unreachable!(),
            }
        }
        _ => bail!("Unknown command"),
    }
    Ok(Value::Null)
}

enum Ui {
    #[cfg(debug_assertions)]
    SmokeTimeout,
    Request(Value),
    Update(Value),
    UpdateProgress(u64, u64),
    Prepared(u64, Result<Box<rill::update::Staged>>),
    Installed(u64, Result<Value>),
    Completion(Completion),
    #[cfg(windows)]
    DragVideo(u64, Result<PathBuf>),
    Reply(u64, Result<Value>),
    New(Option<inbox::Open>),
    Torrent(Result<Value>),
    Tray(tray::Action),
    CloseDecision(bool),
    Exit(Result<Value>),
}
fn send(web: Option<&WebView>, name: &str, value: Value) {
    let Some(web) = web else { return };
    let _ = web.evaluate_script(&format!("window.rill?.{name}({value})"));
}
fn report(web: Option<&WebView>, result: Result<Value>, id: u64) {
    let data = match result {
        Ok(value) => json!({"id":id,"value":value}),
        Err(e) => json!({"id":id,"error":format!("{e:#}")}),
    };
    send(web, "reply", data);
}

fn monitor(
    rt: &Runtime,
    app: Service,
    owner: Arc<Instance>,
    root: PathBuf,
    proxy: EventLoopProxy<Ui>,
    rendering: Arc<AtomicBool>,
) {
    let mut completions = app.completions();
    let notify = proxy.clone();
    rt.spawn(async move {
        loop {
            match completions.recv().await {
                Ok(result) => {
                    if notify.send_event(Ui::Completion(result)).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    rt.spawn(async move {
        let mut revision = 0;
        let mut last_visible = false;
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut idle = 0;
        loop {
            tick.tick().await;
            if owner.is_closing() {
                break;
            }
            if let Ok(messages) = owner.take() {
                for entry in messages {
                    let url = entry.and_then(|s| {
                        if let Some(path) = s.strip_prefix("torrent-file:") {
                            rill::torrent::launch_file(path).ok()
                        } else {
                            rill::torrent::confirmation(&s).ok()
                        }
                    });
                    let _ = proxy.send_event(Ui::New(url.map(inbox::Open::Link)));
                    idle = 0;
                }
            }
            let _ = inbox::drain(&root, &app, |url| {
                // Captured files already appear in the next snapshot. A queued
                // file must not steal focus or reset filters and selections.
                if url.is_some() {
                    let _ = proxy.send_event(Ui::New(url));
                }
                idle = 0;
            })
            .await;
            let visible = rendering.load(Ordering::Relaxed);
            if visible != last_visible {
                revision = 0; // A returning WebView always gets a complete snapshot.
                last_visible = visible;
                idle = 0;
            }
            if idle > 0 {
                idle -= 1;
                continue;
            }
            let command = if visible {
                Command::Poll { revision }
            } else {
                Command::Activity { revision }
            };
            let Ok(state) = app.call(command).await else {
                break;
            };
            if state.is_null() {
                idle = 2;
                continue;
            }
            revision = state["revision"].as_u64().unwrap_or_default();
            if !state
                .get("updates")
                .unwrap_or(&state["jobs"])
                .as_array()
                .is_some_and(|v| v.iter().any(active))
            {
                idle = 2;
            }
            if proxy.send_event(Ui::Update(state)).is_err() {
                break;
            }
        }
    });
}
fn active(job: &Value) -> bool {
    matches!(
        job["status"].as_str(),
        Some("connecting" | "downloading" | "verifying" | "retrying" | "pausing")
    )
}

fn window_icon(window: &Window, theme: ThemeColors) -> Result<()> {
    let icon = Icon::from_rgba(tray::icon_pixels(theme), 64, 64)?;
    window.set_window_icon(Some(icon.clone()));
    #[cfg(windows)]
    window.set_taskbar_icon(Some(icon));
    Ok(())
}

fn preview_colors(request: &Value) -> Option<ThemeColors> {
    ThemeColors::from_hex(
        request["base"].as_str()?,
        request["accent"].as_str()?,
        request["ink"].as_str()?,
    )
}

fn update_native(window: &Window, tray: Option<&mut tray::Tray>, state: &mut Value) -> bool {
    let mut busy = false;
    let mut total = 0u128;
    let mut done = 0u128;
    let mut transfers = Vec::new();
    let mut count = 0;
    for job in state
        .get("updates")
        .unwrap_or(&state["jobs"])
        .as_array()
        .into_iter()
        .flatten()
    {
        if active(job) {
            busy |= matches!(
                job["status"].as_str(),
                Some("connecting" | "downloading" | "verifying")
            );
            count += 1;
            if tray.is_some()
                && let Some(id) = job["id"].as_str().and_then(|id| id.parse().ok())
            {
                transfers.push(tray::Transfer {
                    id,
                    name: job["name"].as_str().unwrap_or("Download"),
                    status: match job["status"].as_str() {
                        Some("verifying")
                            if !job["checking_hash"].as_bool().unwrap_or_else(|| {
                                job["expected"].is_string() && job["note"].is_null()
                            }) =>
                        {
                            "finishing"
                        }
                        status => status.unwrap_or_default(),
                    },
                    done: job["done"].as_u64().unwrap_or(0),
                    total: job["total"].as_u64(),
                    speed: job["speed"].as_u64().unwrap_or(0),
                });
            }
            if let Some(bytes) = job["total"].as_u64() {
                total += u128::from(bytes);
                done += u128::from(job["done"].as_u64().unwrap_or(0).min(bytes));
            }
        }
    }
    let progress = if count == 0 {
        ProgressState::None
    } else if total == 0 {
        ProgressState::Indeterminate
    } else {
        ProgressState::Normal
    };
    window.set_progress_bar(ProgressBarState {
        state: Some(progress),
        progress: Some(((100 * done) / total.max(1)) as u64),
        desktop_filename: cfg!(target_os = "linux").then(|| "app.rill.downloads.desktop".into()),
    });
    if let Some(tray) = tray {
        let changed = tray.update(&transfers);
        // These colors are for this window only. They never go to disk or
        // to the extension, which receives aggregate statistics only.
        if state.get("activity").is_none() && (changed || state.get("jobs").is_some()) {
            state["badges"] = json!(tray.colors());
        }
    }
    busy
}
fn reveal(window: &Window) {
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

#[cfg(not(target_os = "macos"))]
fn drag_window(window: &Window) {
    let _ = window.drag_window();
}

#[cfg(target_os = "macos")]
fn drag_window(window: &Window) {
    use objc2_app_kit::{NSEvent, NSEventType, NSWindow};
    use objc2_foundation::NSProcessInfo;
    use tao::platform::macos::WindowExtMacOS;
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return;
    }
    // SAFETY: Tao keeps the NSWindow alive for this synchronous call on
    // the AppKit thread. Its borrowed pointer does not escape this function.
    let native = unsafe { &*window.ns_window().cast::<NSWindow>() };
    let down = native.currentEvent().filter(|event| {
        event.r#type() == NSEventType::LeftMouseDown
            && event.windowNumber() == native.windowNumber()
    });
    // WKWebView sends IPC asynchronously. If AppKit has already cleared the
    // original mouse-down, start a drag at the pointer's current position.
    let event = down.or_else(|| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDown,
            native.mouseLocationOutsideOfEventStream(),
            NSEvent::modifierFlags_class(),
            NSProcessInfo::processInfo().systemUptime(),
            native.windowNumber(),
            None, 0, 1, 1.0,
        )
    });
    if let Some(event) = event {
        native.performWindowDragWithEvent(&event);
    }
}

fn resize(s: &str) -> Option<ResizeDirection> {
    use ResizeDirection::*;
    Some(match s {
        "n" => North,
        "nw" => NorthWest,
        "ne" => NorthEast,
        "w" => West,
        "e" => East,
        "s" => South,
        "sw" => SouthWest,
        "se" => SouthEast,
        _ => return None,
    })
}
fn build_view(
    window: &Window,
    root: &Path,
    proxy: &EventLoopProxy<Ui>,
    hidden: bool,
    color: (u8, u8, u8, u8),
    player: crate::playback::Player,
) -> Result<(WebView, WebContext)> {
    let mut context = WebContext::new(Some(root.join("WebView")));
    let forward = proxy.clone();
    #[cfg(windows)]
    let flags = String::from("--disable-features=msWebOOUI,msPdfOOUI");
    #[cfg(all(windows, debug_assertions))]
    let flags = if let (Some(_), Ok(port)) = (
        std::env::var_os("RILL_TEST_BACKGROUND"),
        std::env::var("RILL_TEST_PORT")
            .unwrap_or_default()
            .parse::<u16>(),
    ) {
        format!("{flags} --remote-debugging-port={port} --remote-debugging-address=127.0.0.1")
    } else {
        flags
    };
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_focused(!hidden)
        .with_initialization_script(format!(
            "window.rillPlatform = '{}'; window.rillPreview = {}; window.rillInstalledLabs = {};",
            std::env::consts::OS,
            cfg!(rill_labs_preview),
            option_env!("RILL_LABS_PREVIEW") == Some("installed")
        ))
        .with_asynchronous_custom_protocol("rill".into(), move |_, request, responder| {
            if request.uri().path().starts_with("/play/") {
                player.serve(request, responder);
            } else {
                responder.respond(asset(request.uri().path()));
            }
        })
        .with_url(APP)
        .with_ipc_handler(move |req| {
            if (req.uri() == APP || req.uri() == BASE)
                && req.body().len() <= 18 * 1024 * 1024
                && let Ok(msg) = serde_json::from_str::<Value>(req.body())
            {
                let _ = forward.send_event(Ui::Request(msg));
            }
        })
        .with_navigation_handler(|url| matches!(url.as_str(), APP | BASE | "about:blank"))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_background_color(color)
        .with_devtools(cfg!(debug_assertions));
    #[cfg(debug_assertions)]
    let builder = if smoke::enabled() {
        builder
            .with_initialization_script(include_str!("desktop/smoke.js"))
            .with_on_page_load_handler(|event, url| {
                let done = matches!(event, wry::PageLoadEvent::Finished);
                let local = matches!(url.as_str(), APP | BASE);
                eprintln!("Desktop page load (finished={done}, local={local})");
            })
    } else {
        builder
    };
    #[cfg(windows)]
    let web = builder
        .with_additional_browser_args(flags)
        .with_browser_accelerator_keys(false)
        .with_default_context_menus(false)
        .build(window)
        .context("Rill needs Microsoft Edge WebView2 Runtime")?;
    #[cfg(target_os = "linux")]
    let web = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        // Embedding in Tao's GTK container works under both X11 and Wayland.
        let container = window.default_vbox().context("Missing desktop container")?;
        builder
            .build_gtk(container)
            .context("Cannot start WebKitGTK")?
    };
    #[cfg(target_os = "macos")]
    let web = builder.build(window).context("Cannot start WebKit")?;
    Ok((web, context))
}

pub fn run(
    root: PathBuf,
    owner: Instance,
    link: Option<String>,
    background: bool,
    mut updated: Option<uuid::Uuid>,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(6)
        .enable_all()
        .build()?;
    let hidden = cfg!(debug_assertions) && std::env::var_os("RILL_TEST_BACKGROUND").is_some();
    let (service, settings) = {
        let _guard = runtime.enter();
        match Service::start_with_settings(root.clone()) {
            Ok(service) => service,
            Err(e) if !hidden && !background && e.is::<storage::Unreadable>() => {
                if !dialogs::message(
                    "Recover the Rill queue",
                    &format!(
                        "Rill cannot read the download queue or its backup. If you changed accounts, try the original account first.\n\nKeep the old queue files under {} and start a new queue? Your downloads will stay on disk. Recovery copies keep their original format and may contain private links from older versions. Choose No to close Rill without changes.",
                        root.display()
                    ),
                    dialogs::Message::Recover,
                ) {
                    return Ok(());
                }
                storage::archive_unreadable_queue(&root)?;
                Service::start_with_settings(root.clone())?
            }
            Err(e) => return Err(e),
        }
    };
    let start_in_tray = background && settings.tray && !hidden;
    let rendering = Arc::new(AtomicBool::new(!start_in_tray));
    let mut theme = settings
        .theme_colors(false)
        .context("Invalid saved theme")?;
    let events = EventLoopBuilder::<Ui>::with_user_event().build();
    let proxy = events.create_proxy();
    #[cfg(debug_assertions)]
    let mut smoke_pending = smoke::enabled();
    #[cfg(debug_assertions)]
    if smoke_pending {
        eprintln!("Desktop event loop created");
        let timer = proxy.clone();
        runtime.spawn(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            let _ = timer.send_event(Ui::SmokeTimeout);
        });
    }
    // The event loop retains the queue lock through the last save, even if
    // the monitor exits as soon as the service stops taking commands.
    let owner = Arc::new(owner);
    // Drain Chrome's inbox while the WebView profile starts. The queue can
    // acknowledge durable handoffs without waiting for the first paint.
    monitor(
        &runtime,
        service.clone(),
        owner.clone(),
        root.clone(),
        proxy.clone(),
        rendering.clone(),
    );
    let mut builder = WindowBuilder::new()
        .with_focused(!hidden && !start_in_tray)
        .with_focusable(!hidden)
        .with_title(rill::APP_NAME)
        .with_decorations(false)
        .with_min_inner_size(mini::FULL_MIN)
        .with_background_color(theme.background())
        .with_visible(false);
    #[cfg(windows)]
    {
        builder = builder.with_undecorated_shadow(true);
    }
    let mut size = LogicalSize::new(1160., 750.);
    if let Some(monitor) = events.primary_monitor() {
        let scale = monitor.scale_factor();
        let available = monitor.size().to_logical::<f64>(scale);
        size.width = (available.width * 0.92).clamp(820., 1160.);
        size.height = (available.height * 0.86).clamp(560., 750.);
        let origin = monitor.position();
        builder = builder.with_position(PhysicalPosition::new(
            origin.x + ((available.width - size.width) * scale / 2.) as i32,
            origin.y + ((available.height - size.height) * scale * 0.42) as i32,
        ));
    }
    let window = builder.with_inner_size(size).build(&events)?;
    #[cfg(debug_assertions)]
    if smoke_pending {
        eprintln!("Desktop window created");
    }
    if settings.theme == "system" && window.theme() == Theme::Light {
        theme = settings
            .theme_colors(true)
            .context("Invalid system theme")?;
    }
    window_icon(&window, theme)?;
    let tray_proxy = proxy.clone();
    let mut tray = tray::Tray::new(theme, move |action| {
        let _ = tray_proxy.send_event(Ui::Tray(action));
    })
    .ok();
    // A browser capture can finish without ever creating a WebView process.
    // A missing tray must fall back to a visible, accessible window.
    let start_in_tray = start_in_tray && tray.is_some();
    let player = crate::playback::Player::new(runtime.handle().clone(), service.clone());
    let mut web = if start_in_tray {
        None
    } else {
        rendering.store(true, Ordering::Relaxed);
        Some(build_view(
            &window,
            &root,
            &proxy,
            hidden,
            theme.background(),
            player.clone(),
        )?)
    };
    let mut awake = rill::power::Awake::default();
    let mut prevent_sleep = settings.keep_awake;
    let mut reduced = false;
    let mut ready = false;
    let mut initialized = false;
    let mut state = Value::Null;
    let mut pending: Vec<_> = link.into_iter().map(inbox::Open::Link).collect();
    let mut pending_transfer = None;
    let mut quitting = false;
    let mut checking_close = false;
    let mut preparing: Option<CancellationToken> = None;
    let mut applying = false;
    #[cfg(windows)]
    let mut drag_pending = false;
    if !hidden && !start_in_tray {
        window.set_visible(true);
    }
    let mut mini = mini::Mini::default();
    #[cfg(debug_assertions)]
    if smoke_pending {
        eprintln!("Desktop WebView created");
    }
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        if !quitting && web.is_none()
            && matches!(&event, Event::UserEvent(Ui::Tray(tray::Action::Show(_)) | Ui::New(_))) {
            match build_view(&window, &root, &proxy, hidden, theme.background(), player.clone()) {
                Ok(view) => {
                    web = Some(view);
                    rendering.store(true, Ordering::Relaxed);
                }
                Err(error) => {
                    show_error(&error);
                    return;
                }
            }
        }
        let view = web.as_ref().map(|pair| &pair.0);
        let mut close = false;
        let mut quit = false;
        let mut new_theme = None;
        match event {
            #[cfg(target_os = "macos")]
            Event::Opened { urls } if !quitting => {
                for url in urls {
                    match crate::activation(url.as_str()) {
                        Ok(link) => {
                            let _ = proxy.send_event(Ui::New(Some(inbox::Open::Link(link))));
                        }
                        Err(error) => show_error(&error),
                    }
                }
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } if !quitting => {
                let _ = proxy.send_event(Ui::New(None));
            }
            #[cfg(debug_assertions)]
            Event::UserEvent(Ui::SmokeTimeout) if !quitting => {
                show_error(&anyhow::anyhow!("Desktop startup timed out (ready={ready}, initialized={initialized})"));
                quit = true;
            }
            // With a WebView, matchMedia handles this, including unsaved previews.
            Event::WindowEvent {
                event: WindowEvent::ThemeChanged(mode),
                ..
            } if view.is_none() && settings.theme == "system" => {
                new_theme = settings.theme_colors(mode == Theme::Light);
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => close = true,
            Event::WindowEvent {
                event: WindowEvent::Resized(_) | WindowEvent::Focused(true),
                ..
            } if ready => {
                send(view, "maximized", json!(window.is_maximized()));
            }
            Event::UserEvent(Ui::Tray(action)) => match action {
                tray::Action::Show(id) if !quitting => {
                    mini.set(&window, view, false);
                    reveal(&window);
                    pending_transfer = id;
                }
                tray::Action::Show(_) => {},
                tray::Action::Quit => quit = true,
                act => {
                    let app = service.clone();
                    let action = if act == tray::Action::ResumeAll {
                        Action::ResumeAll
                    } else {
                        Action::PauseAll
                    };
                    runtime.spawn(async move {
                        let _ = app
                            .call(Command::Action {
                                action,
                                ids: vec![],
                            })
                            .await;
                    });
                }
            },
            Event::UserEvent(Ui::New(link)) if !quitting => {
                if !hidden {
                    mini.set(&window, view, false);
                    reveal(&window);
                }
                if let Some(link) = link {
                    pending.push(link);
                } else if ready {
                    send(view, "show", Value::Null)
                }
            }
            Event::UserEvent(Ui::Torrent(result)) if !quitting => match result {
                Ok(data) => {
                    mini.set(&window, view, false);
                    send(view, "torrent", data);
                }
                Err(e) => send(view, "notice", json!(e.to_string())),
            },
            Event::UserEvent(Ui::Completion(summary)) if !quitting => {
                if !hidden && !window.is_focused() && (cfg!(unix) || tray.is_some()) {
                    #[cfg(windows)]
                    if let Some(tray) = tray.as_ref() {
                        tray.notify(summary.completed, summary.failed);
                    }
                    #[cfg(unix)]
                    tray::notify(summary.completed, summary.failed);
                } else if ready {
                    send(view, "completed", json!({"completed": summary.completed, "failed": summary.failed}));
                }
            }
            Event::UserEvent(Ui::Update(mut next)) => {
                let busy = update_native(&window, tray.as_mut(), &mut next);
                if let Some(enabled) = next["settings"]["keep_awake"].as_bool() {
                    prevent_sleep = enabled;
                }
                let failed = awake.error().is_some();
                awake.set(prevent_sleep && busy);
                if !failed && awake.error().is_some() && ready {
                    send(view, "notice", json!("Rill could not prevent sleep. Downloads will continue while the computer is awake."));
                }
                if next.get("activity").is_none() && rendering.load(Ordering::Relaxed) {
                    if ready {
                        initialized |= next.get("jobs").is_some();
                        send(view, "state", next);
                    } else if next.get("jobs").is_some() {
                        state = next;
                    }
                }
            }
            Event::UserEvent(Ui::Request(mut request)) if !quitting => {
                let id = request
                    .as_object_mut()
                    .and_then(|obj| obj.remove("id"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                match request["cmd"].as_str() {
                    #[cfg(debug_assertions)]
                    Some("test_desktop_error") if smoke::enabled() => {
                        let detail = request["error"].as_str().unwrap_or("Unknown script error");
                        show_error(&anyhow::anyhow!("Desktop script failed: {detail}"));
                        quit = true;
                    }
                    #[cfg(debug_assertions)]
                    Some("test_desktop_ready") if smoke::enabled() && ready && initialized && !smoke_pending => {
                        if let Err(error) = smoke::record(&root, &request) {
                            show_error(&error);
                        }
                        quit = true;
                    }
                    #[cfg(target_os = "linux")]
                    Some("paste") => {
                        let cb = proxy.clone();
                        clipboard().request_text(move |_, text| {
                            let result = text.map(|s| json!(s)).context("Copy a link first");
                            let _ = cb.send_event(Ui::Reply(id, result));
                        });
                    }
                    Some(cmd @ ("choose_folder" | "pick_torrent" | "import" | "pick_lan" | "pick_map" | "pick_original" | "pick_peer" | "create_map")) => {
                        let picker = match cmd {
                            "pick_lan" => dialogs::Pick::Lan,
                            "pick_map" => dialogs::Pick::Map,
                            "pick_original" => dialogs::Pick::Original,
                            "pick_peer" => dialogs::Pick::PeerMetadata,
                            "create_map" => dialogs::Pick::CreateMap,
                            "choose_folder" => dialogs::Pick::Folder,
                            "pick_torrent" => dialogs::Pick::Torrent,
                            _ => dialogs::Pick::Links,
                        };
                        let selection = picker.choose(&window, &request);
                        let cb = proxy.clone();
                        runtime.spawn(async move {
                            let path = selection.await;
                            let result = tokio::task::spawn_blocking(move || picker.read(path))
                                .await.unwrap_or_else(|err| Err(err.into()));
                            let _ = cb.send_event(Ui::Reply(id, result));
                        });
                    }
                    Some("install_update") => {
                        if cfg!(rill_labs_preview) {
                            return report(view, Err(anyhow::anyhow!("Update the installed version of Rill separately.")), id);
                        }
                        let Some(token) = request["token"].as_str().filter(|s| s.len() == 64 && request["confirmed"] == true) else {
                            return report(view, Err(anyhow::anyhow!("Review the release before installing")), id);
                        };
                        if applying || preparing.is_some() || checking_close {
                            return report(view, Err(anyhow::anyhow!("Rill is already updating or closing")), id);
                        }
                        let token = token.to_owned();
                        let cancel = CancellationToken::new();
                        preparing = Some(cancel.clone());
                        let app = service.clone();
                        let cb = proxy.clone();
                        runtime.spawn(async move {
                            let mut last = 0;
                            let result = tokio::select! {
                                _ = cancel.cancelled() => Err(anyhow::anyhow!("Update canceled")),
                                ready = async {
                                    app.call(Command::CheckUpdateIdle).await?;
                                    rill::update::prepare(&token, |done, total| {
                                        let percent = done * 100 / total;
                                        if last != percent {
                                            last = percent;
                                            let _ = cb.send_event(Ui::UpdateProgress(done, total));
                                        }
                                    }).await
                                } => ready,
                            };
                            let _ = cb.send_event(Ui::Prepared(id, result));
                        });
                    }
                    Some("cancel_update") => {
                        if let Some(cancel) = &preparing { cancel.cancel(); }
                    }
                    Some("ready") => {
                        #[cfg(debug_assertions)]
                        if smoke_pending {
                            eprintln!("Desktop IPC ready, cached snapshot={}", !state.is_null());
                        }
                        ready = true;
                        send(view, "mini", json!(mini.active()));
                        send(view, "tray", json!(tray.is_some()));
                        if let Some(id) = updated.take() {
                            // Retain the old files until this desktop is ready.
                            runtime.spawn_blocking(move || rill::update::finish(id));
                            send(view, "updated", json!(env!("CARGO_PKG_VERSION")));
                        }
                        if !state.is_null() {
                            initialized = true;
                            send(view, "state", state.take());
                        } else {
                            // A fast first load or WebView reload may have no
                            // cached state and no later queue revision to poll.
                            let app = service.clone();
                            let cb = proxy.clone();
                            runtime.spawn(async move {
                                if let Ok(snapshot) = app.call(Command::Snapshot).await {
                                    let _ = cb.send_event(Ui::Update(snapshot));
                                }
                            });
                        }
                        send(view, "maximized", json!(window.is_maximized()));
                    }
                    #[cfg(windows)]
                    Some("drag_video") => {
                        if drag_pending || applying || !video_drag::held(window.hwnd()) {
                            return report(view, Ok(Value::Null), id);
                        }
                        drag_pending = true;
                        let app = service.clone();
                        let cb = proxy.clone();
                        runtime.spawn(async move {
                            let result = video_drag::prepare(app, request["job"].take()).await;
                            let _ = cb.send_event(Ui::DragVideo(id, result));
                        });
                    }
                    Some("window") => match request["action"].as_str() {
                        Some("theme") => new_theme = preview_colors(&request),
                        Some("close") => close = true,
                        Some("quit") => quit = true,
                        Some("minimize") => window.set_minimized(true),
                        Some("mini") => {
                            if let Some(on) = request["enabled"].as_bool() {
                                mini.set(&window, view, on);
                            }
                        }
                        Some("maximize") if !mini.active() => window.set_maximized(!window.is_maximized()),
                        Some("drag") => drag_window(&window),
                        Some("resize") if !mini.active() => {
                            if !window.is_maximized()
                                && let Some(d) = request["edge"].as_str().and_then(resize)
                            {
                                let _ = window.drag_resize_window(d);
                            }
                        }
                        _ => {}
                    },
                    _ => {
                        let app = service.clone();
                        let cb = proxy.clone();
                        #[cfg(windows)]
                        let hwnd = window.hwnd();
                        #[cfg(unix)]
                        let hwnd = 0;
                        runtime.spawn(async move {
                            let reply = handle(app, request, hwnd).await;
                            let _ = cb.send_event(Ui::Reply(id, reply));
                        });
                    }
                }
            }
            #[cfg(windows)]
            Event::UserEvent(Ui::DragVideo(id, result)) => {
                // OLE owns the mouse until a drop or cancellation. Run on the
                // window thread, outside the WebView IPC callback.
                let result = result.and_then(|path| {
                    if !quitting && !applying && view.is_some() {
                        video_drag::start(window.hwnd(), &path)?;
                    }
                    Ok(Value::Null)
                });
                drag_pending = false;
                report(view, result, id);
            }
            Event::UserEvent(Ui::Reply(id, result)) => report(view, result, id),
            Event::UserEvent(Ui::UpdateProgress(done, total)) if !quitting => {
                send(view, "updateProgress", json!({"done":done, "total":total}));
            }
            Event::UserEvent(Ui::Prepared(id, result)) if !quitting => {
                let Some(cancel) = preparing.take() else { return };
                if cancel.is_cancelled() {
                    return report(view, Ok(json!({"canceled":true})), id);
                }
                let package = match result {
                    Ok(package) => package,
                    Err(e) => return report(view, Err(e), id),
                };
                applying = true;
                send(view, "updateProgress", json!({"installing":true}));
                let app = service.clone();
                let cb = proxy.clone();
                runtime.spawn(async move {
                    let result = app.call(Command::InstallUpdate(package)).await;
                    let _ = cb.send_event(Ui::Installed(id, result));
                });
            }
            Event::UserEvent(Ui::Installed(id, result)) => {
                applying = false;
                if result.is_ok() {
                    quitting = true;
                    owner.begin_shutdown();
                    let _ = proxy.send_event(Ui::Exit(result));
                } else {
                    report(view, result, id);
                }
            }
            Event::UserEvent(Ui::CloseDecision(keep_running)) => {
                checking_close = false;
                if keep_running {
                    window.set_visible(false);
                    mini.set(&window, view, false);
                } else {
                    quit = true;
                }
            }
            Event::UserEvent(Ui::Exit(result)) => {
                #[cfg(debug_assertions)]
                if smoke::enabled() {
                    eprintln!("Desktop shutdown complete");
                }
                if let Err(e) = result {
                    show_error(&e);
                }
                awake.set(false);
                drop(web.take());
                drop(tray.take());
                *flow = ControlFlow::Exit;
                return;
            }
            _ => {}
        }
        if let Some(next) = new_theme {
            if (theme.accent, theme.ink) != (next.accent, next.ink)
                && window_icon(&window, next).is_ok()
                && let Some(tray) = tray.as_mut()
            {
                tray.set_theme(next);
                if ready && theme.accent != next.accent {
                    send(view, "badges", json!(tray.colors()));
                }
            }
            theme = next;
        }
        if ready && initialized && !pending.is_empty() {
            for item in pending.drain(..) {
                let link = match item {
                    inbox::Open::Link(link) => link,
                    inbox::Open::Review { urls, duplicates, unsupported } => {
                        send(view, "reviewLinks", json!({"urls":urls, "duplicates":duplicates, "unsupported":unsupported}));
                        continue;
                    }
                };
                if let Some(path) = link.strip_prefix("torrent-file:") {
                    let path = PathBuf::from(path);
                    let cb = proxy.clone();
                    runtime.spawn_blocking(move || {
                        let _ = cb.send_event(Ui::Torrent(rill::torrent::preview(&path)));
                    });
                } else {
                    send(view, "prefill", json!(link));
                }
            }
        }
        if ready && initialized && let Some(id) = pending_transfer.take() {
            send(view, "locate", json!(id));
        }
        #[cfg(debug_assertions)]
        if ready && initialized && smoke_pending && let Some(view) = view {
            smoke_pending = false;
            eprintln!("Desktop snapshot sent, checking rendered queue");
            if let Err(error) = view.evaluate_script("window.rillTestDesktop()") {
                show_error(&error.into());
                quit = true;
            }
        }
        // GTK shows the top-level window asynchronously. Do not suspend its
        // WebView or discard the initial snapshot while the window is mapping.
        if !hidden && initialized && let Some(view) = view {
            let inactive = !window.is_visible() || window.is_minimized();
            if inactive != reduced {
                reduced = inactive;
                rendering.store(!inactive, Ordering::Relaxed);
                let _ = view.set_visible(!inactive);
                #[cfg(windows)]
                {
                    let level = if inactive { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
                    let _ = view.set_memory_usage_level(level);
                }
                if !inactive && ready {
                    // A fast minimize/restore can happen between two polls.
                    // Refresh even if the monitor missed the hidden interval.
                    send(Some(view), "refresh", Value::Null);
                }
            }
        }
        // File replacement is a short, non-cancelable transaction. Downloads
        // and verification can still be canceled or closed normally.
        if applying { return; }
        if close && tray.is_some() && !quitting {
            if !checking_close {
                checking_close = true;
                let app = service.clone();
                let cb = proxy.clone();
                runtime.spawn(async move {
                    let keep =
                        matches!(app.call(Command::KeepRunning).await, Ok(Value::Bool(true)));
                    let _ = cb.send_event(Ui::CloseDecision(keep));
                });
            }
        } else if (quit || close) && !quitting {
            if let Some(cancel) = preparing.take() { cancel.cancel(); }
            quitting = true;
            owner.begin_shutdown();
            window.set_visible(false);
            let cb = proxy.clone();
            let app = service.clone();
            runtime.spawn(async move {
                let result = app.call(Command::Shutdown).await;
                let _ = cb.send_event(Ui::Exit(result));
            });
        }
    })
}
pub fn show_error(error: &anyhow::Error) {
    let detail = format!("{error:#}");
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("RILL_DATA_DIR") {
        let _ = fs::write(PathBuf::from(path).join("startup-error.txt"), &detail);
    }
    #[cfg(debug_assertions)]
    if smoke::enabled() || std::env::var_os("RILL_TEST_BACKGROUND").is_some() {
        eprintln!("{detail}");
        return;
    }
    dialogs::message("Rill", &detail, dialogs::Message::Error);
}
