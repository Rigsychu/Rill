//! A single-request Chrome Native Messaging host. No listener. Browser
//! cookies are accepted only for YouTube after the user opts in, and are
//! saved protected instead of forwarded. Only known commands reach the app.
use anyhow::{Context, Result, ensure};
use rill::{
    app_dir, client, inbox, links,
    media::{Tools, session},
    names, probe, quality, registration,
    wire::{self, AssetKind, Request},
};
use serde_json::{Value, json};
use std::{io, time::Duration};

fn same_resource(a: &str, b: &str) -> bool {
    let without_query = |value: &str| {
        value
            .split_once('?')
            .map_or(value, |(base, _)| base)
            .to_owned()
    };
    without_query(a) == without_query(b)
}

async fn preflight(
    store: bool,
    url: String,
    original: Option<String>,
    source_page: Option<String>,
    name: Option<String>,
    size: Option<u64>,
) -> Result<Request> {
    let url = links::normalize(&url)?;
    ensure!(
        !quality::supported(&url),
        "Use the media button for a video page"
    );
    let client = client::build_for_browser(store)?;
    let guard = rill::model::Capture { size };
    // Favor a stable public address for an expiring, signed CDN URL only
    // when following it independently returns the same file path and size.
    let stable = match original {
        Some(raw) if size.is_some() && raw != url => {
            let raw = links::normalize(&raw)?;
            ensure!(
                !raw.starts_with("https:") || url.starts_with("https:"),
                "Insecure redirect"
            );
            if !quality::supported(&raw)
                && let Ok(Ok(meta)) =
                    tokio::time::timeout(Duration::from_millis(1200), probe::probe(&client, &raw))
                        .await
                && same_resource(&meta.final_url, &url)
                && meta.total == size
                && guard.check(meta.mime.as_deref(), meta.total).is_ok()
            {
                Some((raw, meta))
            } else {
                None
            }
        }
        _ => None,
    };
    let (url, meta) = if let Some(pair) = stable {
        pair
    } else {
        let meta = probe::probe(&client, &url).await?;
        guard.check(meta.mime.as_deref(), meta.total)?;
        (url, meta)
    };
    Ok(Request::Capture {
        url,
        // A fresh probe can follow another redirect beyond the browser's file URL.
        source_page: source_page.and_then(|page| links::source_page(&page, &meta.final_url)),
        name: meta.suggested.or(name),
        size: size.or(meta.total),
        original: None,
    })
}

// Some image hosts label every object application/octet-stream. Accept only
// recognized containers in that case. Never infer a format from the URL.
fn signature_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    if bytes.starts_with(b"\x1a\x45\xdf\xa3") && bytes.windows(7).any(|b| b == b"\x42\x82\x84webm")
    {
        return Some("video/webm");
    }
    if bytes.get(4..8) == Some(b"ftyp") && u32::from_be_bytes(bytes[..4].try_into().ok()?) >= 16 {
        return match bytes.get(8..12)? {
            b"avif" | b"avis" => Some("image/avif"),
            b"qt  " => Some("video/quicktime"),
            b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42"
            | b"avc1" | b"M4V " => Some("video/mp4"),
            _ => None,
        };
    }
    None
}

async fn sniff_asset(
    client: &reqwest::Client,
    meta: &probe::Probe,
    full: Option<reqwest::Response>,
) -> Result<&'static str> {
    let mut response = if let Some(response) = full {
        response
    } else {
        let response = client.get(&meta.final_url).send().await?;
        let size = probe::check_full(&response)?;
        if let (Some(known), Some(actual)) = (meta.total, size) {
            ensure!(known == actual, "The media file changed");
        }
        response
    };
    let mut prefix = [0u8; 64];
    let mut used = 0;
    while used < prefix.len() {
        let Some(chunk) = response.chunk().await? else {
            break;
        };
        let take = (prefix.len() - used).min(chunk.len());
        prefix[used..used + take].copy_from_slice(&chunk[..take]);
        used += take;
        if let Some(mime) = signature_mime(&prefix[..used]) {
            return Ok(mime);
        }
    }
    anyhow::bail!("Unrecognized media type")
}

async fn asset(store: bool, url: String, kind: AssetKind) -> Result<Request> {
    let url = links::normalize(&url)?;
    ensure!(!quality::supported(&url), "Choose a direct media file");
    let client = client::build_for_browser(store)?;
    let (meta, full) = probe::open(&client, &url).await?;
    ensure!(meta.total != Some(0), "Empty media file");
    let mime = match meta.mime.as_deref().unwrap_or_default() {
        "" | "application/octet-stream" | "binary/octet-stream" => {
            sniff_asset(&client, &meta, full).await?
        }
        mime => mime,
    };
    let proposed = names::response_name(
        &url::Url::parse(&url)?,
        &url::Url::parse(&meta.final_url)?,
        meta.suggested.as_deref(),
        Some(mime),
    );
    let name = names::asset_name(&proposed, mime, kind);
    ensure!(name.is_some(), "Unsupported media response");
    // Keep the existing capture envelope so an already running desktop can
    // accept the download without restarting or accepting a second dialog.
    Ok(Request::Capture {
        url,
        original: None,
        source_page: None,
        name,
        size: meta.total,
    })
}

// The extension sends cookies only after the user opts in. Save the newest
// copy for this account. A failed save must not block a public download.
fn remember(store: bool, url: &str, cookies: Option<Vec<session::Cookie>>) {
    if let (false, true, Some(cookies), Ok(root)) = (store, session::site(url), cookies, app_dir())
    {
        let _ = session::save(&root, &cookies);
    }
}

async fn handle(request: Request, store: bool) -> Result<Value> {
    if store && request.store_excluded() {
        return Ok(
            json!({"ok":false, "keep":true, "error":"This site is unsupported in the Chrome Web Store edition."}),
        );
    }
    let mut delivery_id = None;
    let outgoing = match request {
        Request::Receipt { delivery } => {
            let received = inbox::received(&app_dir()?, delivery).await?;
            return Ok(json!({"ok":true,"received":received}));
        }
        Request::Show => {
            inbox::show_queue()?;
            return Ok(json!({"ok":true}));
        }
        Request::Overview => {
            let activity = inbox::overview(&app_dir()?).await?;
            return Ok(json!({"ok":true,"activity":activity}));
        }
        // Only the toolbar sends these requests. Keep local diagnostics,
        // including any filesystem errors, out of the browser response.
        Request::Queue => {
            return Ok(match inbox::queue(&app_dir()?, store).await {
                Ok(view) => json!({"ok":true,"queue":view}),
                Err(_) => json!({"ok":false,"code":"queue"}),
            });
        }
        Request::Control { id, operation } => {
            return Ok(
                match inbox::control(&app_dir()?, id, operation, store).await {
                    Ok(changed) => json!({"ok":true,"changed":changed}),
                    Err(_) => json!({"ok":false,"code":"queue"}),
                },
            );
        }
        Request::Ping => {
            let mut reply = json!({"ok":true,"version":env!("CARGO_PKG_VERSION"),"media":Tools::find().is_some()});
            reply["queue"] = Value::Bool(true);
            reply["controls"] = Value::Bool(true);
            reply["review_links"] = Value::Bool(true);
            reply["source_pages"] = Value::Bool(true);
            reply["sessions"] = Value::Bool(!store);
            if let Ok(root) = app_dir() {
                if inbox::running(&root).unwrap_or(false) {
                    reply["running"] = Value::Bool(true);
                }
                if let Some(colors) = rill::appearance::for_browser(&root) {
                    reply["appearance"] = colors;
                }
            }
            return Ok(reply);
        }
        Request::Forget => {
            session::forget(&app_dir()?)?;
            return Ok(json!({"ok":true}));
        }
        Request::Inspect { url, session } => {
            let url = links::normalize(&url)?;
            remember(store, &url, session);
            let Some(tools) = Tools::find() else {
                return Ok(
                    json!({"ok":false,"code":"media-tools","error":"Install Rill’s optional media tools to check qualities."}),
                );
            };
            let meta = match tools.inspect(&url).await {
                Ok(meta) => meta,
                Err(err) => {
                    let reason = rill::media::MediaFailure::for_inspection(&err);
                    return Ok(json!({"ok":false, "code":reason.code, "error":reason.to_string()}));
                }
            };
            return Ok(
                json!({"ok":true,"title":meta.title,"heights":meta.heights,"duration":meta.duration}),
            );
        }
        Request::Media {
            url,
            quality: q,
            delivery,
            session,
        } => {
            let url = links::normalize(&url)?;
            ensure!(quality::supported(&url), "Choose a public video or post");
            quality::parse_quality(&q)?;
            remember(store, &url, session);
            if Tools::find().is_none() {
                return Ok(
                    json!({"ok":false,"code":"media-tools","error":"Install Rill’s optional media tools to save videos from posts."}),
                );
            }
            delivery_id = delivery;
            Request::Media {
                url,
                quality: q,
                delivery: None,
                session: None,
            }
        }
        Request::Add { url } => Request::Add {
            url: rill::torrent::confirmation(&url)?,
        },
        // Explicit review only. Do not probe, resolve media or create jobs.
        review @ Request::ReviewLinks { .. } => review,
        Request::Asset {
            url,
            kind,
            delivery,
        } => {
            delivery_id = delivery;
            match tokio::time::timeout(Duration::from_secs(8), asset(store, url, kind)).await {
                Ok(Ok(capture)) => capture,
                _ => {
                    return Ok(
                        json!({"ok":false,"error":"Rill couldn’t verify this image or video. It may require a sign-in or use a streaming format."}),
                    );
                }
            }
        }
        Request::Capture {
            url,
            original,
            source_page,
            name,
            size,
        } => {
            match tokio::time::timeout(
                // Leave 10 s for inbox acknowledgement and 2 s of headroom
                // within the extension's 18 s capture deadline.
                Duration::from_secs(6),
                preflight(store, url, original, source_page, name, size),
            )
            .await
            {
                Ok(Ok(transfer)) => transfer,
                Err(_) => {
                    return Ok(json!({
                        "ok": false, "keep": true, "code": "capture-timeout",
                        "error": "The server took too long to respond. Continue the download in Chrome."
                    }));
                }
                // Browser-only files and sign-in responses stay in Chrome.
                Ok(Err(_)) => {
                    return Ok(
                        json!({"ok":false,"keep":true,"error":"Leave this download in Chrome."}),
                    );
                }
            }
        }
    };
    let review = matches!(outgoing, Request::ReviewLinks { .. });
    if let Err(error) = inbox::submit(&app_dir()?, outgoing, delivery_id, store).await {
        if review {
            return Ok(json!({"ok":false,"code":"review"}));
        }
        if delivery_id.is_some() {
            return Ok(
                json!({"ok":false,"code":"queue","error":"Rill could not confirm the download. Check the queue."}),
            );
        }
        return Err(error);
    }
    Ok(json!({"ok":true}))
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let result = async {
        let origin = std::env::args()
            .nth(1)
            .context("This process is started by the Rill browser extension")?;
        registration::check_origin(&origin)?;
        let message = wire::read(io::stdin().lock())?;
        // Registration already checked the exact extension origin above.
        let store = wire::check_origin(&origin, registration::STORE_ID).is_ok();
        let reply = handle(message, store).await?;
        // Chromium provides the parent handle on Windows only. On Unix,
        // require the installed manifest to point to this bridge before
        // updating the setup hint. Neither check authorizes a request.
        #[cfg(windows)]
        let contact = std::env::args().skip(2).any(|arg| {
            arg.strip_prefix("--parent-window=")
                .is_some_and(|hwnd| hwnd.parse::<usize>().is_ok())
        });
        #[cfg(unix)]
        let contact = std::env::args_os().len() == 2;
        if reply["ok"] == true
            && contact
            && let Ok(root) = app_dir()
        {
            let marker = root.join("browser-contact");
            #[cfg(windows)]
            if std::fs::create_dir_all(&root).is_ok() {
                let _ = std::fs::File::create_new(marker);
            }
            #[cfg(unix)]
            if !marker.exists() && registration::enabled() {
                use std::os::unix::fs::OpenOptionsExt;
                // Check the manifests just once. Subsequent popup reads and
                // acknowledgements should not need browser profile access.
                let _ = std::fs::File::options()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(marker);
            }
        }
        Ok::<_, anyhow::Error>(reply)
    }
    .await;
    let reply = result.unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}));
    let _ = wire::write(io::stdout().lock(), &reply);
}
