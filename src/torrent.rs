//! User-confirmed BitTorrent jobs share the ordinary Rill queue. The native
//! picker retains the source bytes until confirmation. The WebView receives
//! only a short-lived ticket and validated relative names, never a local file-read
//! primitive. File selections refer to that ticket's non-padding entries.
pub(crate) mod metadata;
mod runner;
mod selection;
#[cfg(unix)]
mod unix;
pub(crate) use runner::fusion_session;
pub(crate) use runner::{Control, download, retryable};
pub use runner::{cancel_magnet_preview, preview_magnet};

use crate::{destination, links, model::Job, privacy, storage, work};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_META: u64 = 8 * 1024 * 1024;
const TICKET_AGE: Duration = Duration::from_secs(30 * 60);
const TICKET_LIMIT: usize = 8;
const SOURCE: &str = "source.torrent.dpapi";
const DATA: &str = "torrent-data";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    pub hash: String,
    /// Published files, including any selected zero-byte members.
    pub files: usize,
    pub available: usize,
    /// Indices in the non-padding preview, omitted for the full torrent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Vec<usize>>,
    pub multi: bool,
    pub private: bool,
    /// Explicit permission to expand discovery for this unresolved magnet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub public_search: bool,
    pub uploaded: u64,
    pub up_speed: u64,
    pub from_file: bool,
    /// Live peer payload for the current session, separate from verified files.
    #[serde(skip)]
    pub(crate) fetched: u64,
    /// Estimated transfer bytes left, including any required shared pieces.
    #[serde(skip)]
    pub(crate) remaining: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct Draft {
    pub(crate) info: Info,
    pub(crate) url: String,
    pub(crate) name: String,
    pub(crate) size: Option<u64>,
}

struct Input {
    ticket: Uuid,
    created: Instant,
    data: Arc<Vec<u8>>,
    sizes: Vec<u64>,
    draft: Draft,
}

static INPUTS: Mutex<VecDeque<Input>> = Mutex::new(VecDeque::new());

fn inputs() -> std::sync::MutexGuard<'static, VecDeque<Input>> {
    let mut items = INPUTS.lock().unwrap_or_else(|p| p.into_inner());
    items.retain(|item| item.created.elapsed() < TICKET_AGE);
    items
}

pub(crate) fn magnet(value: &str) -> Result<(String, String, String)> {
    metadata::magnet(value)
}

fn is_magnet(value: &str) -> bool {
    value
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("magnet:"))
}

/// Only the app's confirmation route accepts magnet URIs. Capture, direct
/// transfers and media extraction keep their original HTTP(S)-only contract.
pub fn confirmation(value: &str) -> Result<String> {
    let value = value.trim();
    if is_magnet(value) {
        return Ok(magnet(value)?.0);
    }
    links::normalize(value)
}

/// File activation is restricted to local .torrent files passed by the OS.
/// Browser requests and arbitrary WebView strings never take this route.
pub fn launch_file(raw: &str) -> Result<String> {
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    validate_path(&path)?;
    let text = path
        .to_str()
        .context("This torrent path isn't valid Unicode")?;
    ensure!(text.len() <= 16000, "Torrent path is too long");
    Ok(format!("torrent-file:{text}"))
}

fn validate_path(path: &Path) -> Result<()> {
    destination::check_syntax(path.parent().context("Choose a local .torrent file")?)?;
    ensure!(
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
            && path
                .file_name()
                .and_then(|e| e.to_str())
                .is_some_and(|s| cfg!(unix) || !s.contains(':'))
            && work::regular(path)?,
        "Choose a regular .torrent file"
    );
    Ok(())
}

pub fn preview(path: &Path) -> Result<Value> {
    validate_path(path)?;
    let data = read_limited(path, MAX_META)?;
    let meta = metadata::parse(&data)?;
    Ok(remember(data, meta, None))
}

fn remember(data: Vec<u8>, meta: metadata::Manifest, magnet: Option<String>) -> Value {
    let ticket = Uuid::new_v4();
    let sizes: Vec<_> = meta.files.iter().map(|f| f.size).collect();
    let size = sizes.iter().sum::<u64>();
    let entries = meta
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            json!({
                "index": index,
                "path": file.path.to_string_lossy().replace('\\', "/"),
                "size": file.size
            })
        })
        .collect();
    let from_file = magnet.is_none();
    let mut result = json!({
        "name": meta.name, "size": size, "files": meta.files.len(), "ticket": ticket,
        "private": meta.private, "magnet": !from_file
    });
    result["entries"] = Value::Array(entries);
    let draft = Draft {
        url: magnet.unwrap_or_else(|| format!("magnet:?xt=urn:btih:{}", meta.hash)),
        name: meta.name,
        size: Some(size),
        info: Info {
            hash: meta.hash,
            multi: meta.multi,
            files: meta.files.len(),
            available: meta.files.len(),
            from_file,
            private: meta.private,
            ..Info::default()
        },
    };
    let mut queue = inputs();
    if queue.len() == TICKET_LIMIT {
        queue.pop_front();
    }
    queue.push_back(Input {
        ticket,
        created: Instant::now(),
        data: Arc::new(data),
        sizes,
        draft,
    });
    result
}

pub(crate) fn draft(
    raw: &str,
    ticket: Option<Uuid>,
    selected: Option<Vec<usize>>,
) -> Result<Option<Draft>> {
    let input = raw.trim();
    if let Some(ticket) = ticket {
        ensure!(
            input.is_empty(),
            "Choose either a torrent preview or a link"
        );
        let queue = inputs();
        let item = queue
            .iter()
            .find(|item| item.ticket == ticket)
            .context("This torrent preview expired. Preview the files again.")?;
        let mut draft = item.draft.clone();
        if let Some(mut indices) = selected {
            ensure!(
                indices.len() <= item.sizes.len(),
                "Too many torrent files selected"
            );
            indices.sort_unstable();
            selection::validate(&indices, item.sizes.len())?;
            if indices.len() < item.sizes.len() {
                draft.size = Some(indices.iter().map(|&index| item.sizes[index]).sum());
                draft.info.files = indices.len();
                draft.info.selected = Some(indices);
            }
        }
        return Ok(Some(draft));
    }
    ensure!(
        selected.is_none(),
        "Preview the torrent before choosing files"
    );
    if !is_magnet(input) {
        return Ok(None);
    }
    let (url, hash, name) = magnet(input)?;
    Ok(Some(Draft {
        info: Info {
            hash,
            ..Info::default()
        },
        name,
        size: None,
        url,
    }))
}

pub(crate) fn stage_input(job: &Job, ticket: Uuid) -> Result<()> {
    let data = inputs()
        .iter()
        .find(|item| item.ticket == ticket)
        .map(|item| item.data.clone())
        .context("This torrent preview expired. Preview the files again.")?;
    work::prepare(job)?;
    write_source(job, &data)
}

pub(crate) fn consume(ticket: Uuid) {
    inputs().retain(|item| item.ticket != ticket);
}

fn read_limited(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    #[cfg(windows)]
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    #[cfg(windows)]
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };
    let mut bytes = Vec::new();
    #[cfg(windows)]
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .context("Couldn’t open the torrent file")?;
    #[cfg(unix)]
    let file = crate::unix_fs::open_regular(path).context("Couldn’t open the torrent file")?;
    let metadata = file.metadata()?;
    #[cfg(windows)]
    ensure!(
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Choose a regular torrent file"
    );
    ensure!(metadata.len() <= maximum, "Torrent metadata exceeds 8 MB");
    file.take(maximum + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= maximum,
        "Invalid torrent file size"
    );
    Ok(bytes)
}

fn write_source(job: &Job, data: &[u8]) -> Result<()> {
    ensure!(
        data.len() as u64 <= MAX_META,
        "Torrent metadata exceeds 8 MB"
    );
    let path = job.temp().join(SOURCE);
    ensure!(!work::regular(&path)?, "Torrent metadata already exists");
    storage::write_atomic(&path, &privacy::protect(data)?)
}

fn cached_source(job: &Job) -> Result<Option<Vec<u8>>> {
    let path = job.temp().join(SOURCE);
    if !work::regular(&path)? {
        return Ok(None);
    }
    let bytes = read_limited(&path, MAX_META + 65536)?;
    Ok(Some(
        privacy::unprotect(&bytes).context("Couldn’t restore the torrent metadata")?,
    ))
}
