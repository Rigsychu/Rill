//! Read the end record first. An ordinary ZIP needs only the final 22 bytes
//! and its central directory. A comment can push the record back by 65,535
//! bytes. Never allocate based on an unchecked count or advertised file size.
use super::{Entry, MAX_DIRECTORY, MAX_RECORDS, remote::Remote, safe_leaf};
use crate::http::Pool;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
};
use tokio_util::sync::CancellationToken;

const MULTI: &str = "Split ZIP archives are not supported";
const INVALID: &str = "Invalid ZIP directory";
const MISMATCH: &str = "The ZIP entry header does not match the preview";
const SMALL_MEMBER: u64 = 256 * 1024;

// Every caller checks a complete fixed-size record before indexing fields.
fn u16le(data: &[u8], pos: usize) -> u16 {
    u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap())
}

fn u32le(data: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap())
}

fn u64le(data: &[u8], pos: usize) -> u64 {
    u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap())
}

fn take<'a>(data: &mut &'a [u8], count: usize) -> Result<&'a [u8]> {
    let (field, rest) = data
        .split_at_checked(count)
        .context("Truncated ZIP record")?;
    *data = rest;
    Ok(field)
}

struct Index {
    offset: u64,
    size: u64,
    records: u64,
}

impl Index {
    fn validate(&self, end: u64) -> Result<()> {
        ensure!(
            self.size <= MAX_DIRECTORY,
            "The ZIP directory exceeds 8 MiB"
        );
        ensure!(
            self.records <= MAX_RECORDS as u64,
            "The ZIP has over {MAX_RECORDS} entries"
        );
        ensure!(
            self.offset.checked_add(self.size) == Some(end) && self.records * 46 <= self.size,
            INVALID
        );
        Ok(())
    }
}

/// Only accept an end record whose comment runs exactly to the end of the file.
fn find_end(tail: &[u8]) -> Option<usize> {
    (0..=tail.len().checked_sub(22)?).rev().find(|&i| {
        tail[i..].starts_with(b"PK\x05\x06") && i + 22 + u16le(tail, i + 20) as usize == tail.len()
    })
}

/// The backwards search for a comment may have fetched some or all of the
/// ZIP64 records and central directory. Only request the missing prefix.
async fn metadata(remote: &Remote<'_>, tail: &[u8], range: Range<u64>) -> Result<Vec<u8>> {
    let tail_start = remote.size - tail.len() as u64;
    let mut data = if range.start < range.end.min(tail_start) {
        remote.bytes(range.start..range.end.min(tail_start)).await?
    } else {
        Vec::new()
    };
    if range.end > tail_start {
        let start = range.start.saturating_sub(tail_start) as usize;
        data.extend_from_slice(&tail[start..(range.end - tail_start) as usize]);
    }
    Ok(data)
}

async fn locate(remote: &Remote<'_>, tail: &mut Vec<u8>) -> Result<Index> {
    // A nonempty archive needs at least a local header (30 bytes) and a
    // directory record (46 bytes) before the end record. Do not sweep the
    // entire archive looking for a comment, even if the file is very small.
    let maximum = remote
        .size
        .saturating_sub(30 + 46)
        .clamp(22, 22 + u16::MAX as u64);
    let mut len = 22;
    let (eocd, end) = loop {
        if len > tail.len() as u64 {
            let mut prefix = remote
                .bytes(remote.size - len..remote.size - tail.len() as u64)
                .await?;
            prefix.append(tail);
            *tail = prefix;
        }
        if let Some(i) = find_end(tail) {
            break (&tail[i..i + 22], remote.size - len + i as u64);
        }
        ensure!(
            len < maximum,
            "This link does not contain a readable ZIP directory"
        );
        len = if len < 160 { len + 46 } else { len * 4 }.min(maximum);
    };
    let disks = u32le(eocd, 4);
    let here = u16le(eocd, 8);
    let records = u16le(eocd, 10);
    let size = u32le(eocd, 12);
    let offset = u32le(eocd, 16);
    ensure!(disks == 0 && here == records, MULTI);
    let basic = Index {
        offset: offset.into(),
        size: size.into(),
        records: records.into(),
    };
    if records != u16::MAX
        && size != u32::MAX
        && offset != u32::MAX
        && basic.offset + basic.size == end
    {
        basic.validate(end)?;
        return Ok(basic);
    }

    // ZIP64 locator immediately precedes the ordinary end record. Some
    // writers emit it even when all fields fit the original representation.
    let locator = end.checked_sub(20).context(INVALID)?;
    let header = metadata(remote, tail, locator..end).await?;
    ensure!(header.starts_with(b"PK\x06\x07"), INVALID);
    ensure!(u32le(&header, 4) == 0 && u32le(&header, 16) == 1, MULTI);
    let start = u64le(&header, 8);
    ensure!(start.checked_add(56).is_some_and(|v| v <= locator), INVALID);
    let large = metadata(remote, tail, start..start + 56).await?;
    ensure!(
        large.starts_with(b"PK\x06\x06") && u64le(&large, 4) == locator - start - 12,
        INVALID
    );
    ensure!(
        u64le(&large, 16) == 0 && u64le(&large, 24) == u64le(&large, 32),
        MULTI
    );
    let index = Index {
        records: u64le(&large, 32),
        size: u64le(&large, 40),
        offset: u64le(&large, 48),
    };
    ensure!(
        (records == u16::MAX || basic.records == index.records)
            && (size == u32::MAX || basic.size == index.size)
            && (offset == u32::MAX || basic.offset == index.offset),
        INVALID
    );
    index.validate(start)?;
    Ok(index)
}

/// The ZIP64 extra field stores only the values represented by sentinels
/// in the fixed header, in uncompressed/compressed/offset/disk order.
fn lengths(
    mut extra: &[u8],
    size: u32,
    compressed: u32,
    offset: u32,
    disk: u16,
) -> Result<(u64, u64, u64)> {
    if ![size, compressed, offset].contains(&u32::MAX) && disk != u16::MAX {
        ensure!(disk == 0, MULTI);
        return Ok((size.into(), compressed.into(), offset.into()));
    }
    let mut data = loop {
        let field = take(&mut extra, 4)?;
        let body = take(&mut extra, u16le(field, 2) as usize)?;
        if u16le(field, 0) == 1 {
            break body;
        }
    };
    let mut resolve = |value: u32| -> Result<u64> {
        if value == u32::MAX {
            Ok(u64le(take(&mut data, 8)?, 0))
        } else {
            Ok(value.into())
        }
    };
    let values = (resolve(size)?, resolve(compressed)?, resolve(offset)?);
    let disk = if disk == u16::MAX {
        u32le(take(&mut data, 4)?, 0)
    } else {
        disk.into()
    };
    ensure!(disk == 0, MULTI);
    Ok(values)
}

fn parse(
    mut data: &[u8],
    index: &Index,
    archive: u64,
    version: &str,
) -> Result<(Vec<Entry>, usize)> {
    let mut entries = Vec::new();
    let mut offsets = Vec::with_capacity(index.records as usize + 1);
    let mut skipped = 0;
    for _ in 0..index.records {
        let header = take(&mut data, 46)?;
        ensure!(header.starts_with(b"PK\x01\x02"), INVALID);
        let path = take(&mut data, u16le(header, 28) as usize)?;
        let extra = take(&mut data, u16le(header, 30) as usize)?;
        take(&mut data, u16le(header, 32) as usize)?;
        let (size, compressed, offset) = lengths(
            extra,
            u32le(header, 24),
            u32le(header, 20),
            u32le(header, 42),
            u16le(header, 34),
        )?;
        ensure!(offset < index.offset, INVALID);
        offsets.push(offset);
        let attrs = u32le(header, 38);
        let kind = attrs >> 28;
        if path.ends_with(b"/") || path.ends_with(b"\\") || attrs & 0x10 != 0 || kind == 4 {
            // Empty directories are implicit. Count unsafe entries as skipped
            // even if a link or non-empty file also claims to be a directory.
            if !matches!(kind, 0 | 4)
                || attrs & 0x448 != 0
                || size != 0
                || u16le(header, 8) & !0x080e != 0
                || !matches!(u16le(header, 10), 0 | 8)
                || std::str::from_utf8(path)
                    .ok()
                    .and_then(|p| safe_leaf(p.strip_suffix(['/', '\\']).unwrap_or(p)))
                    .is_none()
            {
                skipped += 1;
            }
            continue;
        }
        // Neither symlinks, special Unix files, nor Windows reparse points
        // are regular files. A path is for display and matching only.
        skipped += 1;
        if !matches!(kind, 0 | 8) || attrs & 0x448 != 0 {
            continue;
        }
        let Ok(path) = std::str::from_utf8(path) else {
            continue;
        };
        let Some(name) = safe_leaf(path) else {
            continue;
        };
        let entry = Entry {
            index: entries.len(),
            path: path.into(),
            name: name.into(),
            size,
            compressed,
            method: u16le(header, 10),
            flags: u16le(header, 8),
            crc32: u32le(header, 16),
            offset,
            limit: index.offset,
            archive,
            version: version.into(),
        };
        if entry.validate().is_ok() {
            entries.push(entry);
            skipped -= 1;
        }
    }
    ensure!(data.is_empty(), INVALID);
    // Bound even a selected entry by the next record, including entries
    // skipped from the list. Central directory order need not be file order.
    offsets.push(index.offset);
    offsets.sort_unstable();
    ensure!(
        offsets.windows(2).all(|w| w[0] < w[1]),
        "Overlapping ZIP entries"
    );
    for entry in &mut entries {
        entry.limit = offsets[offsets.partition_point(|&offset| offset <= entry.offset)];
        entry.validate()?;
    }
    Ok((entries, skipped))
}

pub(super) async fn read<'a>(pool: &'a Pool, url: &str) -> Result<(Remote<'a>, Vec<Entry>, usize)> {
    let (remote, mut tail) = Remote::open(pool, url, None).await?;
    let index = locate(&remote, &mut tail).await?;
    let data = metadata(&remote, &tail, index.offset..index.offset + index.size).await?;
    let (entries, skipped) = parse(&data, &index, remote.size, &remote.version)?;
    Ok((remote, entries, skipped))
}

pub(super) enum Member<'a> {
    Combined(Remote<'a>),
    Separate(Remote<'a>, Range<u64>),
}

/// Probe before hashing a saved prefix. Only a fresh, small member whose
/// minimum record size fills its slot can defer its header to the data GET.
pub(super) async fn member<'a>(
    pool: &'a Pool,
    url: &str,
    entry: &Entry,
    fresh: bool,
) -> Result<Member<'a>> {
    if fresh
        && (1..=SMALL_MEMBER).contains(&entry.compressed)
        && entry.offset + 30 + entry.path.len() as u64 + entry.compressed == entry.limit
        && let Some(remote) = Remote::from_preview(pool, url, entry)
    {
        return Ok(Member::Combined(remote));
    }
    let (remote, span) = probe_member(pool, url, entry).await?;
    Ok(Member::Separate(remote, span))
}

async fn probe_member<'a>(
    pool: &'a Pool,
    url: &str,
    entry: &Entry,
) -> Result<(Remote<'a>, Range<u64>)> {
    // Local extra fields can differ from the central directory. Read the
    // exact header before requesting a payload or its remaining suffix.
    let after_name = entry.offset + 30 + entry.path.len() as u64;
    let (remote, header) = Remote::open(pool, url, Some(entry.offset..after_name)).await?;
    ensure!(
        entry.archive == remote.size && entry.version == remote.version,
        "The ZIP changed since the preview. Preview it again."
    );
    let span = member_span(&header, entry, after_name)?;
    let extra = if u32le(&header, 22) == u32::MAX || u32le(&header, 18) == u32::MAX {
        remote.bytes(after_name..span.start).await?
    } else {
        Vec::new()
    };
    check_member(&header, &extra, entry)?;
    Ok((remote, span))
}

impl Member<'_> {
    pub(super) async fn stream(
        self,
        entry: &Entry,
        done: u64,
        mut write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let (remote, span) = match self {
            Self::Separate(remote, span) => (remote, span),
            Self::Combined(remote) => {
                // The verified checkpoint wins over any stale queue progress.
                if done == 0 && combined(&remote, entry, &mut write).await? {
                    return Ok(());
                }
                probe_member(remote.pool, &remote.url, entry).await?
            }
        };
        if done < entry.compressed {
            remote.stream(span.start + done..span.end, write).await?;
        }
        Ok(())
    }
}

async fn combined(
    remote: &Remote<'_>,
    entry: &Entry,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<bool> {
    // Only buffer the header. A pause or a short response can still
    // checkpoint the payload at the exact compressed byte received.
    let header_len = 30 + entry.path.len();
    let mut header = Vec::with_capacity(header_len);
    remote
        .try_combined(entry.offset..entry.limit, |mut bytes| {
            if header.len() < header_len {
                let n = (header_len - header.len()).min(bytes.len());
                header.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if header.len() == header_len {
                    member_span(&header, entry, entry.offset + header_len as u64)?;
                    check_member(&header, &[], entry)?;
                }
            }
            if !bytes.is_empty() {
                write(bytes)?;
            }
            Ok(())
        })
        .await
}

fn member_span(header: &[u8], entry: &Entry, after_name: u64) -> Result<Range<u64>> {
    ensure!(
        header.starts_with(b"PK\x03\x04")
            && u16le(header, 6) == entry.flags
            && u16le(header, 8) == entry.method
            && u16le(header, 26) as usize == entry.path.len()
            && &header[30..] == entry.path.as_bytes(),
        MISMATCH
    );
    let start = after_name + u16le(header, 28) as u64;
    let end = start.checked_add(entry.compressed).context(MISMATCH)?;
    ensure!(
        end <= entry.limit,
        "ZIP member crosses another file boundary"
    );
    Ok(start..end)
}

fn check_member(header: &[u8], extra: &[u8], entry: &Entry) -> Result<()> {
    let (size, compressed, _) = lengths(extra, u32le(header, 22), u32le(header, 18), 0, 0)?;
    let descriptor = entry.flags & 8 != 0;
    let matches = |actual: u64, expected: u64| actual == expected || (descriptor && actual == 0);
    ensure!(
        matches(size, entry.size)
            && matches(compressed, entry.compressed)
            && matches(u32le(header, 14).into(), entry.crc32.into()),
        MISMATCH
    );
    Ok(())
}

/// A recipe accepts only ordinary single-volume archives. Inspect a bounded
/// tail and directory before allocating output or starting decompression.
pub(crate) fn local_entries(mut file: &File, digest: &str) -> Result<Vec<Entry>> {
    let size = file.metadata()?.len();
    let start = size.saturating_sub(22 + u16::MAX as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (size - start) as usize];
    file.read_exact(&mut tail)?;
    let end = find_end(&tail).context(INVALID)?;
    let record = &tail[end..];
    let index = Index {
        offset: u32le(record, 16).into(),
        size: u32le(record, 12).into(),
        records: u16le(record, 10).into(),
    };
    ensure!(
        u32le(record, 4) == 0 && u16le(record, 8) as u64 == index.records,
        MULTI
    );
    index.validate(start + end as u64)?;
    file.seek(SeekFrom::Start(index.offset))?;
    let mut directory = vec![0; index.size as usize];
    file.read_exact(&mut directory)?;
    let (entries, skipped) = parse(&directory, &index, size, digest)?;
    ensure!(
        skipped == 0 && !entries.is_empty(),
        "ZIP extraction requires safe, unencrypted regular files using Stored or Deflate"
    );
    Ok(entries)
}

pub(crate) fn unpack_local(
    mut file: &File,
    entry: &Entry,
    output: &mut File,
    cancel: &CancellationToken,
) -> Result<()> {
    entry.validate()?;
    file.seek(SeekFrom::Start(entry.offset))?;
    let mut header = vec![0; 30 + entry.path.len()];
    file.read_exact(&mut header)?;
    let name_end = entry.offset + header.len() as u64;
    let span = member_span(&header, entry, name_end)?;
    let mut extra = vec![0; (span.start - name_end) as usize];
    file.read_exact(&mut extra)?;
    check_member(&header, &extra, entry)?;
    super::transfer::decode(file.take(entry.compressed), entry, output, cancel)
}

/// Core packages use ordinary single-volume ZIPs. Reuse the same bounds,
/// path checks and local-header validation as the remote ZIP picker. Never
/// extract a path here. The installer decides which files may be written.
pub(crate) fn package(
    data: &[u8],
    digest: &str,
    max_files: usize,
    mut remaining: u64,
    mut visit: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<()> {
    let end = data.len().checked_sub(22).context(INVALID)?;
    let tail = &data[end..];
    ensure!(find_end(tail) == Some(0) && u32le(tail, 4) == 0, INVALID);
    let index = Index {
        offset: u32le(tail, 16).into(),
        size: u32le(tail, 12).into(),
        records: u16le(tail, 10).into(),
    };
    index.validate(end as u64)?;
    ensure!(
        u16le(tail, 8) as u64 == index.records && index.records <= max_files as u64,
        INVALID
    );
    let (entries, skipped) = parse(
        &data[index.offset as usize..end],
        &index,
        data.len() as u64,
        digest,
    )?;
    ensure!(
        skipped == 0 && entries.len() as u64 == index.records,
        INVALID
    );
    for entry in entries {
        remaining = remaining
            .checked_sub(entry.size)
            .context("Package exceeds the unpacked size limit")?;
        let start = entry.offset as usize;
        let name_end = start + 30 + entry.path.len();
        let header = &data[start..name_end]; // bounded by Entry::validate
        let span = member_span(header, &entry, name_end as u64)?;
        check_member(header, &data[name_end..span.start as usize], &entry)?;
        let raw = &data[span.start as usize..span.end as usize];
        let mut decoded = Vec::new();
        let bytes = if entry.method == 8 {
            let mut decoder = flate2::read::DeflateDecoder::new(raw);
            (&mut decoder)
                .take(entry.size + 1)
                .read_to_end(&mut decoded)?;
            ensure!(decoder.total_in() == entry.compressed, MISMATCH);
            decoded.as_slice()
        } else {
            raw
        };
        ensure!(
            bytes.len() as u64 == entry.size && crc32fast::hash(bytes) == entry.crc32,
            MISMATCH
        );
        visit(&entry.path, bytes)?;
    }
    Ok(())
}
