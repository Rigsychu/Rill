//! Keep the selected member's compressed stream in private staging, so pauses
//! can resume on an exact HTTP byte boundary. Only pass the verified ordinary
//! file back to Rill's common marking and non-replacing publication path.
use super::{Entry, directory};
use crate::{
    destination,
    http::Pool,
    model::{Job, Live, Status},
    work,
};
use anyhow::{Context, Result, ensure};
use flate2::{Decompress, FlushDecompress, Status as Inflate};
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, Write},
    path::PathBuf,
};
use tokio_util::sync::CancellationToken;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

const BLOCK: usize = 128 * 1024;
const CHECKPOINT: u64 = 16 * 1024 * 1024;

struct Partial {
    data: File,
    path: PathBuf,
    side: PathBuf,
    hash: Sha256,
    done: u64,
    saved: u64,
}

impl Partial {
    fn open(job: &Job, entry: &Entry, cancel: &CancellationToken) -> Result<Self> {
        let path = job.temp().join("zip.part");
        let side = job.temp().join("zip.json");
        #[cfg(windows)]
        let mut data = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        #[cfg(unix)]
        let mut data = crate::unix_fs::open_partial(&path)?;
        ensure!(work::regular(&path)?, "Unsafe ZIP staging file");
        // The sidecar contains only a byte count and digest. It cannot select
        // a path, job or version. Hash the prefix with the queue's own metadata.
        let mut hash = Sha256::new();
        hash.update(job.id.as_bytes());
        hash.update(serde_json::to_vec(entry)?);
        let mut done = 0;
        if work::regular(&side)?
            && let Ok((length, digest)) = serde_json::from_reader::<_, (u64, String)>(
                work::for_verification(&side)?.take(256),
            )
            && length <= entry.compressed
            && length <= data.metadata()?.len()
        {
            let mut buffer = vec![0; BLOCK];
            let mut prefix = (&mut data).take(length);
            let mut check = hash.clone();
            loop {
                ensure!(!cancel.is_cancelled(), "Paused");
                let n = prefix.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                check.update(&buffer[..n]);
            }
            if prefix.limit() == 0 && format!("{:x}", check.clone().finalize()) == digest {
                done = length;
                hash = check;
            }
        }
        // A crash may have left bytes beyond the last durable checkpoint.
        data.set_len(done)?;
        data.seek(io::SeekFrom::Start(done))?;
        Ok(Self {
            data,
            path,
            side,
            hash,
            done,
            saved: done,
        })
    }

    fn save(&mut self) -> Result<()> {
        if self.saved != self.done {
            self.data
                .sync_data()
                .context("Could not flush the partial ZIP entry")?;
            let digest = format!("{:x}", self.hash.clone().finalize());
            work::write_json(&self.side, &(self.done, digest))?;
            self.saved = self.done;
        }
        Ok(())
    }

    fn append(&mut self, bytes: &[u8], total: u64, live: &Live) -> Result<()> {
        self.data
            .write_all(bytes)
            .context("Could not save the ZIP entry")?;
        self.hash.update(bytes);
        self.done += bytes.len() as u64;
        live.update(|j| j.done = self.done);
        if self.done < total && self.done - self.saved >= CHECKPOINT {
            self.save()?;
        }
        Ok(())
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn verify(part: &mut Partial, entry: &Entry, cancel: &CancellationToken) -> Result<PathBuf> {
    part.data.rewind()?;
    if entry.method == 0 {
        decode(&part.data, entry, io::sink(), cancel)?;
        return Ok(part.path.clone());
    }
    let mut file = tempfile::Builder::new()
        .prefix("unpacked-")
        .suffix(".part")
        .tempfile_in(part.path.parent().context("Missing staging directory")?)?;
    decode(&part.data, entry, &mut file, cancel)?;
    file.as_file().sync_data()?;
    Ok(file.keep()?.1)
}

pub(super) fn decode(
    source: impl Read,
    entry: &Entry,
    mut output: impl Write,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(BLOCK, source);
    let mut crc = crc32fast::Hasher::new();
    let mut written = 0u64;
    let mut record = |data: &[u8]| -> Result<()> {
        written += data.len() as u64;
        ensure!(
            written <= entry.size,
            invalid("ZIP entry exceeds its declared size")
        );
        crc.update(data);
        output.write_all(data)?;
        Ok(())
    };
    if entry.method == 0 {
        loop {
            ensure!(!cancel.is_cancelled(), "Paused");
            let data = reader.fill_buf()?;
            if data.is_empty() {
                break;
            }
            record(data)?;
            let n = data.len();
            reader.consume(n);
        }
    } else {
        let mut inflater = Decompress::new(false);
        let mut out = vec![0; BLOCK];
        loop {
            ensure!(!cancel.is_cancelled(), "Paused");
            let before_in = inflater.total_in();
            let before_out = inflater.total_out();
            let status = inflater
                .decompress(reader.fill_buf()?, &mut out, FlushDecompress::None)
                .map_err(|_| invalid("Invalid DEFLATE stream in ZIP"))?;
            let used = (inflater.total_in() - before_in) as usize;
            let produced = (inflater.total_out() - before_out) as usize;
            reader.consume(used);
            // Check the output budget before each write, even when a small
            // compressed chunk expands across many output buffers.
            record(&out[..produced])?;
            if status == Inflate::StreamEnd {
                ensure!(
                    inflater.total_in() == entry.compressed,
                    invalid("Trailing data in ZIP entry")
                );
                break;
            }
            ensure!(
                used + produced != 0,
                invalid("Truncated DEFLATE stream in ZIP")
            );
        }
    }
    ensure!(
        written == entry.size,
        invalid("The ZIP entry size is incorrect")
    );
    ensure!(
        crc.finalize() == entry.crc32,
        invalid("ZIP entry CRC-32 mismatch")
    );
    ensure!(!cancel.is_cancelled(), "Paused");
    Ok(())
}

pub(crate) async fn download(
    pool: &Pool,
    job: &Job,
    live: &Live,
    cancel: &CancellationToken,
) -> Result<(PathBuf, String)> {
    let entry = job.zip.as_ref().context("Missing ZIP selection")?;
    let (remote, range) = tokio::select! {
        biased;
        _ = cancel.cancelled() => anyhow::bail!("Paused"),
        r = directory::member(pool, &job.url, entry) => r?,
    };
    let mut part = {
        let (job, entry, cancel) = (job.clone(), entry.clone(), cancel.clone());
        tokio::task::spawn_blocking(move || Partial::open(&job, &entry, &cancel)).await??
    };
    let unpack = if entry.method == 0 { 0 } else { entry.size };
    let required = entry.compressed - part.done + unpack;
    ensure!(
        destination::free_space(&job.folder).is_none_or(|free| free >= required),
        "Not enough space to download and unpack this ZIP file"
    );
    live.update(|j| {
        j.status = Status::Downloading;
        j.total = Some(entry.compressed);
        j.done = part.done;
        j.resumable = true;
        j.connections = 1;
        j.parts.clear();
    });
    if part.done < entry.compressed {
        let remaining = range.start + part.done..range.end;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow::anyhow!("Paused")),
            r = remote.stream(remaining, |bytes| part.append(bytes, entry.compressed, live)) => r,
        };
        if result.is_ok() || part.done < entry.compressed {
            part.save()?;
        }
        result?;
    }
    live.update(|j| {
        j.status = Status::Verifying;
        j.connections = 0;
        j.note = Some("Checking ZIP size and CRC-32".into());
    });
    // Await the worker on pause. It checks cancellation between blocks and
    // drops the unpublished temporary file before the queue can remove a job.
    let (cancel, entry, live) = (cancel.clone(), entry.clone(), live.clone());
    tokio::task::spawn_blocking(move || {
        let result = verify(&mut part, &entry, &cancel);
        if let Err(error) = &result
            && error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::InvalidData)
        {
            // A manual retry must fetch new data, not keep reverifying it.
            part.data.set_len(0)?;
            live.update(|j| j.done = 0);
        }
        result.map(|path| (path, entry.name))
    })
    .await?
}
