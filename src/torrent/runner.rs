//! One lazy rqbit session per running torrent. There is no web API, persistent
//! peer database, port forwarding, LAN multicast or post-completion seeding.
#[cfg(windows)]
use super::selection::OVERLAP;
#[cfg(unix)]
use super::unix::{Prepared, prepare_files};
use super::{
    Info, cached_source,
    metadata::{self, Manifest},
    selection::Selection,
    write_source,
};
use crate::{
    model::{Job, Live, Settings, Status},
    work::{self, Published, move_new},
};
use anyhow::{Context, Result, bail, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListOnlyResponse,
    ManagedTorrentState, Session, SessionOptions, TorrentStats, TorrentStatsState,
    limits::LimitsConfig,
};
#[cfg(windows)]
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
};
use std::{
    fmt, fs, io,
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{self, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

// Keep peer addresses, tracker queries and library diagnostics out of the
// queue. Only these temporary networking failures participate in auto-retry.
#[derive(Debug)]
enum NetworkFailure {
    Start,
    Discovery,
    Connection,
    MetadataTimeout,
    NoPeers,
    Stalled,
}

impl fmt::Display for NetworkFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "Couldn’t start BitTorrent networking. Check your connection and retry.",
            Self::Discovery => {
                "Couldn’t reach a peer for this magnet. Check the trackers and retry."
            }
            Self::Connection => "Lost contact with torrent peers. Check your connection and retry.",
            Self::MetadataTimeout => {
                "No peer returned the torrent details in time. Retry when a peer is available."
            }
            Self::NoPeers => {
                "No peers provided torrent data. Check the trackers or retry when a seed is online."
            }
            Self::Stalled => "Torrent peers stopped sending data. Check your connection and retry.",
        })
    }
}

impl std::error::Error for NetworkFailure {}

pub(crate) fn retryable(error: &anyhow::Error) -> bool {
    error.is::<NetworkFailure>()
}

fn network_timeout(_debug_name: &str, normal: Duration) -> Duration {
    #[cfg(debug_assertions)]
    if std::env::var_os("RILL_TORRENT_NO_DHT").is_some()
        && let Ok(value) = std::env::var(_debug_name)
        && let Ok(ms) = value.parse::<u64>()
    {
        return Duration::from_millis(ms.max(100)).min(normal);
    }
    normal
}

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
    available: usize,
    size: u64,
    selection: Option<Arc<Selection>>,
    bytes: Vec<u8>,
    peers: Vec<SocketAddr>,
}

impl Source {
    fn verified_size(&self, stats: &TorrentStats) -> Option<u64> {
        if stats.finished {
            return Some(self.size);
        }
        // Piece totals include padding and skipped bytes on both boundaries.
        // Only count verified bytes in the output. Initialization and error
        // states have no per-file counters, so retain the last known value.
        self.meta
            .files
            .iter()
            .map(|file| stats.file_progress.get(file.id).map(|&n| n.min(file.size)))
            .sum()
    }
}

fn checked(bytes: &[u8], hash: &str) -> Result<Manifest> {
    let meta = metadata::parse(bytes)?;
    ensure!(
        hash == meta.hash,
        "Torrent metadata doesn't match the requested download"
    );
    Ok(meta)
}

fn source(info: &Info, bytes: Vec<u8>, peers: Vec<SocketAddr>) -> Result<Source> {
    let mut meta = checked(&bytes, &info.hash)?;
    let available = meta.files.len();
    let selection = if let Some(indices) = &info.selected {
        ensure!(
            meta.multi && indices.len() == info.files && info.available == available,
            "The saved file selection doesn't match this torrent"
        );
        Some(Arc::new(Selection::apply(&mut meta, indices)?))
    } else {
        None
    };
    let size = meta.files.iter().map(|file| file.size).sum();
    Ok(Source {
        meta,
        available,
        size,
        selection,
        bytes,
        peers,
    })
}

fn describe(live: &Live, source: &Source) {
    let meta = &source.meta;
    live.update(|j| {
        if let Some(t) = &mut j.torrent {
            t.files = meta.files.len();
            t.available = source.available;
            t.multi = meta.multi;
            t.private = meta.private;
            t.public_search = false;
        }
        j.set_name(meta.name.clone());
        j.total = Some(source.size);
        j.done = j.done.min(source.size);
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
        .map_err(|_| NetworkFailure::Start.into())
}

/// Fusion only consumes pieces. Never advertise a listener or enable uploads.
pub(crate) async fn fusion_session(root: &Path) -> Result<Arc<Session>> {
    session(
        root,
        Policy {
            upload: false,
            cap: None,
            down: None,
        },
        true,
    )
    .await
}

fn peer_connection_error(error: &anyhow::Error) -> bool {
    use librqbit::Error as PeerError;
    matches!(
        error.downcast_ref::<PeerError>(),
        Some(
            PeerError::Timeout(_)
                | PeerError::PeerDisconnected
                | PeerError::PeerDisconnectedReadingHandshake
                | PeerError::TcpConnect(_)
                | PeerError::UtpConnect(_)
                | PeerError::Connect { .. }
                | PeerError::ReadHandshake(_)
                | PeerError::WriteHandshake(_)
                | PeerError::Read(_)
                | PeerError::Write(_)
        )
    )
}

fn lookup_error(error: anyhow::Error) -> anyhow::Error {
    // librqbit 9.1 reports a closed discovery stream as an untyped error.
    // Do not treat failures validating a returned manifest as a lost peer.
    if error.root_cause().to_string()
        == "input address stream exhausted, no way to discover torrent metainfo"
        || peer_connection_error(&error)
        || error.chain().any(|cause| {
            cause.downcast_ref::<io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::NetworkUnreachable
                        | io::ErrorKind::HostUnreachable
                        | io::ErrorKind::TimedOut
                )
            })
        })
    {
        NetworkFailure::Discovery.into()
    } else {
        anyhow::anyhow!(
            "Couldn’t read the magnet’s torrent details. Check that it is a valid v1 torrent."
        )
    }
}

fn transfer_error(error: &anyhow::Error) -> anyhow::Error {
    if peer_connection_error(error) {
        return NetworkFailure::Connection.into();
    }
    // A generic I/O timeout here may be coming from the local drive.
    // Only retry an explicitly identified peer failure.
    let cause = error.chain().find_map(|e| e.downcast_ref::<io::Error>());
    let message = match cause.map(io::Error::kind) {
        Some(io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded) => {
            "Not enough space for the torrent files. Free some space and retry."
        }
        Some(io::ErrorKind::PermissionDenied) => {
            "Rill can’t access the torrent files. Check the save folder permissions and retry."
        }
        #[cfg(windows)]
        _ if cause.is_some_and(|e| matches!(e.raw_os_error(), Some(32 | 33))) => {
            "A torrent file is in use. Close the other program and retry."
        }
        _ => "Couldn’t read or write the torrent files. Check the save folder and free space.",
    };
    anyhow::anyhow!(message)
}

// Fixed public announce endpoints from ngosang/trackerslist. Only exact
// matches count, never a hostname suffix, custom path or passkey query.
const PUBLIC_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "https://tracker.aburaya.live/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.tracker.cl:1337/announce",
    "udp://exodus.desync.com:6969/announce",
];

fn backup_link(link: &str, approved: bool, public: &[&str]) -> Option<String> {
    let magnet = librqbit::Magnet::parse(link).ok()?;
    let existing = &magnet.trackers;
    if !approved && !existing.iter().all(|url| public.contains(&url.as_str())) {
        return None;
    }
    // Construct a separate request with just the hash and new endpoints.
    // Do not forward the name, original URLs or any other magnet fields.
    let hash = magnet.as_id20()?.as_string();
    let mut out = url::Url::parse(&format!("magnet:?xt=urn:btih:{hash}")).ok()?;
    let mut extra = public
        .iter()
        .filter(|&&url| !existing.iter().any(|s| s == url))
        .take(3)
        .peekable();
    extra.peek()?;
    for url in extra {
        out.query_pairs_mut().append_pair("tr", url);
    }
    Some(out.into())
}

fn backups(link: &str, approved: bool) -> Option<String> {
    if std::env::var_os("RILL_TORRENT_NO_DHT").is_none() {
        return backup_link(link, approved, PUBLIC_TRACKERS);
    }
    #[cfg(debug_assertions)]
    if let Ok(local) = std::env::var("RILL_TEST_PUBLIC_TRACKERS") {
        let endpoints: Vec<_> = local
            .split(',')
            .filter(|s| {
                s.strip_prefix("http://127.0.0.1:")
                    .and_then(|s| s.strip_suffix("/announce"))
                    .and_then(|s| s.parse::<std::num::NonZeroU16>().ok())
                    .is_some()
            })
            .collect();
        return backup_link(link, approved, &endpoints);
    }
    None
}

async fn query(session: &Arc<Session>, link: &str, payload: &Path) -> Result<ListOnlyResponse> {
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
    let answer = session
        .add_torrent(AddTorrent::from_url(link.to_owned()), Some(options))
        .await
        .map_err(lookup_error)?;
    let AddTorrentResponse::ListOnly(list) = answer else {
        bail!("Missing torrent metadata")
    };
    Ok(list)
}

async fn lookup(
    session: &Arc<Session>,
    link: &str,
    payload: &Path,
    job: Option<(&Info, &Live)>,
) -> Result<ListOnlyResponse> {
    ensure!(
        session.get_dht().is_some() || !allow_dht(None, link),
        "This magnet has no trackers and DHT is disabled. Choose a magnet with a tracker."
    );
    // One deadline and cancellation scope for both queries. A slow original
    // peer can still win after we start asking the additional trackers.
    time::timeout(
        network_timeout("RILL_TEST_MAGNET_TIMEOUT_MS", Duration::from_secs(150)),
        async {
            let original = query(session, link, payload);
            tokio::pin!(original);
            let approved = job.is_some_and(|(t, _)| t.public_search);
            if job.is_some_and(|(t, _)| t.private || t.from_file || t.files != 0) {
                return original.await;
            }
            let Some(extra) = backups(link, approved) else {
                return original.await;
            };
            let grace = if approved {
                Duration::ZERO
            } else {
                network_timeout("RILL_TEST_TRACKER_GRACE_MS", Duration::from_secs(15))
            };
            let pending = tokio::select! {
                biased;
                result = &mut original => match result {
                    Err(e) if retryable(&e) => false,
                    other => return other,
                },
                _ = time::sleep(grace) => true,
            };
            if let Some((_, live)) = job {
                live.update(|j| j.note = Some("Trying public trackers".into()));
            }
            let backup = async {
                let list = query(session, &extra, payload).await?;
                if list.info.info().private {
                    if let Some((_, live)) = job {
                        live.update(|j| {
                            if let Some(t) = &mut j.torrent {
                                t.private = true;
                                t.public_search = false;
                            }
                        });
                    }
                    bail!("This torrent is private. Use its original tracker or .torrent file.");
                }
                Ok(list)
            };
            tokio::pin!(backup);
            if !pending {
                return backup.await;
            }
            tokio::select! {
                biased;
                result = &mut original => match result {
                    Err(e) if retryable(&e) => backup.await,
                    other => other,
                },
                result = &mut backup => match result {
                    Err(e) if retryable(&e) => original.await,
                    other => other,
                },
            }
        },
    )
    .await
    .map_err(|_| NetworkFailure::MetadataTimeout)?
}

static PREVIEW: Mutex<Option<CancellationToken>> = Mutex::new(None);

/// A dialog owns one lookup. Closing it or starting a new lookup stops the
/// old peer discovery, without changing permissions on any active transfer.
pub fn cancel_magnet_preview() {
    if let Some(old) = PREVIEW.lock().unwrap_or_else(|p| p.into_inner()).take() {
        old.cancel();
    }
}

/// Explicitly requested metadata lookup. Never queue a job, create payload
/// files, enable uploads or persist tracker data before confirmation.
pub async fn preview_magnet(raw: &str) -> Result<serde_json::Value> {
    let (link, hash, _) = metadata::magnet(raw.trim())?;
    let cancel = CancellationToken::new();
    if let Some(old) = PREVIEW
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .replace(cancel.clone())
    {
        old.cancel();
    }
    let root =
        tempfile::tempdir().context("Couldn't prepare a temporary folder for the preview")?;
    let policy = Policy {
        upload: false,
        cap: None,
        down: None,
    };
    let session = session(root.path(), policy, allow_dht(None, &link)).await?;
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Torrent preview cancelled")),
        result = lookup(&session, &link, root.path(), None) => result,
    };
    session.stop().await;
    let bytes = result?.torrent_bytes.to_vec();
    let meta = checked(&bytes, &hash)?;
    ensure!(!cancel.is_cancelled(), "Torrent preview cancelled");
    Ok(super::remember(bytes, meta, Some(link)))
}

async fn resolve(session: &Arc<Session>, job: &Job, payload: &Path, live: &Live) -> Result<Source> {
    let info = job.torrent.as_ref().context("Invalid torrent job")?;
    let list = lookup(session, &job.url, payload, Some((info, live))).await?;
    let resolved = source(info, list.torrent_bytes.to_vec(), list.seen_peers)?;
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
    pin_existing(path)
}

#[cfg(unix)]
fn pin_existing(path: &Path) -> Result<fs::File> {
    Ok(crate::unix_fs::pin_directory(path)?)
}

#[cfg(windows)]
fn pin_existing(path: &Path) -> Result<fs::File> {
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

/// Prevent replacing a validated leaf with a link between preflight and
/// rqbit's open. Never truncate an interrupted file or follow a reparse point.
#[cfg(windows)]
fn pin_file(path: &Path, expected: u64, pins: &mut Vec<fs::File>) -> Result<u64> {
    let mut options = fs::File::options();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let pin = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            options.create_new(true).write(true).open(path)?
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(work::regular(path)?, "Expected a regular torrent file");
    let existing = pin.metadata()?.len();
    ensure!(
        existing <= expected,
        "A partial torrent file has an unexpected size"
    );
    pins.push(pin);
    Ok(expected - existing)
}

#[cfg(windows)]
struct Prepared {
    _pins: Vec<fs::File>,
}

#[cfg(windows)]
fn prepare_files(root: &Path, meta: &Manifest, overlap: u64) -> Result<Prepared> {
    let stage = root.parent().context("Missing torrent staging folder")?;
    let mut pins = vec![pin_existing(stage)?, pin_directory(root)?];
    // Different members can spell a shared directory differently (e.g.
    // Photos/a.jpg and photos/b.jpg). Compare the pinned directories by
    // their actual on-disk paths while keeping exact file names.
    let mut dirs = HashMap::from([(root.to_path_buf(), root.canonicalize()?)]);
    let mut files = HashSet::new();
    let mut needed = 0;
    let sidecar = stage.join(OVERLAP);
    if overlap > 0 {
        needed += pin_file(&sidecar, overlap, &mut pins)?;
    } else {
        ensure!(!work::regular(&sidecar)?, "Unexpected torrent overlap data");
    }
    for file in &meta.files {
        let mut dir = root.to_path_buf();
        for level in file.path.parent().into_iter().flat_map(Path::iter) {
            dir.push(level);
            if let Entry::Vacant(entry) = dirs.entry(dir.clone()) {
                pins.push(pin_directory(&dir)?);
                entry.insert(dir.canonicalize()?);
            }
        }
        let path = root.join(&file.path);
        needed += pin_file(&path, file.size, &mut pins)?;
        let name = path.file_name().context("Missing torrent filename")?;
        files.insert(dirs[&dir].join(name));
    }
    let dirs: HashSet<_> = dirs.into_values().collect();
    for dir in &dirs {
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
    Ok(Prepared { _pins: pins })
}

enum Exit {
    Complete,
    Pause,
    Reconnect,
}

fn peer_progress(stats: &TorrentStats) -> (u64, Option<u64>) {
    let Some(live) = &stats.live else {
        return (0, None);
    };
    let received = live.snapshot.fetched_bytes;
    // rqbit counts requested blocks as they arrive. Its progress counter
    // advances only after each whole piece is checked and includes resumed
    // pieces. Discount the current session's unverified blocks for ETA only.
    let pending = received.saturating_sub(live.snapshot.downloaded_and_checked_bytes);
    let left = stats.total_bytes.saturating_sub(stats.progress_bytes);
    // A duplicate or a bad piece can make the estimate optimistic. Never
    // indicate completion before all selected pieces have passed verification.
    let remaining = if stats.finished {
        0
    } else {
        left.saturating_sub(pending).max(1)
    };
    (received, Some(remaining))
}

async fn pump(
    session: &Arc<Session>,
    source: &Source,
    _prepared: &Prepared,
    live: &Live,
    policies: &mut watch::Receiver<Policy>,
    initial: Policy,
    cancel: &CancellationToken,
) -> Result<Exit> {
    let job = live.get();
    let payload = job.temp().join(super::DATA);
    // The selected-file storage adapter keeps shared fragments in the
    // staging root, alongside (never within) the publishable folder.
    let output = if source.selection.is_some() {
        payload.parent().context("Missing torrent staging folder")?
    } else {
        &payload
    };
    let options = AddTorrentOptions {
        overwrite: true, // Only inside our per-job, pre-checked staging directory.
        only_files: source
            .selection
            .as_ref()
            .map(|selection| selection.ids.clone()),
        #[cfg(windows)]
        storage_factory: source.selection.as_ref().map(Selection::storage),
        #[cfg(unix)]
        storage_factory: Some(_prepared.storage(source.selection.clone())),
        output_folder: Some(
            output
                .to_str()
                .context("Invalid torrent folder")?
                .to_owned(),
        ),
        initial_peers: Some(source.peers.clone()),
        // When a backup won, rqbit stored only those endpoints in the
        // synthesized metadata. Retain the originals on transfer and resume.
        trackers: if !source.meta.private && job.torrent.as_ref().is_some_and(|t| !t.from_file) {
            let mut originals = librqbit::Magnet::parse(&job.url)?.trackers;
            originals.retain(|s| !source.meta.trackers.contains(s));
            Some(originals)
        } else {
            None
        },
        ..Default::default()
    };
    let handle = session
        .add_torrent(AddTorrent::from_bytes(source.bytes.clone()), Some(options))
        .await
        .map_err(|error| transfer_error(&error))?
        .into_handle()
        .context("Missing torrent handle")?;
    let _preview = crate::http::instant::register_torrent(&job, &handle);
    let base = job.torrent.map_or(0, |t| t.uploaded);
    let stall_timeout = network_timeout("RILL_TEST_TORRENT_STALL_MS", Duration::from_secs(300));
    let mut last_data = None;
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
        if stats.error.is_some() || matches!(stats.state, TorrentStatsState::Error) {
            return Err(handle.with_state(|state| match state {
                ManagedTorrentState::Error(error) => transfer_error(error),
                _ => anyhow::anyhow!("BitTorrent stopped unexpectedly. Retry this download."),
            }));
        }
        let checking = matches!(stats.state, TorrentStatsState::Initializing { .. });
        let peers = stats
            .live
            .as_ref()
            .map_or(0, |s| s.snapshot.peer_stats.live as usize);
        let done = source.verified_size(&stats);
        let (fetched, remaining) = peer_progress(&stats);
        // Only time an active peer search or transfer. Local verification
        // may take a long time and large pieces can span many minutes.
        if stats.live.is_none() || stats.finished {
            last_data = None;
        } else {
            let (previous, since) = last_data.get_or_insert((fetched, time::Instant::now()));
            if *previous != fetched {
                *previous = fetched;
                *since = time::Instant::now();
            } else if since.elapsed() >= stall_timeout {
                return Err(if peers == 0 {
                    NetworkFailure::NoPeers
                } else {
                    NetworkFailure::Stalled
                }
                .into());
            }
        }
        live.update(|j| {
            j.connections = peers;
            if let Some(t) = j.torrent.as_mut() {
                t.fetched = fetched;
                t.remaining = remaining;
                t.uploaded = base.saturating_add(stats.uploaded_bytes);
                t.up_speed = stats.live.as_ref().map_or(0, |s| s.upload_speed.as_bytes());
            }
            j.total = Some(source.size);
            if let Some(done) = done {
                j.done = done;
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
    let size = meta.files.iter().map(|file| file.size).sum();
    for member in &meta.files {
        let file = payload.join(&member.path);
        ensure!(
            work::regular(&file)? && fs::metadata(&file)?.len() == member.size,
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
        move_new(&payload.join(&meta.files[0].path), &dest)?;
        work::publish(&job, &dest, &meta.name, None)
    }
}

pub(crate) async fn download(
    job: &Job,
    live: &Live,
    control: Control,
    cancel: &CancellationToken,
) -> Result<Option<Published>> {
    let payload = job.temp().join(super::DATA);
    let info = job.torrent.as_ref().context("Invalid torrent job")?;
    let mut src = cached_source(job)?
        .map(|bytes| source(info, bytes, vec![]))
        .transpose()?;
    ensure!(
        src.is_some() || !info.from_file,
        "The saved torrent metadata is missing. Choose the .torrent file again."
    );
    if let Some(s) = &src {
        describe(live, s);
        let recovered = live.get();
        if let Some(receipt) = work::receipt(&recovered) {
            return Ok(Some(receipt));
        }
        if let Some((staged, name)) = work::awaiting_publish(&recovered) {
            let size = s.size;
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
            let partial = payload.join(&s.meta.files[0].path);
            ensure!(
                !work::regular(&partial)?,
                "Conflicting torrent partial files"
            );
            move_new(&pending, &partial)?;
        }
    }
    let mut changes = control.0.subscribe();
    let mut uploaded = info.uploaded;
    loop {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        if let Some(source) = &src
            && source.size == 0
        {
            // A nonempty selection of empty files needs no peers or pieces.
            let (root, manifest) = (payload.clone(), source.meta.clone());
            tokio::task::spawn_blocking(move || prepare_files(&root, &manifest, 0)).await??;
            if cancel.is_cancelled() {
                return Ok(None);
            }
            break;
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
            allow_dht(
                src.as_ref()
                    .map(|s| s.meta.private)
                    .or(info.private.then_some(true)),
                &job.url,
            ),
        )
        .await?;
        let mut pins = None;
        let result: Result<Exit> = async {
            if src.is_none() {
                let obtained = tokio::select! {
                    _ = cancel.cancelled() => return Ok(Exit::Pause),
                    result = resolve(&session, job, &payload, live) => result?,
                };
                describe(live, &obtained);
                let private = obtained.meta.private;
                let empty = obtained.size == 0;
                src = Some(obtained);
                let want_dht = !private && std::env::var_os("RILL_TORRENT_NO_DHT").is_none();
                if empty || session.get_dht().is_some() != want_dht {
                    return Ok(Exit::Reconnect);
                }
            }
            let source = src.as_ref().context("Missing torrent details")?;
            let (root, manifest) = (payload.clone(), source.meta.clone());
            let overlap = source.selection.as_ref().map_or(0, |s| s.overlap);
            let prepared = pins.insert(
                tokio::task::spawn_blocking(move || prepare_files(&root, &manifest, overlap))
                    .await??,
            );
            if cancel.is_cancelled() {
                return Ok(Exit::Pause);
            }
            if changes.borrow().upload != policy.upload {
                return Ok(Exit::Reconnect);
            }
            pump(
                &session,
                source,
                prepared,
                live,
                &mut changes,
                policy,
                cancel,
            )
            .await
        }
        .await;
        session.stop().await;
        // Pause and reconnect can arrive between progress ticks. Each session
        // owns just this torrent. After stop its handle retains verified file
        // counts, while only the session retains uploads, even on failure.
        uploaded = uploaded.saturating_add(session.stats_snapshot().counters.uploaded_bytes);
        let done = session.with_torrents(|torrents| {
            let (_, handle) = torrents.next()?;
            src.as_ref()?.verified_size(&handle.stats())
        });
        live.update(|j| {
            if let Some(t) = &mut j.torrent {
                t.uploaded = uploaded;
                t.up_speed = 0;
                t.fetched = 0;
                t.remaining = None;
            }
            if let Some(done) = done {
                j.done = done;
            }
        });
        drop(session);
        #[cfg(unix)]
        if matches!(result, Ok(Exit::Complete)) {
            let prepared = pins.take().context("Torrent files were not prepared")?;
            tokio::task::spawn_blocking(move || prepared.validate()).await??;
        }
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
    use super::{
        NetworkFailure, allow_dht, cancel_magnet_preview, lookup_error, peer_progress,
        preview_magnet, retryable, transfer_error,
    };
    use librqbit::{TorrentStats, TorrentStatsState};
    use std::io;
    use tokio::{
        net::TcpListener,
        time::{Duration, timeout},
    };

    #[test]
    fn only_temporary_peer_failures_are_retryable() {
        let timeout = anyhow::Error::new(NetworkFailure::MetadataTimeout).context("lookup");
        assert!(retryable(&timeout));
        let lost = io::Error::new(io::ErrorKind::ConnectionReset, "private tracker address");
        let error = lookup_error(lost.into());
        assert!(retryable(&error));
        assert!(!format!("{error:#}").contains("private tracker address"));
        assert!(retryable(&transfer_error(
            &librqbit::Error::PeerDisconnected.into()
        )));
        assert!(!retryable(&lookup_error(
            librqbit::Error::WrongInfoHash.into()
        )));
        for kind in [
            io::ErrorKind::TimedOut,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::StorageFull,
        ] {
            let error = transfer_error(&io::Error::from(kind).into());
            assert!(!retryable(&error));
        }
    }

    #[test]
    fn peer_eta_accounts_for_cached_and_in_flight_data_separately() {
        let mut stats = TorrentStats {
            state: TorrentStatsState::Live,
            total_bytes: 100,
            progress_bytes: 60, // 40 resumed bytes, 20 verified in this session
            live: Some(Default::default()),
            file_progress: Vec::new(),
            error: None,
            uploaded_bytes: 0,
            finished: false,
        };
        let snapshot = &mut stats.live.as_mut().unwrap().snapshot;
        snapshot.fetched_bytes = 25;
        snapshot.downloaded_and_checked_bytes = 20;
        assert_eq!(peer_progress(&stats), (25, Some(35)));
        stats.live.as_mut().unwrap().snapshot.fetched_bytes = 120;
        assert_eq!(peer_progress(&stats), (120, Some(1)));
        stats.finished = true;
        assert_eq!(peer_progress(&stats), (120, Some(0)));
        stats.live = None;
        assert_eq!(peer_progress(&stats), (0, None));
    }

    #[test]
    fn backup_search_requires_exact_public_endpoints_or_consent() {
        use super::{PUBLIC_TRACKERS, backup_link};
        let plain = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789";
        let first = PUBLIC_TRACKERS[0];
        let backup = |link: &str, approved| backup_link(link, approved, PUBLIC_TRACKERS);
        let tracked = format!("{plain}&tr={first}&dn=sample");
        let extra = backup(&tracked, false).unwrap();
        let parsed = librqbit::Magnet::parse(&extra).unwrap();
        assert_eq!(parsed.trackers, PUBLIC_TRACKERS[1..4]);
        assert!(!extra.contains("sample"));
        assert!(backup(plain, false).is_some());
        for unknown in [
            "https://unlisted.invalid/announce",
            "udp://open.stealth.si:80/secret",
            "https://tracker.aburaya.live/announce%3Fsecret",
        ] {
            let mixed = format!("{tracked}&tr={unknown}");
            assert!(backup(&mixed, false).is_none());
            let approved = backup(&mixed, true).unwrap();
            assert_eq!(approved, extra);
        }
        assert!(backup_link(&tracked, true, &[first]).is_none());
    }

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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lookup_replacement_and_dismissal_cancel_waiting_trackers() -> anyhow::Result<()> {
        let tracker = TcpListener::bind("127.0.0.1:0").await?;
        let link = format!(
            "magnet:?xt=urn:btih:0123456789012345678901234567890123456789&tr=http://{}/announce",
            tracker.local_addr()?
        );
        let start = || {
            let url = link.clone();
            tokio::spawn(async move { preview_magnet(&url).await })
        };
        let limit = Duration::from_secs(8);
        // Keep both connections open. Only cancellation can finish either
        // lookup without a tracker response or waiting for the timeout.
        let first = start();
        let (_peer1, _) = timeout(limit, tracker.accept()).await??;
        let second = start();
        let (_peer2, _) = timeout(limit, tracker.accept()).await??;
        let err = timeout(limit, first).await??.unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
        cancel_magnet_preview();
        let err = timeout(limit, second).await??.unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
        Ok(())
    }
}
