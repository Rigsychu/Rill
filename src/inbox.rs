//! One-shot requests from an authenticated-by-origin browser host. A browser
//! capture is acknowledged only after the app has durably saved its queue.
use crate::{
    engine::{Command, Service},
    links,
    model::{Add, Job, Status, now},
    names, quality,
    wire::{self, Control, Request},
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
    #[serde(default)]
    store: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<Uuid>,
    request: Request,
}
#[derive(Default, Serialize, Deserialize)]
struct Reply {
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    received: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overview: Option<Overview>,
    // The desktop writes acknowledgements to disk. Keep filenames protected
    // even if the host exits before it can remove its acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changed: Option<bool>,
}

/// The default popup shows aggregate progress only. Even a malformed overview
/// reply must never relay filenames, links or a queue record to the browser.
#[derive(Default, Serialize, Deserialize)]
pub struct Overview {
    active: u64,
    speed: u64,
    percent: Option<u8>,
}

const MAX_ROWS: usize = 24;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueView {
    items: Vec<QueueRow>,
    more: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueRow {
    #[serde(deserialize_with = "wire::job_id")]
    id: Uuid,
    name: String,
    status: Status,
    done: u64,
    total: Option<u64>,
    speed: u64,
}

// Build a small projection on the queue owner. Never request a full desktop
// snapshot or serialize jobs, which include links, paths and error details.
pub(crate) fn queue_view(jobs: &[Job], store: bool) -> serde_json::Value {
    let active = jobs.iter().filter(|j| j.status.active());
    let stopped = jobs
        .iter()
        .rev()
        .filter(|j| matches!(j.status, Status::Paused | Status::Failed));
    let queued = jobs.iter().filter(|j| j.status == Status::Queued);
    let mut visible = active
        .chain(stopped)
        .chain(queued)
        .filter(|j| !store || !crate::registration::store_excluded(&j.url))
        .filter(|j| wire::valid_job_id(j.id) && names::sanitize(&j.name) == j.name);
    let items = visible
        .by_ref()
        .take(MAX_ROWS)
        .map(|j| QueueRow {
            id: j.id,
            name: j.name.clone(),
            status: j.status,
            done: j.done,
            total: j.total,
            speed: j.speed,
        })
        .collect();
    serde_json::json!(QueueView {
        items,
        more: visible.next().is_some()
    })
}

impl QueueView {
    fn decode(protected: &str) -> Result<Self> {
        let view: Self = crate::privacy::decode(protected)?;
        ensure!(
            view.items.len() <= MAX_ROWS
                && view.items.iter().all(|row| {
                    (row.status.active()
                        || matches!(row.status, Status::Queued | Status::Paused | Status::Failed))
                        && names::sanitize(&row.name) == row.name
                }),
            "Invalid queue reply"
        );
        Ok(view)
    }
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
    exchange(root, request, delivery, false).await.map(|_| ())
}

/// Receipt checks never open the app and never return queue data. If the app
/// closed after saving, a replay still carries the original durable job ID.
pub async fn received(root: &Path, delivery: Uuid) -> Result<bool> {
    if !running(root)? {
        return Ok(false);
    }
    exchange(root, Request::Receipt { delivery }, None, false)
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
    let reply = exchange(root, Request::Overview, None, false).await?;
    Ok(reply.overview.unwrap_or_default())
}

/// Requested only by the popup's explicit download list. Never launch Rill
/// or open the saved queue when the desktop process has stopped.
pub async fn queue(root: &Path, store: bool) -> Result<Option<QueueView>> {
    if !running(root)? {
        return Ok(None);
    }
    let reply = exchange(root, Request::Queue, None, store).await?;
    let protected = reply.queue.context("Missing queue reply")?;
    QueueView::decode(&protected).map(Some)
}

pub async fn control(root: &Path, id: Uuid, operation: Control, store: bool) -> Result<bool> {
    ensure!(
        wire::valid_job_id(id) && running(root)?,
        "Queue unavailable"
    );
    exchange(root, Request::Control { id, operation }, None, store)
        .await?
        .changed
        .context("Missing queue confirmation")
}

async fn exchange(
    root: &Path,
    request: Request,
    delivery: Option<Uuid>,
    store: bool,
) -> Result<Reply> {
    let dir = inbox(root)?;
    // A retry must never replace the original exchange's pending file or ack.
    // Only the ID used inside the serialized queue owner stays the same.
    let ticket = Uuid::new_v4();
    let file = dir.join(format!("{ticket}.json"));
    let ack = file.with_extension("ack");
    let background = matches!(request, Request::Capture { .. } | Request::Media { .. });
    let needs_app = matches!(request, Request::Add { .. }) || background;
    let item = Item {
        created: now(),
        store,
        delivery,
        request,
    };
    work::write_json(&file, &crate::privacy::encode(&item)?)?;
    if needs_app && let Err(e) = wake(root, background) {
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
    Queue(String),
    Changed(bool),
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
        Request::Queue => {
            let view = service
                .call(Command::BrowserQueue { store: item.store })
                .await?;
            return Ok(Accepted::Queue(crate::privacy::encode(&view)?));
        }
        Request::Control { id, operation } => {
            let affected = service
                .call(Command::BrowserControl {
                    id,
                    operation,
                    store: item.store,
                })
                .await
                .map_err(|_| anyhow::anyhow!("Could not update the download"))?;
            return Ok(Accepted::Changed(affected == 1));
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
            input: Box::new(input),
            ticket: Some(item.delivery.unwrap_or(ticket)),
        })
        .await?;
    Ok(Accepted::Queued)
}

/// Some(url) opens the add dialog. None indicates the queue changed and the
/// desktop can refresh in place without showing a window or stealing focus.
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
        let mut reply = Reply::default();
        match accept(service, id, &working).await {
            Ok(Accepted::Open(url)) => notify(Some(url)),
            Ok(Accepted::Queued) => notify(None),
            Ok(Accepted::Overview(summary)) => reply.overview = Some(summary),
            Ok(Accepted::Received(known)) => reply.received = Some(known),
            Ok(Accepted::Queue(protected)) => reply.queue = Some(protected),
            Ok(Accepted::Changed(changed)) => {
                reply.changed = Some(changed);
                if changed {
                    notify(None);
                }
            }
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
    use serde_json::json;

    fn paused_input(folder: &Path) -> Add {
        Add {
            urls: "https://example.invalid/filename.zip?signature=private".into(),
            folder: Some(folder.into()),
            paused: true,
            ..Default::default()
        }
    }

    #[test]
    fn toolbar_lists_only_bounded_unfinished_rows_without_private_fields() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut jobs = paused_input(temp.path()).prepare(&Default::default())?;
        let mut job = jobs.pop().unwrap();
        job.error = Some("A private error".into());
        job.note = Some("A private note".into());
        for status in [
            Status::Scheduled,
            Status::Completed,
            Status::Queued,
            Status::Paused,
            Status::Failed,
            Status::Downloading,
        ] {
            job.id = Uuid::new_v4();
            job.status = status;
            jobs.push(job.clone());
        }
        let view = queue_view(&jobs, false);
        let rows = view["items"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0],
            json!({
                "id": job.id, "name": "filename.zip", "status": "downloading",
                "done": 0, "total": null, "speed": 0
            })
        );
        assert_eq!(rows[1]["status"], "failed");
        assert_eq!(rows[2]["status"], "paused");
        assert_eq!(rows[3]["status"], "queued");
        assert_eq!(view["more"], false);
        assert!(!view.to_string().contains("private"));

        job.status = Status::Queued;
        for _ in 0..MAX_ROWS {
            job.id = Uuid::new_v4();
            jobs.insert(0, job.clone());
        }
        let view = queue_view(&jobs, false);
        assert_eq!(view["items"].as_array().unwrap().len(), MAX_ROWS);
        assert_eq!(view["items"][0]["status"], "downloading");
        assert_eq!(view["more"], true);
        Ok(())
    }

    #[test]
    fn malformed_desktop_rows_cannot_be_relayed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let jobs = paused_input(temp.path()).prepare(&Default::default())?;
        let view = queue_view(&jobs, false);
        for (key, value) in [
            ("name", json!(r"C:\private\file.zip")),
            ("name", json!("https://example.invalid/secret")),
            ("status", json!("completed")),
            ("status", json!("scheduled")),
            ("id", json!(Uuid::nil())),
            ("url", json!("private")),
        ] {
            let mut malformed = view.clone();
            malformed["items"][0][key] = value;
            assert!(QueueView::decode(&crate::privacy::encode(&malformed)?).is_err());
        }
        let oversized = json!({"more":false, "items":vec![view["items"][0].clone(); MAX_ROWS + 1]});
        assert!(QueueView::decode(&crate::privacy::encode(&oversized)?).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn stopped_app_never_opens_a_saved_queue_or_accepts_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        assert!(queue(root, false).await?.is_none());
        assert!(
            control(root, Uuid::new_v4(), Control::Resume, false)
                .await
                .is_err()
        );
        assert_eq!(fs::read_dir(root)?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn toolbar_exchange_protects_filenames_and_rejects_stale_actions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let lock = fs::File::create(root.join("instance.lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let service = Service::start(root.into())?;
        let ids = service
            .call(Command::Add {
                input: Box::new(paused_input(root)),
                ticket: None,
            })
            .await?;
        let id = serde_json::from_value(ids[0].clone())?;

        let no_window = |_| panic!("A read or stale action must not notify the desktop");
        let (reply, drained) = tokio::join!(biased; queue(root, false), async {
            drain(root, &service, no_window).await?;
            let path = fs::read_dir(inbox(root)?)?.next().unwrap()?.path();
            assert_eq!(path.extension().unwrap(), "ack");
            let bytes = fs::read_to_string(path)?;
            assert!(!bytes.contains("filename.zip") && !bytes.contains("private"));
            Ok::<_, anyhow::Error>(())
        });
        drained?;
        let view = reply?.unwrap();
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].id, id);
        assert_eq!(view.items[0].name, "filename.zip");
        assert_eq!(view.items[0].status, Status::Paused);
        let (changed, drained) = tokio::join!(biased;
            control(root, id, Control::Retry, false),
            drain(root, &service, no_window)
        );
        drained?;
        assert!(!changed?);
        assert_eq!(fs::read_dir(inbox(root)?)?.count(), 0);
        service.call(Command::Shutdown).await?;
        Ok(())
    }

    #[test]
    fn overview_is_weighted_and_never_includes_private_fields() {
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
            work::write_json(&ack, &Reply::default())
        });
        written?;
        result?;
        assert!(!ack.exists());
        Ok(())
    }
}
