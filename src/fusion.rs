//! Opt-in verified block transfers. The block map, reuse file and optional
//! torrent are explicit local choices. HTTP links still come from Add.
mod map;
mod peers;
mod staging;
#[cfg(test)]
mod tests;
pub use map::{Summary, create_map};

use crate::{
    http::Pool,
    model::{Job, Live, Status},
    probe,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use map::Map;
use peers::{Peers, Source};
use reqwest::header::RANGE;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use staging::{Shared, Staging};
use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Duration};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub map: PathBuf,
    pub reuse: Option<PathBuf>,
    pub torrent: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torrent_digest: Option<String>,
    #[serde(default)]
    pub reused: u64,
    #[serde(default)]
    pub peers: u64,
}

async fn block(pool: &Pool, url: &str, map: &Map, index: usize) -> Result<Vec<u8>> {
    let start = index as u64 * map.width;
    let len = map.len(index);
    let end = start + len as u64 - 1;
    let origin = url::Url::parse(url)?.origin();
    let _permit = pool.fusion_permit(&origin).await;
    let mut response = pool
        .client
        .get(url)
        .header(RANGE, format!("bytes={start}-{end}"))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("Could not request a Fusion block")?;
    if response.status() == reqwest::StatusCode::OK && len as u64 == map.size {
        ensure!(
            probe::check_full(&response)? == Some(map.size),
            "Wrong file size for the block map"
        );
    } else {
        probe::check_range(&response, start, end, map.size, None)?;
    }
    let mut bytes = Vec::with_capacity(len);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            chunk.len() <= len - bytes.len(),
            "Fusion block exceeds its requested range"
        );
        for part in chunk.chunks(64 * 1024) {
            pool.acquire(part.len()).await;
            bytes.extend_from_slice(part);
        }
    }
    if bytes.len() != len {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))
            .context("Incomplete Fusion block");
    }
    ensure!(
        <[u8; 32]>::from(Sha256::digest(&bytes)) == map.hashes[index],
        "A source returned a block that does not match the selected map"
    );
    Ok(bytes)
}

async fn transfer(
    pool: &Pool,
    job: &Job,
    live: &Live,
    stage: &Shared,
    peers: &mut Option<Peers>,
    cancel: &CancellationToken,
) -> Result<()> {
    let map = stage.lock().map.clone();
    let mut missing = stage.lock().requests();
    let urls = std::iter::once(&job.url)
        .chain(&job.mirrors)
        .collect::<Vec<_>>();
    let mut available = (0..urls.len()).collect::<VecDeque<_>>();
    let mut matched = vec![false; urls.len()];
    let mut active = FuturesUnordered::new();
    let mut last_error = None;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // Bound total in-flight buffers, even for large maps and slow disks.
    let buffer_slots = (32 * 1024 * 1024 / map.width as usize).clamp(1, 16);
    let mut last_peer = (0, Instant::now());
    loop {
        if cancel.is_cancelled() || stage.lock().ready() {
            return Ok(());
        }
        let mut peer_count = 0;
        if let Some(peer) = peers.as_ref() {
            let stats = peer.handle.stats();
            if let Some(live) = stats.live {
                peer_count = live.snapshot.peer_stats.live as usize;
                if last_peer.0 != live.snapshot.fetched_bytes {
                    last_peer = (live.snapshot.fetched_bytes, Instant::now());
                }
            }
            // The HTTP and peer libraries have separate token buckets. Honor
            // either bandwidth cap by reverting to the shared HTTP limiter.
            if stats.finished
                || stats.error.is_some()
                || peer.mismatched()
                || pool.effective_rate() != 0
                || last_peer.1.elapsed() >= Duration::from_secs(45)
            {
                peer.session.stop().await;
                // A resumed torrent may already have verified sub-pieces.
                // rqbit notifies storage only about newly downloaded pieces.
                if stats.finished && !peer.mismatched() {
                    let stage = stage.clone();
                    tokio::task::spawn_blocking(move || stage.finish_peers()).await??;
                }
                *peers = None;
                peer_count = 0;
            }
        }
        let lanes = buffer_slots.min(pool.streams().initial);
        while active.len() < lanes && !available.is_empty() {
            let Some(index) = missing.pop_front() else {
                break;
            };
            if !stage.lock().needs(index) {
                continue;
            }
            let source = available.pop_front().expect("available source");
            available.push_back(source);
            let request = block(pool, urls[source], &map, index);
            active.push(async move { (index, source, request.await) });
        }
        stage.lock().report();
        live.update(|j| {
            j.status = Status::Downloading;
            j.connections = active.len() + peer_count;
            j.note = Some(if peers.is_some() {
                format!("Fusion · {} HTTP ranges · {peer_count} peers", active.len())
            } else if j.fusion.as_ref().is_some_and(|f| f.torrent.is_some()) {
                "Fusion · HTTP only (peers unavailable or speed limited)".into()
            } else {
                "Fusion · verifying each block".into()
            });
        });
        if active.is_empty() && peers.is_none() {
            if stage.lock().ready() {
                return Ok(());
            }
            return Err(last_error
                .unwrap_or_else(|| anyhow::anyhow!("No source could provide the missing blocks")));
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            _ = tick.tick() => {}
            Some((index, source, response)) = active.next(), if !active.is_empty() => {
                match response {
                    Ok(bytes) => {
                        if source != 0 && !matched[source] {
                            matched[source] = true;
                            live.update(|j| j.matched_mirrors = matched.iter().filter(|v| **v).count());
                        }
                        let output = stage.clone();
                        tokio::task::spawn_blocking(move || output.lock().store(index, &bytes)).await??;
                    }
                    Err(error) => {
                        // Quarantine this source for the rest of this attempt.
                        // Other mirrors can recover a bad range without ever
                        // restarting healthy blocks or trusting a URL alone.
                        available.retain(|i| *i != source);
                        if stage.lock().needs(index) { missing.push_front(index); }
                        if last_error.as_ref().is_none_or(|e| !crate::retry::retryable(e)) {
                            last_error = Some(error);
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn download(
    pool: &Pool,
    job: &Job,
    live: &Live,
    cancel: &CancellationToken,
) -> Result<(PathBuf, String)> {
    let mut plan = job.fusion.clone().context("Missing Fusion plan")?;
    if job.primary_only {
        plan.torrent = None;
        plan.reuse = None;
    }
    let path = job.temp().join("fusion.part");
    let child_path = path.clone();
    let token = cancel.clone();
    let view = live.clone();
    let expected = job
        .expected
        .clone()
        .context("Fusion needs a trusted SHA-256 checksum")?;
    let size = job.total;
    live.update(|j| {
        j.status = Status::Verifying;
        j.note = Some("Checking saved blocks".into());
        j.resumable = true;
        j.matched_mirrors = 0;
        j.parts.clear();
        j.connections = 0;
    });
    let (stage, source) = tokio::task::spawn_blocking(move || {
        let map = Arc::new(Map::load(&plan.map)?);
        ensure!(
            expected == map.sha256 && size.is_none_or(|n| n == map.size),
            "The selected block map changed. Choose the original map or add a new job."
        );
        let source = plan
            .torrent
            .as_ref()
            .map(|path| {
                let source = Source::load(path, map.size)?;
                ensure!(
                    plan.torrent_digest.as_ref() == Some(&source.digest()),
                    "The selected torrent changed. Choose the original torrent or add a new job."
                );
                Ok::<_, anyhow::Error>(source)
            })
            .transpose()?;
        view.update(|j| j.total = Some(map.size));
        let stage = Staging::prepare(map, &plan, &child_path, &token, &view)?;
        Ok::<_, anyhow::Error>((stage, source))
    })
    .await??;
    let complete = stage.lock().ready();
    let mut peers = match source {
        Some(s) if !complete && !cancel.is_cancelled() && pool.effective_rate() == 0 => {
            s.start(&job.temp(), stage.clone()).await.ok()
        }
        _ => None,
    };
    let result = transfer(pool, job, live, &stage, &mut peers, cancel).await;
    if let Some(peer) = peers {
        peer.session.stop().await;
    }
    let final_path = path.clone();
    let complete = result.is_ok() && !cancel.is_cancelled();
    tokio::task::spawn_blocking(move || {
        // Keep copy failures on this task. A storage callback can return an
        // error to the peer library without the transfer owner observing it.
        let copied = if complete {
            stage.fill_repeats(&mut Vec::new())
        } else {
            Ok(())
        };
        let mut stage = stage.lock();
        stage.report();
        stage.close(&final_path, complete && copied.is_ok())?;
        copied
    })
    .await??;
    result?;
    Ok((path, job.name.clone()))
}
