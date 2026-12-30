//! A map describes content, never locations or commands. Only the user chooses
//! where to read source bytes, where to save and which peers to contact.
use super::Plan;
use crate::{checksum, destination, work};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

const MAX_BLOCKS: u64 = 262_144;
const MAX_BLOCK: u64 = 16 << 20;
const MAX_MAP: u64 = 20 << 20;
const DEFAULT_BLOCK: u64 = 1 << 20;

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub size: u64,
    pub sha256: String,
    pub block_size: u64,
    pub blocks: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u8,
    size: u64,
    sha256: String,
    block_size: u64,
    blocks: Vec<String>,
}

pub(super) struct Map {
    pub size: u64,
    pub sha256: String,
    pub width: u64,
    pub hashes: Vec<[u8; 32]>,
}

pub(super) fn open_input(path: &Path) -> Result<File> {
    destination::check_syntax(path)?;
    destination::validate(path.parent().context("Choose a local file")?)?;
    work::for_verification(path)
}

pub(super) fn read_limited(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut file = open_input(path)?.take(max + 1);
    ensure!(
        file.get_ref().metadata()?.len() <= max,
        "Metadata file is too large"
    );
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "Metadata file grew too large");
    Ok(bytes)
}

fn is_map(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("rillmap"))
}

impl Map {
    pub(super) fn load(path: &Path) -> Result<Self> {
        ensure!(is_map(path), "Choose a trusted .rillmap file");
        let raw = read_limited(path, MAX_MAP).context("Could not open the selected block map")?;
        let doc: Document =
            serde_json::from_slice(&raw).map_err(|_| anyhow::anyhow!("Invalid Rill block map"))?;
        ensure!(
            doc.version == 1
                && (64 * 1024..=MAX_BLOCK).contains(&doc.block_size)
                && doc.block_size.is_power_of_two()
                && (1..=MAX_BLOCKS).contains(&doc.size.div_ceil(doc.block_size))
                && doc.blocks.len() as u64 == doc.size.div_ceil(doc.block_size),
            "The block map does not cover exactly one supported file"
        );
        let hashes = doc
            .blocks
            .into_iter()
            .map(|hex| {
                let hex = checksum::normalize(&hex)?;
                let mut hash = [0; 32];
                for (i, byte) in hash.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
                }
                Ok(hash)
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            size: doc.size,
            width: doc.block_size,
            sha256: checksum::normalize(&doc.sha256)?,
            hashes,
        })
    }

    pub fn len(&self, index: usize) -> usize {
        (self.size - index as u64 * self.width).min(self.width) as usize
    }

    fn summary(&self) -> Summary {
        Summary {
            size: self.size,
            sha256: self.sha256.clone(),
            block_size: self.width,
            blocks: self.hashes.len(),
        }
    }
}

impl Plan {
    pub fn inspect(&self) -> Result<Summary> {
        self.clone().pin()
    }

    pub(crate) fn pin(&mut self) -> Result<Summary> {
        let map = Map::load(&self.map)?;
        if let Some(input) = &self.reuse {
            open_input(input).context("Could not open the old file for reuse")?;
        }
        // Pin the whole torrent, including trackers outside its info hash.
        self.torrent_digest = self
            .torrent
            .as_ref()
            .map(|path| super::peers::Source::load(path, map.size).map(|s| s.digest()))
            .transpose()?;
        self.peers = 0;
        self.reused = 0;
        Ok(map.summary())
    }
}

/// Generate a compact, portable SHA-256 map beside an existing file. Never
/// replace an existing map and never publish a half-written one.
pub fn create_map(source: &Path, output: &Path) -> Result<Summary> {
    ensure!(is_map(output), "Save the block map as a .rillmap file");
    destination::check_syntax(output)?;
    let parent = output
        .parent()
        .context("Choose a folder for the block map")?;
    destination::validate(parent)?;
    ensure!(
        !output.try_exists()?,
        "A file with that name already exists"
    );
    let mut file = open_input(source)?;
    let before = file.metadata()?;
    let size = before.len();
    ensure!(
        (1..=MAX_BLOCKS * MAX_BLOCK).contains(&size),
        "Choose a nonempty file up to 4 TiB"
    );
    let block_size = size
        .div_ceil(MAX_BLOCKS)
        .next_power_of_two()
        .max(DEFAULT_BLOCK);
    let count = size.div_ceil(block_size) as usize;
    let mut blocks = Vec::with_capacity(count);
    let mut buf = vec![0; block_size as usize];
    let mut whole = Sha256::new();
    for i in 0..count {
        let n = (size - i as u64 * block_size).min(block_size) as usize;
        let bytes = &mut buf[..n];
        file.read_exact(bytes)?;
        whole.update(&*bytes);
        blocks.push(format!("{:x}", Sha256::digest(&*bytes)));
    }
    let after = file.metadata()?;
    ensure!(
        size == after.len() && before.modified()? == after.modified()?,
        "The source changed during indexing"
    );
    let sha256 = format!("{:x}", whole.finalize());
    let doc = Document {
        version: 1,
        size,
        sha256: sha256.clone(),
        block_size,
        blocks,
    };
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&serde_json::to_vec(&doc)?)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(output).map_err(|e| e.error)?;
    Ok(Summary {
        size,
        sha256,
        block_size,
        blocks: count,
    })
}
