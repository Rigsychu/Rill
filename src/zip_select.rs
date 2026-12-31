//! Selective ZIP downloads. Only the native side handles archive offsets, file
//! names and checksums. The picker returns an opaque preview ticket and indices.
mod directory;
mod remote;
mod transfer;

pub(crate) use directory::{local_entries, package, unpack_local};

use crate::{http::Pool, links, names};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
pub(crate) use transfer::download;
use uuid::Uuid;

const MAX_RECORDS: usize = 10_000;
const MAX_DIRECTORY: u64 = 8 * 1024 * 1024;
const MAX_PATH: usize = 1024;
const MAX_SELECTION: usize = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub ticket: Uuid,
    pub indices: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub ticket: Uuid,
    pub size: u64,
    pub entries: Vec<Item>,
    pub skipped: usize,
}

#[derive(Debug, Serialize)]
pub struct Item {
    pub index: usize,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub compressed: u64,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub index: usize,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub compressed: u64,
    method: u16,
    flags: u16,
    crc32: u32,
    offset: u64,
    // Next local header or the start of the central directory.
    limit: u64,
    // Identity is a digest. Never persist the redirect target or raw ETag.
    archive: u64,
    version: String,
}

fn safe_leaf(path: &str) -> Option<&str> {
    if path.len() > MAX_PATH
        || path.split(['/', '\\']).any(|part| {
            part.is_empty() || matches!(part, "." | "..") || names::sanitize(part) != part
        })
    {
        return None;
    }
    path.rsplit(['/', '\\']).next()
}

impl Entry {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.index < MAX_RECORDS
                && safe_leaf(&self.path) == Some(self.name.as_str())
                && self.version.len() == 64
                && self.version.bytes().all(|b| b.is_ascii_hexdigit())
                && self.flags & !0x080e == 0
                && match self.method {
                    0 => self.size == self.compressed,
                    8 => self.compressed > 0,
                    _ => false,
                }
                && self.size <= i64::MAX as u64
                && self.archive <= i64::MAX as u64
                && self.limit < self.archive
                && self
                    .offset
                    .checked_add(30 + self.path.len() as u64)
                    .and_then(|start| start.checked_add(self.compressed))
                    .is_some_and(|end| end <= self.limit),
            "Invalid ZIP entry. Preview the archive again."
        );
        Ok(())
    }
}

struct Input {
    ticket: Uuid,
    created: Instant,
    url: String,
    // Only a direct URL's strong ETag, in the bounded in-memory preview.
    // Neither this tag nor a redirect target belongs in a saved job.
    tag: Option<String>,
    entries: Vec<Entry>,
}

static INPUTS: Mutex<VecDeque<Input>> = Mutex::new(VecDeque::new());
// Keep the total number of in-flight directory buffers bounded too.
static PREVIEWS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn inputs() -> std::sync::MutexGuard<'static, VecDeque<Input>> {
    let mut inputs = INPUTS.lock().unwrap_or_else(|e| e.into_inner());
    inputs.retain(|i| i.created.elapsed() < Duration::from_secs(30 * 60));
    inputs
}

pub async fn inspect(pool: &Pool, url: &str) -> Result<Preview> {
    let url = links::normalize(url)?;
    let _slot = PREVIEWS
        .try_acquire()
        .context("Two ZIP previews are already in progress")?;
    let (remote, entries, skipped) = directory::read(pool, &url).await?;
    ensure!(
        !entries.is_empty(),
        "This ZIP contains no supported regular files. Choose an unencrypted ZIP with stored or Deflate files."
    );
    let ticket = Uuid::new_v4();
    let preview = Preview {
        ticket,
        size: remote.size,
        entries: entries
            .iter()
            .map(|entry| Item {
                index: entry.index,
                path: entry.path.clone(),
                name: entry.name.clone(),
                size: entry.size,
                compressed: entry.compressed,
                method: if entry.method == 0 {
                    "Stored"
                } else {
                    "Deflate"
                }
                .into(),
            })
            .collect(),
        skipped,
    };
    let mut items = inputs();
    if items.len() >= 4 {
        items.pop_front();
    }
    items.push_back(Input {
        ticket,
        created: Instant::now(),
        tag: remote.direct_tag(&url),
        url,
        entries,
    });
    Ok(preview)
}

pub fn selected(url: &str, selection: &Selection) -> Result<Vec<Entry>> {
    ensure!(
        (1..=MAX_SELECTION).contains(&selection.indices.len()),
        "Select between 1 and {MAX_SELECTION} ZIP files"
    );
    let url = links::normalize(url)?;
    let items = inputs();
    let source = items
        .iter()
        .find(|item| item.ticket == selection.ticket && item.url == url)
        .context("The ZIP preview expired or the link changed. Preview it again.")?;
    let mut seen = HashSet::new();
    selection
        .indices
        .iter()
        .map(|&index| {
            ensure!(seen.insert(index), "Select each ZIP file only once");
            source
                .entries
                .get(index)
                .cloned()
                .context("Unknown ZIP entry")
        })
        .collect()
}
