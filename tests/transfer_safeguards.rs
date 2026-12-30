//! Functional regression checks for the transfer safeguards, through the
//! public library API only. Every fixture is synthetic and lives in a discarded
//! temporary folder. The only network peer is a loopback listener owned by the
//! test. No media helper is started and no torrent session is opened.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use rill::{
    engine::{Command, Service},
    media,
    model::{Add, Job, Settings, Status},
    torrent, work,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use uuid::Uuid;

const MAGNET: &str = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789";

// The Unix profile key is shared by downloads and the bridge. Give each
// integration test its own profile before the Rust runtime starts, without
// changing the environment of parallel tests or touching a real user's key.
#[cfg(unix)]
fn run_in_child(case: &str) -> bool {
    const MARKER: &str = "RILL_TEST_SAFEGUARD";
    if std::env::var(MARKER).as_deref() == Ok(case) {
        return false;
    }
    let profile = tempdir().unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", case, "--nocapture"])
        .env(MARKER, case)
        .env("RILL_DATA_DIR", profile.path())
        .env("RILL_TORRENT_NO_DHT", "1")
        .output()
        .unwrap();
    assert!(
        result.status.success() && profile.path().join("queue.key").is_file(),
        "{case} failed in its temporary profile\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    true
}

/// Sorted entry names. Staging folders are the hidden `.rill-<job id>` ones.
fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

fn visible(dir: &Path) -> Vec<String> {
    let mut found = names(dir);
    found.retain(|name| !name.starts_with(".rill-"));
    found
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// One synthetic resource on a loopback listener. With a validator it honors
/// byte ranges. `cut` responses stop after half of their declared body.
struct Site {
    body: Vec<u8>,
    mime: &'static str,
    etag: Option<&'static str>,
    cut: AtomicUsize,
    ranges: Mutex<Vec<(usize, usize)>>,
}

impl Site {
    fn new(body: Vec<u8>, mime: &'static str, etag: Option<&'static str>, cut: usize) -> Arc<Self> {
        Arc::new(Self {
            body,
            mime,
            etag,
            cut: AtomicUsize::new(cut),
            ranges: Mutex::default(),
        })
    }

    fn serve(self: &Arc<Self>, leaf: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/files/{leaf}", listener.local_addr().unwrap());
        let site = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let site = site.clone();
                std::thread::spawn(move || {
                    let _ = site.answer(stream);
                });
            }
        });
        url
    }

    fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut range = None;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let text = line.trim_end();
            if text.is_empty() {
                break;
            }
            if let Some((key, value)) = text.split_once(':')
                && key.eq_ignore_ascii_case("range")
            {
                range = value
                    .trim()
                    .strip_prefix("bytes=")
                    .and_then(|spec| spec.split_once('-'))
                    .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)));
            }
        }
        let total = self.body.len();
        let (status, body, extra) = match (self.etag, range) {
            (Some(tag), Some((first, last))) if first <= last && last < total => (
                "206 Partial Content",
                &self.body[first..=last],
                format!("Content-Range: bytes {first}-{last}/{total}\r\nETag: {tag}\r\n"),
            ),
            _ => ("200 OK", &self.body[..], String::new()),
        };
        // The one-byte request only discovers range support.
        let probe = self.etag.is_some() && range == Some((0, 0));
        if !probe && let Some(range) = range {
            self.ranges.lock().unwrap().push(range);
        }
        let early = !probe
            && self
                .cut
                .fetch_update(SeqCst, SeqCst, |left| left.checked_sub(1))
                .is_ok();
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
            self.mime,
            body.len()
        )?;
        stream.write_all(if early { &body[..body.len() / 2] } else { body })?;
        stream.flush()?;
        if early {
            // Let the receiver store what arrived before the connection ends.
            std::thread::sleep(Duration::from_millis(400));
        }
        stream.shutdown(Shutdown::Both)
    }
}

/// Start an engine whose queue and download folder are both temporary.
async fn start(data: &Path, folder: &Path, retries: u32) -> Option<(Service, Settings)> {
    let (service, mut settings) = Service::start_with_settings(data.into()).unwrap();
    settings.folder = folder.into();
    settings.retries = retries;
    let update = Command::Settings {
        settings: settings.clone(),
    };
    if let Err(error) = service.call(update).await {
        let text = format!("{error:#}");
        assert!(
            text.contains("Windows could not access Rill data"),
            "{text}"
        );
        eprintln!("skipped engine check: user data protection is unavailable");
        return None;
    }
    Some((service, settings))
}

async fn add(service: &Service, input: Add) -> anyhow::Result<Uuid> {
    let ids = service
        .call(Command::Add {
            input: Box::new(input),
            ticket: None,
        })
        .await?;
    Ok(serde_json::from_value::<Vec<Uuid>>(ids)?.remove(0))
}

async fn snapshot(service: &Service) -> Value {
    service.call(Command::Snapshot).await.unwrap()
}

async fn job(service: &Service, id: Uuid) -> Job {
    serde_json::from_value(service.call(Command::Target { id }).await.unwrap()).unwrap()
}

async fn settled(service: &Service, id: Uuid) -> Job {
    let start = Instant::now();
    loop {
        let job = job(service, id).await;
        if matches!(job.status, Status::Completed | Status::Failed) {
            return job;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "Transfer did not settle: {:?} {:?}",
            job.status,
            job.note
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn link(url: &str, folder: &Path) -> Add {
    Add {
        urls: url.into(),
        folder: Some(folder.into()),
        ..Add::default()
    }
}

#[test]
fn jobs_stage_privately_and_publish_only_their_own_finished_file() {
    #[cfg(unix)]
    if run_in_child("jobs_stage_privately_and_publish_only_their_own_finished_file") {
        return;
    }
    let base = tempdir().unwrap();
    let folder = base.path().join("downloads");
    let settings = Settings::default();
    let make = || {
        link("https://example.org/files/report.bin", &folder)
            .prepare(&settings)
            .unwrap()
            .remove(0)
    };
    let (first, second, idle) = (make(), make(), make());
    assert_ne!(first.id, second.id);
    assert!(!folder.exists(), "queueing a job creates nothing");

    let stage = work::prepare(&first).unwrap();
    assert_eq!(stage, first.temp());
    assert_eq!(stage.parent(), Some(folder.as_path()));
    let part = stage.join("download.part");
    fs::write(&part, b"first transfer").unwrap();
    // Preparing the same job again keeps its partial bytes.
    assert_eq!(work::prepare(&first).unwrap(), stage);
    assert_eq!(fs::read(&part).unwrap(), b"first transfer");

    let other_part = work::prepare(&second).unwrap().join("download.part");
    fs::write(&other_part, b"second transfer").unwrap();
    assert!(visible(&folder).is_empty());
    for job in [&first, &second, &idle] {
        assert!(work::receipt(job).is_none());
        assert!(work::awaiting_publish(job).is_none());
    }

    // Only a file inside the job's own staging folder can become its download.
    let stray = folder.join("stray.bin");
    fs::write(&stray, b"not a transfer").unwrap();
    assert!(work::publish(&first, &stray, "report.bin", None).is_err());
    assert!(work::publish(&first, &other_part, "report.bin", None).is_err());
    assert!(work::publish(&idle, &part, "report.bin", None).is_err());
    assert_eq!(fs::read(&stray).unwrap(), b"not a transfer");
    assert_eq!(fs::read(&other_part).unwrap(), b"second transfer");
    assert_eq!(visible(&folder), ["stray.bin"]);
    fs::remove_file(&stray).unwrap();

    let a = work::publish(&first, &part, "report.bin", None).unwrap();
    let b = work::publish(&second, &other_part, "report.bin", None).unwrap();
    assert_eq!((a.name.as_str(), a.size), ("report.bin", 14));
    assert_eq!((b.name.as_str(), b.size), ("report (1).bin", 15));
    assert_eq!(fs::read(folder.join(&a.name)).unwrap(), b"first transfer");
    assert_eq!(fs::read(folder.join(&b.name)).unwrap(), b"second transfer");
    assert_eq!(work::receipt(&first).unwrap().name, a.name);
    assert_eq!(work::receipt(&second).unwrap().name, b.name);
    assert!(work::receipt(&idle).is_none());

    // A receipt answers only for the checksum this job asked for.
    let mut checked = first.clone();
    checked.expected = Some("ab".repeat(32));
    assert!(work::receipt(&checked).is_none());

    // Clearing one job leaves the other job's staging folder alone.
    work::cleanup(&first).unwrap();
    work::cleanup(&idle).unwrap();
    assert!(!first.temp().exists());
    assert!(second.temp().is_dir());
    assert_eq!(work::receipt(&second).unwrap().name, b.name);

    // Another file of the same name and length is not this job's download.
    let published = folder.join(&b.name);
    fs::rename(&published, folder.join("moved.bin")).unwrap();
    fs::write(&published, b"other, same len").unwrap();
    assert!(work::receipt(&second).is_none());
    work::cleanup(&second).unwrap();
    assert_eq!(
        names(&folder),
        ["moved.bin", "report (1).bin", "report.bin"]
    );
    assert_eq!(fs::read(&published).unwrap(), b"other, same len");
    assert_eq!(
        fs::read(folder.join("moved.bin")).unwrap(),
        b"second transfer"
    );
    assert_eq!(fs::read(folder.join(&a.name)).unwrap(), b"first transfer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_transfer_resumes_verifies_and_publishes_beside_an_existing_file() {
    #[cfg(unix)]
    if run_in_child("interrupted_transfer_resumes_verifies_and_publishes_beside_an_existing_file") {
        return;
    }
    let base = tempdir().unwrap();
    let (data, folder) = (base.path().join("state"), base.path().join("downloads"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("report.bin"), b"existing").unwrap();
    let Some((service, _)) = start(&data, &folder, 3).await else {
        return;
    };

    let body = sample(600 * 1024);
    let site = Site::new(
        body.clone(),
        "application/octet-stream",
        Some(r#""synthetic-v1""#),
        1,
    );
    let mut input = link(&site.serve("report.bin"), &folder);
    input.sha256 = Some(sha256(&body).to_uppercase());
    let id = add(&service, input).await.unwrap();
    let done = settled(&service, id).await;

    assert_eq!(done.status, Status::Completed, "{:?}", done.error);
    assert_eq!(done.name, "report (1).bin");
    assert_eq!((done.done, done.total), (600 * 1024, Some(600 * 1024)));
    assert_eq!(done.sha256, Some(sha256(&body)));
    let saved = folder.join(&done.name);
    assert_eq!(fs::read(&saved).unwrap(), body);
    assert_eq!(fs::read(folder.join("report.bin")).unwrap(), b"existing");

    // The second request continued after bytes that were already stored.
    let ranges = site.ranges.lock().unwrap().clone();
    let last = body.len() - 1;
    assert_eq!(ranges.len(), 2, "{ranges:?}");
    assert_eq!(ranges[0], (0, last));
    assert!(
        (1..=body.len() / 2).contains(&ranges[1].0) && ranges[1].1 == last,
        "{ranges:?}"
    );

    #[cfg(windows)]
    if done.note.is_none() {
        let mut zone = saved.clone().into_os_string();
        zone.push(":Zone.Identifier");
        assert!(fs::read_to_string(zone).unwrap().contains("ZoneId=3"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&saved).unwrap().permissions().mode() & 0o111,
            0
        );
        assert_eq!(
            fs::metadata(rill::app_dir().unwrap().join("queue.key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }

    // The staging folder goes once the completion is committed to the queue.
    let start = Instant::now();
    while done.temp().exists() && start.elapsed() < Duration::from_secs(20) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    service.call(Command::Shutdown).await.unwrap();
    assert_eq!(names(&folder), ["report (1).bin", "report.bin"]);
    for file in ["queue.json", "queue.json.bak"] {
        let text = fs::read_to_string(data.join(file)).unwrap();
        assert!(!text.contains("127.0.0.1") && !text.contains("report"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_transfers_publish_nothing_and_keep_no_unusable_bytes() {
    #[cfg(unix)]
    if run_in_child("failed_transfers_publish_nothing_and_keep_no_unusable_bytes") {
        return;
    }
    let base = tempdir().unwrap();
    let (data, folder) = (base.path().join("state"), base.path().join("downloads"));
    fs::create_dir(&folder).unwrap();
    let Some((service, _)) = start(&data, &folder, 0).await else {
        return;
    };
    let body = sample(64 * 1024);

    // Complete bytes that differ from the requested checksum.
    let site = Site::new(body.clone(), "application/octet-stream", None, 0);
    let mut input = link(&site.serve("checked.bin"), &folder);
    input.sha256 = Some("0".repeat(64));
    let failed = settled(&service, add(&service, input).await.unwrap()).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.clone().unwrap_or_default();
    assert!(error.contains("SHA-256 mismatch"), "{error}");
    assert_eq!(failed.sha256, Some(sha256(&body)));
    assert_eq!(failed.done, 0);
    assert!(!failed.temp().exists());
    assert!(names(&folder).is_empty());

    // A response that ends before its declared length, with no way to resume.
    let site = Site::new(body.clone(), "application/octet-stream", None, 1);
    let input = link(&site.serve("short.bin"), &folder);
    let failed = settled(&service, add(&service, input).await.unwrap()).await;
    assert_eq!(failed.status, Status::Failed, "{:?}", failed.error);
    assert_eq!(failed.done, 0);
    assert!(!failed.resumable);
    assert!(!failed.temp().join("download.part").exists());
    assert!(visible(&folder).is_empty());

    // A web page answering a link to a file.
    let page = b"<!doctype html><title>Sign in</title>".to_vec();
    let site = Site::new(page, "text/html; charset=utf-8", None, 0);
    let input = link(&site.serve("archive.zip"), &folder);
    let failed = settled(&service, add(&service, input).await.unwrap()).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.clone().unwrap_or_default();
    assert!(error.contains("web page"), "{error}");
    assert!(!failed.temp().join("download.part").exists());
    assert!(visible(&folder).is_empty());

    service.call(Command::Shutdown).await.unwrap();
    assert!(visible(&folder).is_empty());
}

fn torrent_file(name: &str) -> Vec<u8> {
    let mut bytes = format!(
        "d4:infod6:lengthi5e4:name{}:{name}12:piece lengthi16384e6:pieces20:",
        name.len()
    )
    .into_bytes();
    bytes.extend_from_slice(&[0xa5; 20]);
    bytes.extend_from_slice(b"ee");
    bytes
}

fn ticket(preview: &Value) -> Uuid {
    serde_json::from_value(preview["ticket"].clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn torrent_upload_stays_off_until_a_confirmed_torrent_enables_it() {
    #[cfg(unix)]
    if run_in_child("torrent_upload_stays_off_until_a_confirmed_torrent_enables_it") {
        return;
    }
    let base = tempdir().unwrap();
    let (data, folder) = (base.path().join("state"), base.path().join("downloads"));
    let picked = base.path().join("picked");
    fs::create_dir(&picked).unwrap();
    let Some((service, settings)) = start(&data, &folder, 3).await else {
        return;
    };
    assert!(!settings.torrent_upload);
    assert_eq!(settings.torrent_limit, 256 * 1024);

    let source = torrent_file("synthetic-marker.txt");
    let file = picked.join("one.torrent");
    fs::write(&file, &source).unwrap();
    let preview = torrent::preview(&file).unwrap();
    assert_eq!(preview["name"], "synthetic-marker.txt");
    assert_eq!(
        (&preview["size"], &preview["files"]),
        (&json!(5), &json!(1))
    );

    // Only a bounded, well-formed .torrent file gets a ticket.
    for (leaf, content) in [
        ("notes.txt", source.clone()),
        ("broken.torrent", b"not a torrent".to_vec()),
        ("empty.torrent", Vec::new()),
        ("large.torrent", vec![b'0'; 8 * 1024 * 1024 + 1]),
    ] {
        let path = picked.join(leaf);
        fs::write(&path, content).unwrap();
        assert!(torrent::preview(&path).is_err(), "{leaf}");
    }

    let confirm = |ticket, upload| Add {
        torrent_ticket: Some(ticket),
        torrent_upload: upload,
        folder: Some(folder.clone()),
        paused: true,
        ..Add::default()
    };
    let uploads = || async { snapshot(&service).await["settings"]["torrent_upload"] == true };
    let queued = || async { snapshot(&service).await["jobs"].as_array().unwrap().len() };

    let id = add(&service, confirm(ticket(&preview), None))
        .await
        .unwrap();
    let first = job(&service, id).await;
    let info = first.torrent.clone().expect("a torrent job");
    assert_eq!(first.status, Status::Paused);
    assert_eq!(first.name, "synthetic-marker.txt");
    assert_eq!(first.total, Some(5));
    assert!(info.from_file && !info.multi && info.files == 1 && info.uploaded == 0);
    assert_eq!(first.url, format!("magnet:?xt=urn:btih:{}", info.hash));
    assert!(!uploads().await);

    // The confirmed metadata is kept for this job in protected form only.
    let kept = fs::read(first.temp().join("source.torrent.dpapi")).unwrap();
    assert!(!kept.is_empty() && kept != source);
    assert!(!String::from_utf8_lossy(&kept).contains("synthetic-marker"));
    assert!(!first.temp().join("torrent-data").exists());

    // A ticket confirms one add. A refused add never changes permission.
    assert!(
        add(&service, confirm(ticket(&preview), None))
            .await
            .is_err()
    );
    let again = torrent::preview(&file).unwrap();
    assert!(
        add(&service, confirm(ticket(&again), Some(true)))
            .await
            .is_err()
    );
    let mut direct = link("https://example.org/files/a.bin", &folder);
    direct.paused = true;
    direct.torrent_upload = Some(true);
    assert!(add(&service, direct).await.is_err());
    // A browser message cannot stand in for the confirmation in Rill.
    let mut browser = link(MAGNET, &folder);
    browser.paused = true;
    let message = Command::Add {
        input: Box::new(browser),
        ticket: Some(Uuid::new_v4()),
    };
    assert!(service.call(message).await.is_err());
    assert!(!uploads().await);
    assert_eq!(queued().await, 1);

    // Consent given with a successful add is saved with the queue.
    let other = picked.join("two.torrent");
    fs::write(&other, torrent_file("synthetic-second.txt")).unwrap();
    let preview = torrent::preview(&other).unwrap();
    add(&service, confirm(ticket(&preview), Some(true)))
        .await
        .unwrap();
    assert!(uploads().await);
    service.call(Command::Shutdown).await.unwrap();

    for file in ["queue.json", "queue.json.bak"] {
        let text = fs::read_to_string(data.join(file)).unwrap();
        assert!(!text.contains("synthetic-") && !text.contains(&info.hash));
    }

    let (service, restored) = Service::start_with_settings(data.clone()).unwrap();
    assert!(restored.torrent_upload);
    assert_eq!(restored.torrent_limit, 256 * 1024);
    let jobs = snapshot(&service).await["jobs"].clone();
    assert_eq!(jobs.as_array().unwrap().len(), 2);
    assert!(
        jobs.as_array()
            .unwrap()
            .iter()
            .all(|j| j["status"] == "paused")
    );

    // The upload cap stays inside its range, and consent can be withdrawn.
    let invalid = Settings {
        torrent_limit: 1,
        ..restored.clone()
    };
    assert!(
        service
            .call(Command::Settings { settings: invalid })
            .await
            .is_err()
    );
    let off = Settings {
        torrent_upload: false,
        ..restored
    };
    service
        .call(Command::Settings { settings: off })
        .await
        .unwrap();
    let state = snapshot(&service).await;
    assert_eq!(state["settings"]["torrent_upload"], false);
    assert_eq!(state["settings"]["torrent_limit"], 256 * 1024);
    service.call(Command::Shutdown).await.unwrap();
    assert!(!first.temp().join("torrent-data").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_keeps_settings_limits_and_batches_within_their_bounds() {
    #[cfg(unix)]
    if run_in_child("engine_keeps_settings_limits_and_batches_within_their_bounds") {
        return;
    }
    let base = tempdir().unwrap();
    let (data, folder) = (base.path().join("state"), base.path().join("downloads"));
    let Some((service, settings)) = start(&data, &folder, 3).await else {
        return;
    };
    let accepted = serde_json::to_value(&settings).unwrap();

    let edits: [fn(&mut Settings); 9] = [
        |s| s.concurrent = 0,
        |s| s.concurrent = 13,
        |s| s.connections = 0,
        |s| s.connections = 17,
        |s| s.retries = 11,
        |s| s.limit = 1023,
        |s| s.limit = 10_737_418_241,
        |s| s.torrent_limit = 16_383,
        |s| s.folder = PathBuf::from("relative folder"),
    ];
    for (index, edit) in edits.into_iter().enumerate() {
        let mut changed = settings.clone();
        edit(&mut changed);
        let update = Command::Settings { settings: changed };
        assert!(service.call(update).await.is_err(), "edit {index}");
    }
    assert_eq!(snapshot(&service).await["settings"], accepted);

    for (seconds, limit) in [(86_401, 2048), (60, 1023), (60, 10_737_418_241)] {
        let update = Command::TemporaryLimit { seconds, limit };
        assert!(service.call(update).await.is_err(), "{seconds}s {limit}");
    }
    let state = snapshot(&service).await;
    assert_eq!(state["effective_limit"], 0);
    assert!(state["limit_until"].is_null());
    let slow = Command::TemporaryLimit {
        seconds: 60,
        limit: 2048,
    };
    service.call(slow).await.unwrap();
    assert_eq!(snapshot(&service).await["effective_limit"], 2048);
    let usual = Command::TemporaryLimit {
        seconds: 0,
        limit: 0,
    };
    service.call(usual).await.unwrap();
    assert_eq!(snapshot(&service).await["effective_limit"], 0);

    // One submission holds at most a thousand links, each of bounded length.
    let line = |i: usize| format!("https://example.org/files/{i}.bin\n");
    let mut batch = link(&(0..1001).map(line).collect::<String>(), &folder);
    batch.paused = true;
    assert!(add(&service, batch.clone()).await.is_err());
    batch.urls = format!("https://example.org/{}", "a".repeat(16 * 1024));
    assert!(add(&service, batch.clone()).await.is_err());
    batch.urls = (0..2).map(line).collect();
    batch.sha256 = Some("ab".repeat(32));
    assert!(add(&service, batch.clone()).await.is_err());
    assert!(
        snapshot(&service).await["jobs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    batch.sha256 = None;
    add(&service, batch).await.unwrap();
    assert_eq!(
        snapshot(&service).await["jobs"].as_array().unwrap().len(),
        2
    );

    // Window messages use the documented commands and fields only.
    let parse = |value: Value| serde_json::from_value::<Command>(value);
    assert!(parse(json!({"cmd": "snapshot"})).is_ok());
    assert!(parse(json!({"cmd": "add", "input": {"urls": "https://example.org/a"}})).is_ok());
    for message in [
        json!({"cmd": "add", "input": {"urls": "https://example.org/a", "path": "a"}}),
        json!({"cmd": "add", "input": {"urls": "https://example.org/a", "capture": {"size": 1}}}),
        json!({"cmd": "settings", "settings": {"concurrent": 3, "extra": true}}),
        json!({"cmd": "action", "action": "erase", "ids": []}),
        json!({"cmd": "poll", "revision": 1}),
        json!({"cmd": "activity", "revision": 1}),
        json!({"cmd": "keep_running"}),
        json!({"cmd": "unknown"}),
        json!({}),
    ] {
        assert!(parse(message.clone()).is_err(), "{message}");
    }
    service.call(Command::Shutdown).await.unwrap();
    // Paused entries reserve nothing on disk, not even the download folder.
    assert!(!folder.exists());
}

#[tokio::test]
async fn media_jobs_need_a_supported_page_and_local_tools() {
    let base = tempdir().unwrap();
    let settings = Settings::default();
    let request = |url: &str, quality: Option<&str>| {
        let mut input = link(url, base.path());
        input.quality = quality.map(String::from);
        input
    };
    let page = "https://youtu.be/abcdefghijk";

    let clip = request(page, None).prepare(&settings).unwrap().remove(0);
    assert_eq!(clip.quality.as_deref(), Some("best"));
    assert_eq!(clip.name, "YouTube clip.mp4");
    assert!(clip.capture.is_none() && clip.torrent.is_none());
    for quality in ["audio", "gif", "height:720"] {
        assert!(request(page, Some(quality)).prepare(&settings).is_ok());
    }
    for quality in ["fastest", "height:abc", "height:0", ""] {
        let input = request(page, Some(quality));
        assert!(input.prepare(&settings).is_err(), "{quality:?}");
    }
    // A quality belongs to a supported page, a checksum to a direct file.
    let direct = "https://example.org/files/clip.mp4";
    assert!(request(direct, Some("best")).prepare(&settings).is_err());
    assert!(
        request(direct, None).prepare(&settings).unwrap()[0]
            .quality
            .is_none()
    );
    let mut checked = request(page, None);
    checked.sha256 = Some("ab".repeat(32));
    assert!(checked.prepare(&settings).is_err());

    match media::Tools::find() {
        // Refused from the link alone, before any helper is checked or started.
        Some(tools) => {
            let error = tools.inspect(direct).await.unwrap_err().to_string();
            assert!(error.contains("public YouTube video"), "{error}");
        }
        None => {
            let error = media::Tools::required().err().unwrap().to_string();
            #[cfg(windows)]
            assert!(error.contains("Media tools are missing"), "{error}");
            #[cfg(unix)]
            assert!(
                error.contains("yt-dlp") && error.contains("FFmpeg"),
                "{error}"
            );
        }
    }
    assert!(names(base.path()).is_empty());
}
