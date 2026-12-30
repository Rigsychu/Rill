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

const MAX_INBOX_BYTES: usize = 256 * 1024;

struct Timeouts {
    claim: Duration,
    reply: Duration,
}

// Count both deadlines from publication. Requests that can launch the app
// must also work when another launch holds the lock but is still starting.
// Capture includes a separate 6 s preflight inside Chrome's 18 s deadline.
fn timeouts(request: &Request) -> Timeouts {
    let cold = Duration::from_millis(7500);
    let warm = Duration::from_millis(3600);
    let (claim, reply) = match request {
        Request::Capture { .. } => (cold, 10),
        Request::Media { .. } | Request::Add { .. } | Request::ReviewLinks { .. } => (cold, 12),
        Request::Control { .. } => (warm, 12),
        // Read-only calls have a 4.5 s browser deadline and cannot launch Rill.
        _ => (warm, 4),
    };
    Timeouts {
        claim,
        reply: Duration::from_secs(reply),
    }
}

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
    // Optional for older desktop builds. Never send raw helper diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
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
            reason: (j.status == Status::Failed && j.quality.is_some()).then(|| {
                j.error
                    .as_deref()
                    .and_then(crate::media::failure_code)
                    .unwrap_or("media-error")
                    .to_owned()
            }),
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
                        && row.reason.as_deref().is_none_or(|code| {
                            row.status == Status::Failed && crate::media::known_failure_code(code)
                        })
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
    crate::instance::create_mailbox(&dir)?;
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "Invalid browser inbox"
    );
    Ok(dir)
}

pub async fn submit(
    root: &Path,
    request: Request,
    delivery: Option<Uuid>,
    store: bool,
) -> Result<()> {
    exchange(root, request, delivery, store).await.map(|_| ())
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
    let needs_app =
        matches!(request, Request::Add { .. } | Request::ReviewLinks { .. }) || background;
    let limits = timeouts(&request);
    let started = tokio::time::Instant::now();
    let item = Item {
        created: now(),
        store,
        delivery,
        request,
    };
    // Percent encoding can expand a selection after the native frame check.
    // Bound the actual encrypted JSON before publishing it or waking Rill.
    let bytes = serde_json::to_vec(&crate::privacy::encode(&item)?)?;
    ensure!(
        bytes.len() <= MAX_INBOX_BYTES,
        "Browser request is too large"
    );
    crate::storage::write_atomic(&file, &bytes)?;
    // A concurrent owner may have claimed the file despite this launch
    // failing. Fall back early only when we actually retract the request.
    if needs_app
        && let Err(e) = wake(root, background)
        && fs::remove_file(&file).is_ok()
    {
        return Err(e);
    }
    wait_for_reply(&file, &ack, started, limits).await
}

// Once the app has claimed the request, it may already have saved the job.
// Only removing an unclaimed file proves it is safe to fall back immediately.
async fn wait_for_reply(
    file: &Path,
    ack: &Path,
    started: tokio::time::Instant,
    limits: Timeouts,
) -> Result<Reply> {
    let mut claimed = false;
    loop {
        if let Ok(bytes) = crate::instance::read_message(ack, MAX_INBOX_BYTES) {
            ensure!(bytes.len() <= MAX_INBOX_BYTES, "Browser reply is too large");
            let reply: Reply = serde_json::from_slice(&bytes)?;
            let _ = fs::remove_file(ack);
            if let Some(reason) = reply.error {
                bail!("{reason}")
            }
            return Ok(reply);
        }
        if !claimed && started.elapsed() >= limits.claim {
            match fs::remove_file(file) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => claimed = true,
                // A sharing violation may clear while the desktop starts.
                // Keep checking for its reply or a successful retraction.
                Err(_) => {}
            }
        }
        if started.elapsed() >= limits.reply {
            break;
        }
        tokio::time::sleep(Duration::from_millis(if claimed { 75 } else { 32 })).await;
    }
    bail!("Rill did not confirm the request. Check the desktop queue.")
}

pub fn running(root: &Path) -> Result<bool> {
    crate::instance::owner_running(root)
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

#[cfg(windows)]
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

#[cfg(unix)]
fn launch(background: bool) -> Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command as Exec, Stdio};

    // Both the Linux installation and Contents/MacOS contain the two
    // executables. Never look up a desktop binary on the browser's PATH.
    let exe = std::env::current_exe()?.with_file_name("Rill");
    ensure!(exe.is_file(), "Rill must be beside rill-bridge");
    let mut command = Exec::new(exe);
    command
        .args(background.then_some("--background"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe. Only the child moves to a new
    // session so closing the native host cannot terminate the queue owner.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn().map(|_| ()).context("Could not open Rill")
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

/// Foreground requests always go through the desktop editor.
pub enum Open {
    Link(String),
    Review {
        urls: Vec<String>,
        duplicates: usize,
        unsupported: usize,
    },
}

enum Accepted {
    Open(Open),
    Queued,
    Overview(Overview),
    Received(bool),
    Queue(String),
    Changed(bool),
}
async fn accept(service: &Service, ticket: Uuid, path: &Path) -> Result<Accepted> {
    let bytes = crate::instance::read_message(path, MAX_INBOX_BYTES)?;
    ensure!(
        bytes.len() <= MAX_INBOX_BYTES,
        "Browser request is too large"
    );
    let data: String = serde_json::from_slice(&bytes).context("Invalid browser request")?;
    let item: Item = crate::privacy::decode(&data).context("Could not read the browser request")?;
    ensure!(
        Duration::from_millis(now().abs_diff(item.created))
            < timeouts(&item.request).claim + Duration::from_millis(200),
        "This browser request has expired"
    );
    let request = item.request.checked()?;
    ensure!(
        !item.store || !request.store_excluded(),
        "This site is unsupported in the Chrome Web Store edition."
    );
    let input = match request {
        Request::Add { url } => {
            let link = crate::torrent::confirmation(&url)?;
            return Ok(Accepted::Open(Open::Link(link)));
        }
        Request::ReviewLinks {
            urls,
            duplicates,
            unsupported,
        } => {
            return Ok(Accepted::Open(Open::Review {
                urls,
                duplicates,
                unsupported,
            }));
        }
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
            url,
            name,
            size,
            source_page,
            ..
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
                source_page,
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

/// Some(open) opens the add dialog. None indicates the queue changed and the
/// desktop can refresh in place without showing a window or stealing focus.
pub async fn drain(
    root: &Path,
    service: &Service,
    mut notify: impl FnMut(Option<Open>),
) -> Result<()> {
    let dir = inbox(root)?;
    for (id, file) in pending(&dir)? {
        let working = file.with_extension("working");
        if fs::rename(&file, &working).is_err() {
            continue;
        }
        let mut reply = Reply::default();
        match accept(service, id, &working).await {
            Ok(Accepted::Open(open)) => notify(Some(open)),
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
        // The bridge can observe the reply as soon as the atomic rename
        // completes, before the parent directory has finished syncing. Retire
        // the consumed request first, even if publishing the reply fails.
        let _ = fs::remove_file(&working);
        work::write_json(&file.with_extension("ack"), &reply)?;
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

    #[cfg(unix)]
    #[test]
    fn browser_directory_is_private_and_cannot_be_a_redirect() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, symlink};
        let temp = tempfile::tempdir()?;
        let browser = inbox(temp.path())?;
        assert_eq!(fs::metadata(&browser)?.mode() & 0o077, 0);
        fs::remove_dir(&browser)?;
        symlink(temp.path(), &browser)?;
        assert!(inbox(temp.path()).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn consumed_request_is_removed_even_if_the_reply_cannot_be_published() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let service = Service::start(root.into())?;
        let file = inbox(root)?.join(format!("{}.json", Uuid::new_v4()));
        let request = Item {
            created: now(),
            store: false,
            delivery: None,
            request: Request::Queue,
        };
        work::write_json(&file, &crate::privacy::encode(&request)?)?;
        // Make the reply destination unavailable after the request is ready.
        fs::create_dir(file.with_extension("ack"))?;
        assert!(
            drain(root, &service, |_| panic!("read-only request"))
                .await
                .is_err()
        );
        assert!(!file.exists());
        assert!(!file.with_extension("working").exists());
        service.call(Command::Shutdown).await?;
        Ok(())
    }

    #[tokio::test]
    async fn protected_review_opens_the_editor_once_and_never_queues() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let lock = fs::File::create(root.join("instance.lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let service = Service::start(root.into())?;
        let request = Request::ReviewLinks {
            urls: vec![
                "HTTPS://EXAMPLE.test:443/file?private=1#one".into(),
                "http://other.test".into(),
                "https://example.test/file?private=1#two".into(),
            ],
            duplicates: 2,
            unsupported: 1,
        };
        let mut events = Vec::new();
        let (sent, drained) = tokio::join!(biased; submit(root, request, None, true), async {
            let dir = inbox(root)?;
            let (_, file) = pending(&dir)?.pop().context("Missing review request")?;
            let protected = fs::read_to_string(&file)?;
            assert!(!protected.contains("private") && !protected.contains("EXAMPLE.test"));
            let item: Item = crate::privacy::decode(&serde_json::from_str::<String>(&protected)?)?;
            assert!(item.store && item.delivery.is_none());
            drain(root, &service, |event| events.push(event)).await?;
            let ack = fs::read_to_string(file.with_extension("ack"))?;
            assert!(!ack.contains("private") && !ack.contains("example.test"));
            Ok::<_, anyhow::Error>(())
        });
        drained?;
        sent?;
        assert!(matches!(events.as_slice(),
            [Some(Open::Review { urls, duplicates: 3, unsupported: 1 })]
            if urls == &["https://example.test/file?private=1", "http://other.test/"]
        ));

        // Single-link extension versions still get the original confirmation path.
        let add = Request::Add {
            url: "https://example.test/one#fragment".into(),
        };
        let (sent, drained) = tokio::join!(biased; submit(root, add, None, false),
            drain(root, &service, |event| events.push(event))
        );
        drained?;
        sent?;
        assert!(
            matches!(events.last(), Some(Some(Open::Link(url))) if url == "https://example.test/one")
        );
        assert_eq!(service.call(Command::Snapshot).await?["jobs"], json!([]));
        assert_eq!(fs::read_dir(inbox(root)?)?.count(), 0);
        service.call(Command::Shutdown).await?;
        Ok(())
    }

    #[tokio::test]
    async fn inbox_rechecks_store_scope_and_rejects_malformed_reviews_atomically() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let lock = fs::File::create(root.join("instance.lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let service = Service::start(root.into())?;
        for bad in [
            "https://sub.youtube.com./private-token",
            "magnet:?xt=urn:btih:abcdefabcdefabcdefabcdefabcdefabcdefabcd",
            "https://a.test/\nhttps://b.test/",
        ] {
            // Bypass wire::read and submit directly to the encrypted inbox.
            let request = Request::ReviewLinks {
                urls: vec!["https://example.test/private-token".into(), bad.into()],
                duplicates: 0,
                unsupported: 0,
            };
            let (sent, drained) = tokio::join!(biased; submit(root, request, None, true),
                drain(root, &service, |_| panic!("Invalid selection reached the desktop"))
            );
            drained?;
            assert!(!sent.unwrap_err().to_string().contains("private-token"));
        }
        assert_eq!(service.call(Command::Snapshot).await?["jobs"], json!([]));
        service.call(Command::Shutdown).await?;
        Ok(())
    }

    #[tokio::test]
    async fn expanded_review_is_bounded_before_publication_and_on_read() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let lock = fs::File::create(root.join("instance.lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let request = Request::ReviewLinks {
            urls: (0..14)
                .map(|n| format!("https://example.test/{n}/{}", "é".repeat(2500)))
                .collect(),
            duplicates: 0,
            unsupported: 0,
        };
        assert!(serde_json::to_vec(&request)?.len() < 128 * 1024);
        let result = submit(root, request.checked()?, None, false).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "Browser request is too large"
        );
        assert_eq!(fs::read_dir(inbox(root)?)?.count(), 0);

        let service = Service::start(root.into())?;
        let file = inbox(root)?.join(format!("{}.json", Uuid::new_v4()));
        fs::write(&file, vec![0; MAX_INBOX_BYTES + 1])?;
        drain(root, &service, |_| {
            panic!("Oversized request reached the desktop")
        })
        .await?;
        let reply: Reply = serde_json::from_slice(&fs::read(file.with_extension("ack"))?)?;
        assert_eq!(reply.error.as_deref(), Some("Browser request is too large"));
        service.call(Command::Shutdown).await?;
        Ok(())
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
    fn toolbar_exposes_only_fixed_media_failure_codes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut job = paused_input(temp.path())
            .prepare(&Default::default())?
            .pop()
            .unwrap();
        job.status = Status::Failed;
        job.url = "https://www.youtube.com/watch?v=12345678901".into();
        job.quality = Some("best".into());
        job.error = Some("The site requires sign-in or verification. Rill only downloads publicly accessible media.".into());
        let view = queue_view(std::slice::from_ref(&job), false);
        assert_eq!(view["items"][0]["reason"], "media-signin");
        assert!(!view.to_string().contains("sign-in"));
        let protected = crate::privacy::encode(&view)?;
        let decoded = QueueView::decode(&protected)?;
        assert_eq!(serde_json::to_value(decoded)?, view);
        assert_eq!(
            queue_view(std::slice::from_ref(&job), true)["items"],
            json!([])
        );

        let mut invalid = view;
        invalid["items"][0]["reason"] = json!("private");
        assert!(QueueView::decode(&crate::privacy::encode(&invalid)?).is_err());
        job.error = Some("private path or URL".into());
        let redacted = queue_view(std::slice::from_ref(&job), false);
        assert_eq!(redacted["items"][0]["reason"], "media-error");
        assert!(!redacted.to_string().contains("private"));
        job.status = Status::Queued;
        assert!(
            queue_view(std::slice::from_ref(&job), false)["items"][0]
                .get("reason")
                .is_none()
        );
        job.status = Status::Failed;
        job.quality = None;
        assert!(
            queue_view(&[job], false)["items"][0]
                .get("reason")
                .is_none()
        );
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
            ("reason", json!("media-network")),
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
        let capture = Request::Capture {
            url: "https://example.test/file".into(),
            original: None,
            source_page: None,
            name: None,
            size: None,
        };
        let wait = || wait_for_reply(&file, &ack, tokio::time::Instant::now(), timeouts(&capture));
        fs::write(&file, b"pending")?;
        let start = tokio::time::Instant::now();
        assert!(wait().await.is_err());
        assert!(start.elapsed() >= Duration::from_secs(7));
        assert!(start.elapsed() < timeouts(&capture).reply);
        assert!(!file.exists());
        fs::write(&file, b"pending")?;
        let (result, written) = tokio::join!(wait(), async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            fs::rename(&file, file.with_extension("working"))?;
            tokio::time::sleep(Duration::from_secs(4)).await;
            work::write_json(&ack, &Reply::default())
        });
        written?;
        result?;
        assert!(!ack.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test(start_paused = true)]
    async fn a_busy_pending_file_does_not_force_a_premature_browser_fallback() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let temp = tempfile::tempdir()?;
        let file = temp.path().join("request.json");
        let ack = file.with_extension("ack");
        fs::write(&file, b"pending")?;
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&file)?;
        let started = tokio::time::Instant::now();
        let limits = timeouts(&Request::Add {
            url: "https://example.test/file".into(),
        });
        let claim = limits.claim;
        let (result, written) = tokio::join!(wait_for_reply(&file, &ack, started, limits), async {
            tokio::time::sleep(claim + Duration::from_millis(100)).await;
            drop(reader);
            fs::rename(&file, file.with_extension("working"))?;
            work::write_json(&ack, &Reply::default())
        });
        written?;
        result?;
        assert!(!ack.exists());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn popup_reads_do_not_inherit_the_desktop_startup_wait() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("query.json");
        let ack = file.with_extension("ack");
        for request in [
            Request::Queue,
            Request::Overview,
            Request::Receipt {
                delivery: Uuid::new_v4(),
            },
        ] {
            let started = tokio::time::Instant::now();
            assert!(
                wait_for_reply(&file, &ack, started, timeouts(&request))
                    .await
                    .is_err()
            );
            assert!(started.elapsed() < Duration::from_millis(4500));
        }
        Ok(())
    }
}
