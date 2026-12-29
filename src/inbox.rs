//! One-shot requests from an authenticated-by-origin browser host. A browser
//! capture is acknowledged only after the app has durably saved its queue.
use crate::{
    engine::{Command, Service},
    links,
    model::{Add, now},
    names, quality,
    wire::Request,
    work,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct Item {
    created: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<Uuid>,
    request: Request,
}
#[derive(Serialize, Deserialize)]
struct Reply {
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    received: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overview: Option<Overview>,
}

/// The popup can see aggregate progress. Even a malformed reply must never
/// relay filenames, download links or a queue record to the browser.
#[derive(Default, Serialize, Deserialize)]
pub struct Overview {
    active: u64,
    speed: u64,
    percent: Option<u8>,
}

impl Overview {
    fn from_activity(state: &serde_json::Value) -> Self {
        let mut summary = Self::default();
        let mut done = 0u128;
        let mut total = Some(0u128);
        for job in state["updates"].as_array().into_iter().flatten() {
            summary.active += 1;
            summary.speed = summary
                .speed
                .saturating_add(job["speed"].as_u64().unwrap_or(0));
            if let Some(size) = job["total"].as_u64().filter(|n| *n > 0) {
                done += u128::from(job["done"].as_u64().unwrap_or(0).min(size));
                total = total.map(|sum| sum + u128::from(size));
            } else {
                total = None;
            }
        }
        summary.percent = total
            .filter(|sum| *sum > 0)
            .map(|sum| (100 * done / sum) as u8);
        summary
    }
}

fn inbox(root: &Path) -> Result<PathBuf> {
    let dir = root.join("browser");
    fs::create_dir_all(&dir)?;
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "Invalid browser inbox"
    );
    Ok(dir)
}

pub async fn submit(root: &Path, request: Request, delivery: Option<Uuid>) -> Result<()> {
    exchange(root, request, delivery).await.map(|_| ())
}

/// Receipt checks never open the app and never return queue data. If the app
/// closed after saving, a replay still carries the original durable job ID.
pub async fn received(root: &Path, delivery: Uuid) -> Result<bool> {
    if !running(root)? {
        return Ok(false);
    }
    exchange(root, Request::Receipt { delivery }, None)
        .await?
        .received
        .context("Missing delivery receipt")
}

/// A status read never launches Rill. While the queue is idle this is a
/// single check when the popup opens, with no persistent background polling.
pub async fn overview(root: &Path) -> Result<Overview> {
    if !running(root)? {
        return Ok(Overview::default());
    }
    let reply = exchange(root, Request::Overview, None).await?;
    Ok(reply.overview.unwrap_or_default())
}

async fn exchange(root: &Path, request: Request, delivery: Option<Uuid>) -> Result<Reply> {
    let dir = inbox(root)?;
    // A retry must never replace the original exchange's pending file or ack.
    // Only the ID used inside the serialized queue owner stays the same.
    let ticket = Uuid::new_v4();
    let file = dir.join(format!("{ticket}.json"));
    let ack = file.with_extension("ack");
    let background = matches!(request, Request::Capture { .. } | Request::Media { .. });
    let observe = matches!(request, Request::Overview | Request::Receipt { .. });
    let item = Item {
        created: now(),
        delivery,
        request,
    };
    work::write_json(&file, &crate::privacy::encode(&item)?)?;
    if !observe && let Err(e) = wake(root, background) {
        let _ = fs::remove_file(&file);
        return Err(e);
    }
    wait_for_reply(&file, &ack).await
}

// Once the app has claimed the request, it may already have saved the job.
// Only removing an unclaimed file proves it is safe to fall back immediately.
async fn wait_for_reply(file: &Path, ack: &Path) -> Result<Reply> {
    let started = tokio::time::Instant::now();
    let mut claimed = false;
    loop {
        if let Ok(bytes) = fs::read(ack) {
            let reply: Reply = serde_json::from_slice(&bytes)?;
            let _ = fs::remove_file(ack);
            if let Some(reason) = reply.error {
                bail!("{reason}")
            }
            return Ok(reply);
        }
        if !claimed && started.elapsed() >= Duration::from_millis(3600) {
            match fs::remove_file(file) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => claimed = true,
                Err(e) => return Err(e).context("Could not retract a browser request"),
            }
        }
        if started.elapsed() >= Duration::from_secs(12) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(if claimed { 75 } else { 32 })).await;
    }
    bail!("Rill did not confirm the request. Check the desktop queue.")
}

pub fn running(root: &Path) -> Result<bool> {
    // Skip process creation when the UI already holds the exclusive lock.
    if let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("instance.lock"))
    {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                if !root.join("instance-mailbox/closing").try_exists()? {
                    return Ok(true);
                }
            }
            Err(e) => return Err(e.into()),
            Ok(()) => drop(file),
        }
    }
    Ok(false)
}

fn wake(root: &Path, background: bool) -> Result<()> {
    if running(root)? {
        return Ok(());
    }
    launch(background)
}

pub fn show_queue() -> Result<()> {
    // A normal second launch reaches the owner's existing, protected mailbox.
    launch(false)
}

fn launch(background: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command as Exec, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
    let exe = std::env::current_exe()?.with_file_name("Rill.exe");
    ensure!(exe.is_file(), "Rill.exe must be beside rill-bridge.exe");
    // The browser may close the host job after a single response. Start the
    // full application independently, with no inherited messaging streams.
    let launch = |flags| {
        Exec::new(&exe)
            .args(background.then_some("--background"))
            .creation_flags(flags)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };
    if let Err(e) = launch(CREATE_BREAKAWAY_FROM_JOB) {
        if e.kind() != std::io::ErrorKind::PermissionDenied {
            return Err(e.into());
        }
        crate::shell::launch_rill(background).context("Could not open Rill")?;
    }
    Ok(())
}
fn pending(dir: &Path) -> Result<Vec<(Uuid, PathBuf)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        match path.extension().and_then(|s| s.to_str()) {
            Some("json") => files.push((id, path)),
            Some("ack" | "working")
                if meta
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age.as_secs() > 60) =>
            {
                let _ = fs::remove_file(path);
            }
            _ => {}
        }
    }
    Ok(files)
}

enum Accepted {
    Open(String),
    Queued,
    Overview(Overview),
    Received(bool),
}
async fn accept(service: &Service, ticket: Uuid, path: &Path) -> Result<Accepted> {
    ensure!(
        fs::metadata(path)?.len() <= 256 * 1024,
        "Browser request is too large"
    );
    let data: String =
        serde_json::from_slice(&fs::read(path)?).context("Invalid browser request")?;
    let item: Item = crate::privacy::decode(&data).context("Could not read the browser request")?;
    ensure!(
        now().abs_diff(item.created) < 3800,
        "This browser request has expired"
    );
    let input = match item.request {
        Request::Add { url } => return Ok(Accepted::Open(crate::torrent::confirmation(&url)?)),
        Request::Overview => {
            let activity = service.call(Command::Activity { revision: 0 }).await?;
            return Ok(Accepted::Overview(Overview::from_activity(&activity)));
        }
        Request::Receipt { delivery } => {
            let result = service.call(Command::Receipt { id: delivery }).await?;
            return Ok(Accepted::Received(
                result.as_bool().context("Invalid receipt")?,
            ));
        }
        Request::Media {
            url, quality: q, ..
        } => {
            let url = links::normalize(&url)?;
            ensure!(quality::supported(&url), "Unsupported video page");
            quality::parse_quality(&q)?;
            Add {
                urls: url,
                quality: Some(q),
                ..Default::default()
            }
        }
        Request::Capture {
            url, name, size, ..
        } => {
            let url = links::normalize(&url)?;
            ensure!(
                !quality::supported(&url),
                "Use the media button for a video page"
            );
            let filename = name
                .filter(|s| {
                    !s.trim().is_empty()
                        && !s.ends_with(".crdownload")
                        && !s.ends_with(".tmp")
                        && Uuid::parse_str(s).is_err()
                })
                .map(|s| names::sanitize(&s));
            Add {
                urls: url,
                filename,
                capture: Some(crate::model::Capture { size }),
                ..Default::default()
            }
        }
        _ => bail!("Unexpected browser request"),
    };
    service
        .call(Command::Add {
            input,
            ticket: Some(item.delivery.unwrap_or(ticket)),
        })
        .await?;
    Ok(Accepted::Queued)
}

/// On success, Some(url) opens the add dialog. None indicates that a new
/// queue entry was saved and can be shown without another confirmation.
pub async fn drain(
    root: &Path,
    service: &Service,
    mut notify: impl FnMut(Option<String>),
) -> Result<()> {
    let dir = inbox(root)?;
    for (id, file) in pending(&dir)? {
        let working = file.with_extension("working");
        if fs::rename(&file, &working).is_err() {
            continue;
        }
        let mut reply = Reply {
            error: None,
            received: None,
            overview: None,
        };
        match accept(service, id, &working).await {
            Ok(Accepted::Open(url)) => notify(Some(url)),
            Ok(Accepted::Queued) => notify(None),
            Ok(Accepted::Overview(summary)) => reply.overview = Some(summary),
            Ok(Accepted::Received(known)) => reply.received = Some(known),
            Err(e) => reply.error = Some(e.to_string()),
        }
        work::write_json(&file.with_extension("ack"), &reply)?;
        let _ = fs::remove_file(&working);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_is_weighted_and_never_includes_private_fields() {
        use serde_json::json;
        let mut state = json!({"updates":[
            {"name":"private","url":"https://example.org/","speed":15,"done":9,"total":10},
            {"speed":85,"done":1,"total":30}
        ]});
        let reply = |input: &serde_json::Value| {
            serde_json::to_value(Overview::from_activity(input)).unwrap()
        };
        assert_eq!(reply(&state), json!({"active":2,"speed":100,"percent":25}));
        state["updates"][0]["total"] = json!(null);
        assert_eq!(
            reply(&state),
            json!({"active":2,"speed":100,"percent":null})
        );
        assert_eq!(
            reply(&json!({})),
            json!({"active":0,"speed":0,"percent":null})
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pending_can_be_retracted_but_a_claimed_request_waits_for_durable_ack() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("request.json");
        let ack = file.with_extension("ack");
        fs::write(&file, b"pending")?;
        assert!(wait_for_reply(&file, &ack).await.is_err());
        assert!(!file.exists());
        fs::write(file.with_extension("working"), b"claimed")?;
        let (result, written) = tokio::join!(wait_for_reply(&file, &ack), async {
            tokio::time::sleep(Duration::from_secs(6)).await;
            work::write_json(
                &ack,
                &Reply {
                    error: None,
                    received: None,
                    overview: None,
                },
            )
        });
        written?;
        result?;
        assert!(!ack.exists());
        Ok(())
    }
}
