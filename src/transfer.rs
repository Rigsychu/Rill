use crate::{
    checksum, http, media,
    model::{Job, Live, Settings, Status},
    probe, retry,
    work::{self, Published},
};
use anyhow::{Result, ensure};
use tokio_util::sync::CancellationToken;

/// None is a confirmed pause with all range writers stopped.
pub async fn run(
    pool: http::Pool,
    job: &Job,
    live: &Live,
    settings: Settings,
    torrents: crate::torrent::Control,
    cancel: CancellationToken,
) -> Result<Option<Published>> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    work::prepare(job)?;
    if let Some(record) = work::receipt(job) {
        return Ok(Some(record));
    }
    if job.torrent.is_some() {
        return crate::torrent::download(job, live, torrents, &cancel).await;
    }
    let result = file_transfer(&pool, job, live, &settings, &cancel).await;
    if result.as_ref().is_err_and(|e| e.is::<WrongChecksum>())
        && !job.mirrors.is_empty()
        && settings.retries > 0
        && (job.matched_mirrors > 0 || live.get().matched_mirrors > 0)
        && !cancel.is_cancelled()
    {
        // A publisher hash can catch a difference outside our sampled bytes.
        // Give the primary one clean attempt, with no mixed checkpoint.
        let mut primary = job.clone();
        primary.mirrors.clear();
        primary.done = 0;
        primary.matched_mirrors = 0;
        live.update(|j| {
            j.sha256 = None;
            j.matched_mirrors = 0;
            j.status = Status::Retrying;
            j.note = Some("Checksum mismatch. Retrying the original link alone.".into());
        });
        work::prepare(&primary)?;
        return file_transfer(&pool, &primary, live, &settings, &cancel).await;
    }
    result
}

#[derive(Debug)]
struct WrongChecksum;
impl std::fmt::Display for WrongChecksum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SHA-256 mismatch. The damaged download was discarded.")
    }
}
impl std::error::Error for WrongChecksum {}

async fn file_transfer(
    pool: &http::Pool,
    job: &Job,
    live: &Live,
    settings: &Settings,
    cancel: &CancellationToken,
) -> Result<Option<Published>> {
    let mut attempt = 0;
    let mut progress_mark = job.done;
    let mut streams = pool.streams();
    let mut offline_polls = 0u32;
    let mut last_refresh = None;
    let staged = work::awaiting_publish(job);
    let (file, name) = loop {
        if let Some(staged) = staged {
            break staged;
        }
        live.update(|j| {
            j.status = Status::Connecting;
            j.connections = 0;
            j.note = None;
        });
        let result = if job.zip.is_some() {
            crate::zip_select::download(pool, job, live, cancel).await
        } else if job.quality.is_some() {
            let tools = media::Tools::required()?;
            tokio::select! {
                _=cancel.cancelled()=>return Ok(None),
                r=tools.download(job,live,settings)=>r
            }
        } else {
            http::download(pool, job, live, &mut streams, cancel).await
        };
        if cancel.is_cancelled() {
            return Ok(None);
        }
        match result {
            Ok(saved) => break saved,
            Err(e)
                if job.quality.is_none()
                    && settings.retries > 0
                    && (e.is::<http::Reprobe>() || retry::retryable(&e)) =>
            {
                let current = live.get();
                // Count consecutive failures, not every interrupted request
                // over a multi-hour transfer. A stream restart is not progress.
                progress_mark = progress_mark.min(current.done);
                if current.resumable && current.done - progress_mark >= 512 * 1024 {
                    attempt = 0;
                    progress_mark = current.done;
                    offline_polls = 0;
                }
                // Use a bounded number of attempts instead of wall time. Time
                // asleep should never spend the offline grace period.
                let waiting = retry::network_down(&e, current.done > 0) && offline_polls < 24;
                if waiting {
                    offline_polls += 1;
                } else {
                    if attempt >= settings.retries {
                        return Err(e);
                    }
                    attempt += 1;
                    match e.downcast_ref::<http::Reprobe>() {
                        Some(http::Reprobe::Single) => {
                            streams.single = true;
                            streams.initial = 1;
                        }
                        Some(http::Reprobe::Refresh) => {
                            if last_refresh == Some(current.done) {
                                streams.initial = 1;
                            }
                            last_refresh = Some(current.done);
                        }
                        None if http::throttled(&e) => {
                            streams.initial = (streams.initial / 2).max(1)
                        }
                        _ => (),
                    }
                }
                let wait = e
                    .downcast_ref::<probe::Wait>()
                    .map(|w| w.0)
                    .unwrap_or_default()
                    .max(if waiting {
                        std::time::Duration::from_secs(u64::from(
                            (offline_polls.saturating_sub(3) * 3).clamp(3, 30),
                        ))
                    } else {
                        retry::delay(attempt)
                    });
                let connections = streams.initial;
                live.update(|j| {
                    j.status = Status::Retrying;
                    j.connections = 0;
                    j.note = Some(if waiting {
                        "Waiting for network".into()
                    } else {
                        format!(
                            "Retry {attempt} of {} in {}s · up to {connections} connections · {e}",
                            settings.retries,
                            wait.as_secs()
                        )
                    });
                });
                tokio::select! {
                    _=cancel.cancelled()=>return Ok(None),
                    _=tokio::time::sleep(wait)=>{}
                }
            }
            Err(e) => return Err(e),
        }
    };
    let size = std::fs::metadata(&file)?.len();
    live.update(|j| {
        j.set_name(name.clone());
        j.done = size;
        j.total = Some(size);
        j.connections = 0;
        j.status = Status::Verifying;
        j.note = None;
    });
    let (hash, verified) = if let Some(expected) = &job.expected {
        let source = file.clone();
        let held = tokio::task::spawn_blocking(move || work::for_verification(&source)).await??;
        let reader = tokio::fs::File::from_std(held.try_clone()?);
        let actual = tokio::select! {
            _=cancel.cancelled()=>return Ok(None),
            r=checksum::digest(reader, &file)=>r?,
        };
        if actual != *expected {
            // A retry must fetch fresh bytes, never reverify the same bad file.
            drop(held);
            work::cleanup(job)?;
            live.update(|j| {
                j.done = 0;
                j.parts.clear();
                j.sha256 = Some(actual);
            });
            return Err(WrongChecksum.into());
        }
        (Some(actual), Some(held))
    } else {
        (None, None)
    };
    if cancel.is_cancelled() {
        return Ok(None);
    }
    ensure!(
        job.quality.is_none() || size > 0,
        "Media download was empty"
    );
    let job = job.clone();
    tokio::task::spawn_blocking(move || work::publish_file(&job, &file, &name, hash, verified))
        .await?
        .map(Some)
}
