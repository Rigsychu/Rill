use crate::{
    checksum, http, media,
    model::{Job, Live, Settings, Status},
    probe, retry,
    work::{self, Published},
};
use anyhow::{Result, ensure};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// A long delay returns the slot to the scheduler. Keep adaptive state and
/// the original retry budget across that boundary, without a sleeping worker.
pub(crate) struct Backoff {
    pub until: u64,
    attempt: u32,
    progress_mark: u64,
    offline_polls: u32,
    last_refresh: Option<u64>,
    streams: http::Streams,
}

impl Backoff {
    fn new(pool: &http::Pool, job: &Job) -> Self {
        Self {
            until: 0,
            attempt: 0,
            progress_mark: job.done,
            streams: pool.streams(),
            offline_polls: 0,
            last_refresh: None,
        }
    }
}

pub(crate) enum Outcome {
    Finished(Published),
    Paused,
    Deferred(Box<Backoff>),
}

pub(crate) struct Control {
    pub torrents: Option<crate::torrent::Control>,
    pub offline: watch::Receiver<bool>,
    pub retry: Option<Box<Backoff>>,
    pub cancel: CancellationToken,
}

pub(crate) async fn run(
    mut pool: http::Pool,
    job: &Job,
    live: &Live,
    settings: Settings,
    mut control: Control,
) -> Result<Outcome> {
    if control.cancel.is_cancelled() {
        return Ok(Outcome::Paused);
    }
    crate::recipes::check_folder(job)?;
    work::prepare(job)?;
    if let Some(record) = work::receipt(job) {
        return Ok(Outcome::Finished(record));
    }
    if let Some(torrents) = control.torrents {
        let error = match crate::torrent::download(job, live, torrents, &control.cancel).await {
            Ok(result) => return Ok(result.map_or(Outcome::Paused, Outcome::Finished)),
            Err(_) if control.cancel.is_cancelled() => return Ok(Outcome::Paused),
            Err(error) if crate::torrent::retryable(&error) => error,
            Err(error) => return Err(error),
        };
        // Return the slot between peer sessions. The scheduler uses the
        // final snapshot, including verified pieces and total uploads, and
        // a fresh copy of the user's upload policy on every restart.
        let mut retry = control
            .retry
            .unwrap_or_else(|| Box::new(Backoff::new(&pool, job)));
        if *control.offline.borrow() && crate::connectivity::needs_internet(job) {
            retry.until = 0;
        } else {
            let done = live.get().done;
            if done > retry.progress_mark {
                retry.attempt = 0;
                retry.progress_mark = done;
            }
            if retry.attempt >= settings.retries {
                return Err(error);
            }
            retry.attempt += 1;
            retry.until =
                crate::model::now().saturating_add(retry::delay(retry.attempt).as_millis() as u64);
        }
        return Ok(Outcome::Deferred(retry));
    }
    pool.auto_mirrors = settings.auto_mirrors && !job.primary_only;
    let result = file_transfer(&pool, job, live, &settings, &mut control).await;
    if result.as_ref().is_err_and(|e| e.is::<WrongChecksum>())
        && !job.primary_only
        && settings.retries > 0
        && (job.matched_mirrors > 0 || live.get().matched_mirrors > 0)
        && !control.cancel.is_cancelled()
    {
        // A publisher hash can catch a difference outside our sampled bytes.
        // Give the primary one clean attempt, with no mixed checkpoint.
        let mut primary = job.clone();
        pool.auto_mirrors = false;
        primary.primary_only = true;
        primary.mirrors.clear();
        primary.done = 0;
        primary.matched_mirrors = 0;
        live.update(|j| {
            j.sha256 = None;
            j.primary_only = true;
            j.matched_mirrors = 0;
            j.status = Status::Retrying;
            j.note = Some("Checksum mismatch. Retrying the original link alone.".into());
        });
        work::prepare(&primary)?;
        return file_transfer(&pool, &primary, live, &settings, &mut control).await;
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
    control: &mut Control,
) -> Result<Outcome> {
    let cancel = &control.cancel;
    let Backoff {
        mut attempt,
        mut progress_mark,
        mut streams,
        mut offline_polls,
        mut last_refresh,
        ..
    } = control
        .retry
        .take()
        .map(|retry| *retry)
        .unwrap_or_else(|| Backoff::new(pool, job));
    let offline = || *control.offline.borrow() && crate::connectivity::needs_internet(job);
    let staged = work::awaiting_publish(job);
    let (file, name) = loop {
        if let Some(staged) = staged {
            break staged;
        }
        if offline() {
            return Ok(Outcome::Deferred(Box::new(Backoff {
                until: 0,
                attempt,
                progress_mark,
                offline_polls,
                last_refresh,
                streams,
            })));
        }
        live.update(|j| {
            j.status = Status::Connecting;
            j.connections = 0;
            j.note = None;
        });
        let result = if job.fusion.is_some() {
            crate::fusion::download(pool, job, live, cancel).await
        } else if job.zip.is_some() {
            crate::zip_select::download(pool, job, live, cancel).await
        } else if job.quality.is_some() {
            let tools = media::Tools::required()?;
            tokio::select! {
                _=cancel.cancelled()=>return Ok(Outcome::Paused),
                r=tools.download(job,live,settings)=>r
            }
        } else {
            http::download(pool, job, live, &mut streams, cancel).await
        };
        if cancel.is_cancelled() {
            return Ok(Outcome::Paused);
        }
        match result {
            Ok(saved) => break saved,
            Err(e) if offline() && (retry::retryable(&e) || retry::network_down(&e, true)) => {
                return Ok(Outcome::Deferred(Box::new(Backoff {
                    until: 0,
                    attempt,
                    progress_mark,
                    offline_polls,
                    last_refresh,
                    streams,
                })));
            }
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
                if wait.as_secs() >= 4 || (wait.as_secs() >= 2 && e.is::<probe::Wait>()) {
                    return Ok(Outcome::Deferred(Box::new(Backoff {
                        until: crate::model::now().saturating_add(wait.as_millis() as u64),
                        attempt,
                        progress_mark,
                        offline_polls,
                        last_refresh,
                        streams,
                    })));
                }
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
                    _=cancel.cancelled()=>return Ok(Outcome::Paused),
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
            _=cancel.cancelled()=>return Ok(Outcome::Paused),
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
        return Ok(Outcome::Paused);
    }
    ensure!(
        job.quality.is_none() || size > 0,
        "Media download was empty"
    );
    if job.extract_zip {
        live.update(|j| j.note = Some("Extracting verified ZIP".into()));
    }
    let job = job.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        crate::recipes::check_folder(&job)?;
        let folder = if job.extract_zip {
            match crate::recipes::extract(&job, &file, &name, verified.as_ref(), &cancel) {
                Ok(folder) => Some(folder),
                Err(_) if cancel.is_cancelled() => return Ok(Outcome::Paused),
                Err(e) => return Err(e.context("Could not extract the verified ZIP")),
            }
        } else {
            None
        };
        let mut saved = work::publish_file(&job, &file, &name, hash, verified)?;
        if let Some(folder) = folder {
            saved
                .warning
                .get_or_insert_with(|| format!("Extracted to {folder}"));
        }
        Ok(Outcome::Finished(saved))
    })
    .await?
}
