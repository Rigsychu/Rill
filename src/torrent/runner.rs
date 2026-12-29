//! One lazy rqbit session per running torrent. There is no web API, persistent
//! peer database, port forwarding, LAN multicast or post-completion seeding.
use super::{
    cached_source,
    metadata::{self, Manifest},
    write_source,
};
use crate::{
    model::{Job, Live, Settings, Status},
    storage,
    work::{self, Published},
};
use anyhow::{Context, Result, bail, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, Session, SessionOptions,
    TorrentStatsState, limits::LimitsConfig,
};
use std::{
    collections::HashSet,
    fs, io,
    net::SocketAddr,
    num::NonZeroU32,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{self, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct Policy {
    upload: bool,
    cap: Option<NonZeroU32>,
    down: Option<NonZeroU32>,
}

impl Policy {
    fn new(settings: &Settings, limit: u64) -> Self {
        // rqbit requests a whole 16 KiB block from its rate limiter. A smaller
        // bucket could never satisfy that request.
        let rate = |n: u64| {
            NonZeroU32::new(if n == 0 {
                0
            } else {
                n.clamp(16_384, u32::MAX as u64) as u32
            })
        };
        Self {
            upload: settings.torrent_upload,
            cap: rate(settings.torrent_limit),
            down: rate(limit),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Control(watch::Sender<Policy>);

impl Control {
    pub(crate) fn new(settings: &Settings) -> Self {
        Self(watch::channel(Policy::new(settings, settings.limit)).0)
    }
    pub(crate) fn update(&self, settings: &Settings, limit: u64) {
        let next = Policy::new(settings, limit);
        self.0.send_if_modified(|old| {
            let changed = *old != next;
            *old = next;
            changed
        });
    }
}

struct Source {
    meta: Manifest,
    bytes: Vec<u8>,
    peers: Vec<SocketAddr>,
}

fn source(job: &Job, bytes: Vec<u8>, peers: Vec<SocketAddr>) -> Result<Source> {
    let meta = metadata::parse(&bytes)?;
    ensure!(
        job.torrent
            .as_ref()
            .is_some_and(|info| info.hash == meta.hash),
        "Torrent metadata doesn't match the requested download"
    );
    Ok(Source { meta, bytes, peers })
}

fn describe(live: &Live, meta: &Manifest) {
    live.update(|j| {
        if let Some(t) = &mut j.torrent {
            t.files = meta.files.len();
            t.multi = meta.multi;
            t.private = meta.private;
        }
        j.set_name(meta.name.clone());
        j.total = Some(meta.total);
        j.resumable = true;
    });
}

// Until metadata is available, prefer the supplied trackers. Querying the
// public DHT with a private info hash would disclose it during magnet lookup.
fn allow_dht(private: Option<bool>, link: &str) -> bool {
    private.map_or_else(
        || url::Url::parse(link).is_ok_and(|url| !url.query_pairs().any(|(k, _)| k == "tr")),
        |flag| !flag,
    )
}

async fn session(root: &Path, policy: Policy, allow_dht: bool) -> Result<Arc<Session>> {
    // The isolated test harness and tracker-only installations can suppress
    // public DHT entirely.
    let dht = (allow_dht && std::env::var_os("RILL_TORRENT_NO_DHT").is_none()).then(|| {
        DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }
    });
    let opts = SessionOptions {
        dht,
        disable_upload: !policy.upload,
        ratelimits: LimitsConfig {
            upload_bps: policy.cap,
            download_bps: policy.down,
        },
        listen: None,
        peer_limit: Some(64),
        disable_local_service_discovery: true,
        runtime_worker_threads: Some(4),
        client_name_and_version: Some(format!("Rill {}", env!("CARGO_PKG_VERSION"))),
        ..Default::default()
    };
    Session::new_with_opts(root.to_path_buf(), opts)
        .await
        .map_err(|_| {
            anyhow::anyhow!("Couldn’t start BitTorrent networking. Check your network and retry.")
        })
}

async fn resolve(session: &Arc<Session>, job: &Job, payload: &Path) -> Result<Source> {
    let options = AddTorrentOptions {
        list_only: true,
        output_folder: Some(
            payload
                .to_str()
                .context("Invalid torrent folder")?
                .to_owned(),
        ),
        ..Default::default()
    };
    let answer = time::timeout(
        Duration::from_secs(150),
        session.add_torrent(AddTorrent::from_url(job.url.clone()), Some(options)),
    )
    .await
    .context("No peer returned the torrent details in time. Retry when a peer is available.")?
    .map_err(|_| {
        anyhow::anyhow!("Couldn’t resolve this magnet link. Check its trackers and try again.")
    })?;
    let AddTorrentResponse::ListOnly(list) = answer else {
        bail!("Missing torrent metadata")
    };
    let resolved = source(job, list.torrent_bytes.to_vec(), list.seen_peers)?;
    write_source(job, &resolved.bytes)?;
    Ok(resolved)
}

// Keep the real output directories open without delete sharing until the
// session has stopped. An interrupted download must match its saved manifest.
fn pin_directory(path: &Path) -> Result<fs::File> {
    match fs::create_dir(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let pin = fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let stat = pin.metadata()?;
    ensure!(
        stat.is_dir() && stat.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Expected a regular torrent folder"
    );
    Ok(pin)
}

fn prepare_files(root: &Path, meta: &Manifest) -> Result<Vec<fs::File>> {
    let mut pins = vec![pin_directory(root)?];
    let mut dirs = HashSet::new();
    let mut files = HashSet::new();
    let mut needed = meta.total;
    for (name, length) in &meta.files {
        let mut dir = root.to_path_buf();
        for level in name.parent().into_iter().flat_map(Path::iter) {
            dir.push(level);
            if dirs.insert(dir.clone()) {
                pins.push(pin_directory(&dir)?);
            }
        }
        let path = root.join(name);
        if work::regular(&path)? {
            let existing = fs::metadata(&path)?.len();
            ensure!(
                existing <= *length,
                "A partial torrent file has an unexpected size"
            );
            needed = needed.saturating_sub(existing);
        }
        files.insert(path);
    }
    for dir in dirs.iter().map(PathBuf::as_path).chain([root]) {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            ensure!(
                dirs.contains(&path) || files.contains(&path),
                "Unexpected item in torrent staging folder"
            );
        }
    }
    ensure!(
        crate::destination::free_space(root).is_none_or(|free| free >= needed),
        "Not enough space for the remaining torrent files"
    );
    Ok(pins)
}

enum Exit {
    Complete,
    Pause,
    Reconnect,
}

async fn pump(
    session: &Arc<Session>,
    source: &Source,
    payload: &Path,
    live: &Live,
    policies: &mut watch::Receiver<Policy>,
    initial: Policy,
    cancel: &CancellationToken,
) -> Result<Exit> {
    let options = AddTorrentOptions {
        overwrite: true, // Only inside our per-job, pre-checked staging directory.
        output_folder: Some(
            payload
                .to_str()
                .context("Invalid torrent folder")?
                .to_owned(),
        ),
        initial_peers: Some(source.peers.clone()),
        ..Default::default()
    };
    let handle = session
        .add_torrent(AddTorrent::from_bytes(source.bytes.clone()), Some(options))
        .await
        .map_err(|_| {
            anyhow::anyhow!("Couldn’t open the torrent data. Check the save folder and free space.")
        })?
        .into_handle()
        .context("Missing torrent handle")?;
    let base = live.get().torrent.map_or(0, |t| t.uploaded);
    let mut tick = time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(Exit::Pause),
            update = policies.changed() => {
                if update.is_err() {return Ok(Exit::Pause);}
                let policy = *policies.borrow_and_update();
                // Permission is a session property. Stop all old peers before
                // reconnecting under the new permission. Caps change in place.
                if policy.upload != initial.upload { return Ok(Exit::Reconnect); }
                session.ratelimits.set_upload_bps(policy.cap);
                session.ratelimits.set_download_bps(policy.down);
            }
            _ = tick.tick() => {}
        }
        let stats = handle.stats();
        ensure!(
            stats.error.is_none() && !matches!(stats.state, TorrentStatsState::Error),
            "Torrent stopped. Check available disk space and retry."
        );
        let checking = matches!(stats.state, TorrentStatsState::Initializing { .. });
        let peers = stats
            .live
            .as_ref()
            .map_or(0, |s| s.snapshot.peer_stats.live as usize);
        live.update(|j| {
            j.connections = peers;
            if let Some(t) = j.torrent.as_mut() {
                t.uploaded = base.saturating_add(stats.uploaded_bytes);
                t.up_speed = stats.live.as_ref().map_or(0, |s| s.upload_speed.as_bytes());
            }
            j.total = Some(stats.total_bytes);
            if !checking {
                j.done = stats.progress_bytes.min(stats.total_bytes);
            }
            j.status = if stats.finished {
                Status::Verifying
            } else if checking {
                Status::Connecting
            } else {
                Status::Downloading
            };
            j.note = if checking {
                Some("Checking saved pieces".into())
            } else if !stats.finished && peers == 0 {
                Some("Waiting for peers".into())
            } else {
                None
            };
        });
        if stats.finished {
            return Ok(Exit::Complete);
        }
    }
}

fn publish(job: Job, meta: Manifest, payload: PathBuf) -> Result<Published> {
    let size = meta.files.iter().map(|(_, size)| *size).sum();
    for (relative, expected) in &meta.files {
        let file = payload.join(relative);
        ensure!(
            work::regular(&file)? && fs::metadata(&file)?.len() == *expected,
            "A torrent file is missing or incomplete"
        );
    }
    if meta.multi {
        work::publish_folder(&job, &payload, &meta.name, size)
    } else {
        let dest = job.temp().join("torrent.bin");
        ensure!(
            !work::regular(&dest)?,
            "A staged torrent is already waiting to be saved"
        );
        storage::retry_lock(|| fs::rename(payload.join(&meta.files[0].0), &dest))?;
        work::publish(&job, &dest, &meta.name, None)
    }
}

pub(crate) async fn download(
    job: &Job,
    live: &Live,
    control: Control,
    cancel: &CancellationToken,
) -> Result<Option<Published>> {
    let payload = job.temp().join("torrent-data");
    let info = job.torrent.as_ref().context("Invalid torrent job")?;
    let mut src = cached_source(job)?
        .map(|bytes| source(job, bytes, vec![]))
        .transpose()?;
    ensure!(
        src.is_some() || !info.from_file,
        "The saved torrent metadata is missing. Choose the .torrent file again."
    );
    if let Some(s) = &src {
        describe(live, &s.meta);
        let recovered = live.get();
        if let Some(receipt) = work::receipt(&recovered) {
            return Ok(Some(receipt));
        }
        if let Some((staged, name)) = work::awaiting_publish(&recovered) {
            let size = s.meta.files.iter().map(|(_, size)| *size).sum();
            return tokio::task::spawn_blocking(move || {
                if recovered.torrent.as_ref().is_some_and(|t| t.multi) {
                    work::publish_folder(&recovered, &staged, &name, size)
                } else {
                    work::publish(&recovered, &staged, &name, None)
                }
            })
            .await?
            .map(Some);
        }
        // A crash can occur after moving a single file and before writing
        // the receipt. Return it to the piece checker, never trust its size.
        let pending = job.temp().join("torrent.bin");
        if !s.meta.multi && work::regular(&pending)? {
            let _root = pin_directory(&payload)?;
            let partial = payload.join(&s.meta.files[0].0);
            ensure!(
                !work::regular(&partial)?,
                "Conflicting torrent partial files"
            );
            storage::retry_lock(|| fs::rename(&pending, &partial))?;
        }
    }
    let mut changes = control.0.subscribe();
    loop {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let policy = *changes.borrow_and_update();
        live.update(|j| {
            j.stop(Status::Connecting);
            j.resumable = true;
            j.note = Some(
                if src.is_some() {
                    "Checking saved pieces"
                } else {
                    "Looking for torrent details"
                }
                .into(),
            );
        });
        let session = session(
            &payload,
            policy,
            allow_dht(src.as_ref().map(|s| s.meta.private), &job.url),
        )
        .await?;
        let mut pins = Vec::new();
        let result: Result<Exit> = async {
            if src.is_none() {
                let obtained = tokio::select! {
                    _ = cancel.cancelled() => return Ok(Exit::Pause),
                    result = resolve(&session, job, &payload) => result?,
                };
                describe(live, &obtained.meta);
                let private = obtained.meta.private;
                src = Some(obtained);
                let want_dht = !private && std::env::var_os("RILL_TORRENT_NO_DHT").is_none();
                if session.get_dht().is_some() != want_dht {
                    return Ok(Exit::Reconnect);
                }
            }
            let source = src.as_ref().context("Missing torrent details")?;
            let (root, manifest) = (payload.clone(), source.meta.clone());
            pins = tokio::task::spawn_blocking(move || prepare_files(&root, &manifest)).await??;
            if cancel.is_cancelled() {
                return Ok(Exit::Pause);
            }
            if changes.borrow().upload != policy.upload {
                return Ok(Exit::Reconnect);
            }
            pump(
                &session,
                source,
                &payload,
                live,
                &mut changes,
                policy,
                cancel,
            )
            .await
        }
        .await;
        session.stop().await;
        drop(session);
        drop(pins);
        if cancel.is_cancelled() {
            return Ok(None);
        }
        match result? {
            Exit::Reconnect => continue,
            Exit::Pause => return Ok(None),
            Exit::Complete => break,
        }
    }
    let finished = live.get();
    let meta = src.context("Missing torrent details")?.meta;
    tokio::task::spawn_blocking(move || publish(finished, meta, payload))
        .await?
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::allow_dht;

    #[test]
    fn magnet_uses_its_tracker_until_metadata_confirms_it_is_public() {
        let plain = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789";
        let tracked = format!("{plain}&tr=https%3A%2F%2Ftracker.invalid%2Fa");
        assert!(!allow_dht(None, &tracked));
        assert!(allow_dht(None, plain));
        assert!(!allow_dht(Some(true), &tracked));
        assert!(!allow_dht(Some(true), plain));
        assert!(allow_dht(Some(false), &tracked));
        assert!(allow_dht(Some(false), plain));
    }
}
