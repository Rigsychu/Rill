//! A single owner orders scheduling decisions, persistence and cancellation.
//! Worker tasks never edit the queue. This keeps rapid commands predictable.
use crate::{
    client, destination,
    http::{Pool, renewal},
    limiter::Limiter,
    model::{Add, Job, Live, Queue, Settings, Status, now},
    speed::Speed,
    storage, transfer,
    work::{self, Published},
};
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", tag = "cmd", deny_unknown_fields)]
pub enum Command {
    #[serde(deserialize_with = "crate::wire::empty_fields")]
    Snapshot,
    #[serde(skip)]
    KeepRunning,
    #[serde(skip)]
    CheckUpdateIdle,
    #[serde(skip)]
    InstallUpdate(Box<crate::update::Staged>),
    #[serde(skip)]
    Poll {
        revision: u64,
    },
    /// Tray and power state only. Hidden windows don't need history or links.
    #[serde(skip)]
    Activity {
        revision: u64,
    },
    #[serde(skip)]
    Receipt {
        id: Uuid,
    },
    #[serde(skip)]
    BrowserQueue {
        store: bool,
    },
    #[serde(skip)]
    RenewalCandidate {
        url: String,
        size: u64,
        ticket: Uuid,
    },
    #[serde(skip)]
    ApplyRenewal {
        id: Uuid,
        previous: String,
        url: String,
        done: u64,
        status: Status,
        proof: Box<renewal::Renewal>,
        automatic: bool,
    },
    #[serde(skip)]
    BrowserControl {
        store: bool,
        id: Uuid,
        operation: crate::wire::Control,
    },
    Add {
        input: Box<Add>,
        #[serde(skip)]
        ticket: Option<Uuid>,
    },
    Action {
        action: Action,
        #[serde(default)]
        ids: Vec<Uuid>,
    },
    Settings {
        settings: Settings,
    },
    TemporaryLimit {
        seconds: u32,
        limit: u64,
    },
    FileLimit {
        ids: Vec<Uuid>,
        limit: u64,
    },
    Deadline {
        job: Uuid,
        deadline: Option<u64>,
    },
    RunRecipe {
        recipe_id: Uuid,
    },
    Target {
        id: Uuid,
    },
    #[serde(deserialize_with = "crate::wire::empty_fields")]
    Shutdown,
}
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    RetryPublic,
    PauseAll,
    ResumeAll,
    Remove,
    ClearCompleted,
    Top,
    Up,
    Down,
    Prioritize,
    Restore,
}

type Reply = oneshot::Sender<Result<Value>>;
type Outcome = (Uuid, Result<transfer::Outcome>);

/// Counts only. A completion notice never needs download URLs or filenames.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Completion {
    pub completed: usize,
    pub failed: usize,
}

#[derive(Clone)]
pub struct Service(
    mpsc::Sender<(Command, Reply)>,
    Pool,
    broadcast::Sender<Completion>,
);
impl Service {
    pub fn completions(&self) -> broadcast::Receiver<Completion> {
        self.2.subscribe()
    }
    pub fn start(dir: PathBuf) -> Result<Self> {
        Self::start_with_settings(dir).map(|(service, _)| service)
    }
    pub fn start_with_settings(dir: PathBuf) -> Result<(Self, Settings)> {
        let (sender, receiver) = mpsc::channel(256);
        let manager = Manager::new(dir)?;
        let pool = manager.pool.clone();
        let notices = manager.notices.clone();
        let settings = manager.queue.settings.clone();
        crate::appearance::publish(&manager.path, &settings);
        tokio::spawn(manager.run(receiver));
        Ok((Self(sender, pool, notices), settings))
    }
    pub async fn inspect_zip(&self, url: &str) -> Result<crate::zip_select::Preview> {
        crate::zip_select::inspect(&self.1, url).await
    }
    pub async fn renew_link(&self, id: Uuid, raw: &str) -> Result<Value> {
        let url = crate::links::normalize(raw)?;
        let job: Job = serde_json::from_value(self.request(Command::Target { id }).await?)?;
        let proof = renewal::verify(&self.1, &job, &url, None).await?;
        self.apply_renewal(job, url, proof, false).await
    }

    async fn apply_renewal(
        &self,
        job: Job,
        url: String,
        proof: renewal::Renewal,
        automatic: bool,
    ) -> Result<Value> {
        self.request(Command::ApplyRenewal {
            id: job.id,
            previous: job.url,
            url,
            done: job.done,
            status: job.status,
            proof: Box::new(proof),
            automatic,
        })
        .await
    }

    pub async fn call(&self, cmd: Command) -> Result<Value> {
        // Never block the queue actor on network validation. A fresh browser
        // capture can revive only one unambiguous, previously expired job.
        if let Command::Add {
            input,
            ticket: Some(ticket),
        } = &cmd
            && let Some(size) = input.capture.and_then(|capture| capture.size)
        {
            let candidate = self
                .request(Command::RenewalCandidate {
                    url: input.urls.clone(),
                    size,
                    ticket: *ticket,
                })
                .await?;
            if !candidate.is_null() {
                let job: Job = serde_json::from_value(candidate)?;
                if let Ok(proof) = renewal::verify(&self.1, &job, &input.urls, Some(*ticket)).await
                {
                    return self
                        .apply_renewal(job, input.urls.clone(), proof, true)
                        .await;
                }
            }
        }
        self.request(cmd).await
    }

    async fn request(&self, cmd: Command) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        self.0
            .send((cmd, tx))
            .await
            .map_err(|_| anyhow!("Rill is closing"))?;
        rx.await.context("The download engine stopped")?
    }
}

struct Active {
    live: Live,
    batch_id: Option<Uuid>,
    limit: Arc<Limiter>,
    torrents: Option<crate::torrent::Control>,
    cancel: CancellationToken,
    meter: Speed,
}
struct Manager {
    path: PathBuf,
    queue: Queue,
    pool: Pool,
    notices: broadcast::Sender<Completion>,
    backoffs: HashMap<Uuid, Box<transfer::Backoff>>,
    active: HashMap<Uuid, Active>,
    tasks: JoinSet<Outcome>,
    removing: HashSet<Uuid>,
    last_cleanup: Instant,
    cleanup_warning: Option<String>,
    focus: Option<Uuid>,
    held: HashSet<Uuid>,
    revision: u64,
    next_due: Option<u64>,
    limit_until: Option<u64>,
    shutdown: Option<Reply>,
    warning: Option<String>,
    recovery: Option<String>,
    space: (Option<u64>, Instant),
    dirty: bool,
    forget_source: bool,
    last_saved: Instant,
}

fn receipt(job: &Job, id: Uuid) -> bool {
    job.id == id || job.renewal.as_ref().and_then(|r| r.delivery) == Some(id)
}

fn queue_save_warning(error: &anyhow::Error) -> String {
    // The outer context names the failing file. Use the underlying OS error
    // to distinguish a permissions problem from a temporary file lock.
    #[cfg(windows)]
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        let reason = match io.raw_os_error() {
            Some(5) => Some("Windows denied access. Check the folder’s write permissions."),
            Some(32 | 33) => Some("Another program has the queue file locked."),
            _ => None,
        };
        if let Some(reason) = reason {
            return format!("Queue not saved. {reason} Rill will retry. {error}");
        }
    }
    format!("Could not save your queue. {error}")
}

fn update_meter(job: &mut Job, meter: &mut Speed, now: Instant) {
    if job.status == Status::Downloading {
        // Torrent progress advances in verified pieces, sometimes several
        // seconds apart. Sample peer traffic instead of those large jumps.
        let peers = job.torrent.as_ref();
        job.speed = meter.sample(now, peers.map_or(job.done, |t| t.fetched));
        job.eta = peers
            .and_then(|t| t.remaining)
            .or_else(|| job.total.map(|n| n.saturating_sub(job.done)))
            .and_then(|bytes| meter.eta(bytes));
    } else {
        // Reconnecting can restore a checkpoint or verified pieces.
        // Never count those bytes as new network traffic.
        *meter = Speed::default();
        job.speed = 0;
        job.eta = None;
    }
}

fn complete(job: &mut Job, record: Published) {
    job.stop(Status::Completed);
    job.source_page = None;
    job.expired = false;
    job.set_name(record.name);
    job.done = record.size;
    job.total = Some(record.size);
    job.finished = Some(now());
    job.note = record.warning;
    job.sha256 = record.hash;
    job.error = None;
    job.parts.clear();
}
impl Manager {
    fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("queue.json");
        let (mut queue, backup) = storage::load_with_recovery::<Queue>(&path)?;
        let mut notices = Vec::new();
        if backup {
            notices
                .push("Recovered the queue from its backup. Check recent downloads.".to_string());
        }
        let mut recovery = std::mem::take(&mut queue.recovery);
        if recovery.adjusted {
            notices.push("Adjusted invalid saved settings.".into());
        }
        if recovery.legacy {
            notices.push("Upgraded an older queue. Review paused links before resuming.".into());
        }
        let mut pool = Pool::new(
            client::build()?,
            queue.settings.limit,
            queue.settings.connections,
        );
        pool.configure_acceleration(&dir, &queue.settings.labs);
        pool.transport = crate::transport::Transport::new(&queue.settings.labs);
        pool.gaming.configure(queue.settings.labs.gaming_ms);
        let mut recovered = false;
        let mut forget_source = false;
        let mut ids = HashSet::new();
        queue.jobs.retain_mut(|job| {
            if (recovery.legacy || job.status == Status::Completed)
                && job.source_page.take().is_some()
            {
                forget_source = true;
            }
            if job.validate_saved().is_err() || !ids.insert(job.id) {
                recovery.skipped += 1;
                return false;
            }
            if recovery.legacy && job.status != Status::Completed {
                // An old, unprotected list is never allowed to initiate requests.
                job.stop(Status::Paused);
                job.scheduled = None;
            }
            true
        });
        if recovery.skipped != 0 {
            storage::preserve(&path)?;
            notices.push(format!("{} invalid or duplicate entries skipped. A protected recovery copy is in the Rill data folder.", recovery.skipped));
        }
        for job in &mut queue.jobs {
            if job.status != Status::Completed
                && let Some(record) = work::receipt(job)
            {
                forget_source |= job.source_page.is_some();
                complete(job, record);
                queue.cleanup.push(work::Cleanup::from(&*job));
                recovered = true;
            } else if job.status == Status::Pausing {
                job.stop(Status::Paused);
            } else if job.status.active() || job.status == Status::Queued {
                job.stop(if queue.settings.auto_resume {
                    Status::Queued
                } else {
                    Status::Paused
                });
            }
        }
        // The job list wins if an old cleanup record is restored alongside an
        // unfinished transfer. Never delete data that can still be resumed.
        if !queue.cleanup.is_empty() {
            let unfinished: HashSet<_> = queue
                .jobs
                .iter()
                .filter(|job| job.status != Status::Completed)
                .map(|job| job.id)
                .collect();
            let mut seen = HashSet::new();
            queue.cleanup.retain(|item| {
                if !item.valid() || unfinished.contains(&item.id) {
                    recovery.cleanup_invalid = true;
                    return false;
                }
                seen.insert(item.id)
            });
        }
        if recovery.cleanup_invalid {
            notices.push(
                "Skipped an invalid cleanup record. Your download files were left in place.".into(),
            );
        }
        if recovery.legacy || recovery.skipped != 0 || forget_source {
            storage::replace_both(&path, &queue)?;
        } else if recovered || recovery.adjusted || recovery.cleanup_invalid {
            storage::save(&path, &queue)?;
        }
        let space = (
            destination::free_space(&queue.settings.folder),
            Instant::now(),
        );
        let mut manager = Self {
            path,
            notices: broadcast::channel(128).0,
            backoffs: HashMap::new(),
            queue,
            pool,
            space,
            active: HashMap::new(),
            tasks: JoinSet::new(),
            removing: HashSet::new(),
            last_cleanup: Instant::now(),
            cleanup_warning: None,
            focus: None,
            held: HashSet::new(),
            revision: 1,
            next_due: None,
            limit_until: None,
            shutdown: None,
            warning: None,
            recovery: (!notices.is_empty()).then(|| notices.join(" ")),
            dirty: false,
            forget_source: false,
            last_saved: Instant::now(),
        };
        manager.retry_cleanup();
        Ok(manager)
    }
    fn save(&mut self) -> Result<()> {
        self.revision += 1;
        // A retired source page should not survive in the previous snapshot.
        let saved = if self.forget_source {
            storage::replace_both(&self.path, &self.queue)
        } else {
            storage::save(&self.path, &self.queue)
        };
        match saved {
            Ok(()) => {
                self.forget_source = false;
                self.dirty = false;
                self.last_saved = Instant::now();
                self.warning = None;
                self.retry_cleanup();
                Ok(())
            }
            Err(e) => {
                self.dirty = true;
                self.warning = Some(queue_save_warning(&e));
                Err(e)
            }
        }
    }

    fn check_update_idle(&self) -> Result<()> {
        ensure!(
            self.active.is_empty()
                && self.tasks.is_empty()
                && !self.queue.jobs.iter().any(|job| {
                    job.status.active()
                        || job.status == Status::Queued
                        || (job.status == Status::Scheduled
                            && job.scheduled.is_none_or(|t| t <= now()))
                }),
            "Pause or finish active and queued downloads, then try installing again."
        );
        Ok(())
    }

    fn dispatch(&mut self, cmd: Command) -> Result<Value> {
        match cmd {
            // Check on the queue actor so closing right after Add or a tray
            // preference change never relies on the previous UI snapshot.
            Command::KeepRunning => Ok(Value::Bool(
                self.queue.settings.tray
                    && self.queue.jobs.iter().any(|job| {
                        job.status.active()
                            || matches!(job.status, Status::Scheduled | Status::Queued)
                    }),
            )),
            Command::Activity { revision } => {
                if self.active.is_empty() && revision == self.revision {
                    return Ok(Value::Null);
                }
                let updates: Vec<_> = self.queue.jobs.iter()
                    .filter(|job| self.active.contains_key(&job.id))
                    .map(|job| json!({"id":job.id, "name":job.name, "status":job.status, "speed":job.speed,
                        "done":job.done, "total":job.total, "checking_hash":job.expected.is_some() && job.note.is_none()}))
                    .collect();
                Ok(
                    json!({"updates":updates, "revision":self.revision, "activity":true,
                    "settings":{"keep_awake":self.queue.settings.keep_awake}}),
                )
            }
            Command::Snapshot | Command::Poll { .. } => {
                let update_space = self.space.1.elapsed()
                    > Duration::from_secs(if self.active.is_empty() { 30 } else { 5 });
                let previous = self.space.0;
                if update_space {
                    self.space = (
                        destination::free_space(&self.queue.settings.folder),
                        Instant::now(),
                    );
                }
                // Keep transient connection counters out of queue.json, the
                // browser handoff and background tray-only polls.
                let now = Instant::now();
                let channels = self
                    .active
                    .iter()
                    .filter_map(|(id, task)| {
                        let ranges = task.live.connections.snapshot(now);
                        (!ranges.is_empty()).then_some((id, ranges))
                    })
                    .collect::<HashMap<_, _>>();
                let diagnostics = self
                    .active
                    .iter()
                    .filter_map(|(id, task)| {
                        task.live.connections.diagnostics().map(|stats| (id, stats))
                    })
                    .collect::<HashMap<_, _>>();
                // Match the displayed job and ETA from the same engine tick.
                // A worker's live counters may already be ahead of this poll.
                let changes: Vec<_> = self
                    .queue
                    .jobs
                    .iter()
                    .filter(|job| self.active.contains_key(&job.id))
                    .take(self.active.len())
                    .collect();
                let eta_ranges = changes
                    .iter()
                    .filter_map(|job| {
                        if job.status != Status::Downloading || job.eta.is_none() {
                            return None;
                        }
                        let remaining = job
                            .torrent
                            .as_ref()
                            .and_then(|t| t.remaining)
                            .or_else(|| job.total.map(|n| n.saturating_sub(job.done)))?;
                        let (fast, slow) = self.active[&job.id].meter.eta_range(remaining)?;
                        Some((job.id, json!({"fast":fast, "slow":slow})))
                    })
                    .collect::<HashMap<_, _>>();
                let performance = json!({"jobs":diagnostics, "eta_ranges":eta_ranges, "transport":self.pool.transport.diagnostics(),
                    "delay":self.pool.gaming.delay(), "gaming_limit":self.pool.gaming.limiter.rate()});
                if let Command::Poll { revision } = cmd
                    && revision == self.revision
                {
                    if self.active.is_empty() && previous == self.space.0 {
                        return Ok(Value::Null);
                    }
                    return Ok(
                        json!({"updates":changes,"channels":channels,"performance":performance,"revision":self.revision,"free":self.space.0}),
                    );
                }
                Ok(
                    json!({"jobs":self.queue.jobs,"channels":channels,"performance":performance,"settings":self.queue.settings,"free":self.space.0,
                    "focus":self.focus,"revision":self.revision,"warning":self.warning.as_ref().or(self.cleanup_warning.as_ref()).or(self.recovery.as_ref()),"version":env!("CARGO_PKG_VERSION"),
                    "limit_until":self.limit_until,"effective_limit":self.pool.limiter.rate()}),
                )
            }
            Command::Receipt { id } => Ok(Value::Bool(
                self.queue.jobs.iter().any(|job| receipt(job, id)),
            )),
            Command::RenewalCandidate { url, size, ticket } => {
                if self.queue.jobs.iter().any(|j| receipt(j, ticket)) {
                    return Ok(Value::Null);
                }
                let mut candidates = self
                    .queue
                    .jobs
                    .iter()
                    .filter(|j| renewal::candidate(j, &url, size));
                match (candidates.next(), candidates.next()) {
                    (Some(job), None) => Ok(serde_json::to_value(job)?),
                    _ => Ok(Value::Null),
                }
            }
            Command::ApplyRenewal {
                id,
                previous,
                url,
                done,
                status,
                proof,
                automatic,
            } => {
                if automatic
                    && let Some(ticket) = proof.delivery
                    && let Some(job) = self.queue.jobs.iter().find(|j| receipt(j, ticket))
                {
                    ensure!(
                        job.id == id && job.url == url,
                        "The browser delivery is already in use"
                    );
                    return Ok(json!([job.id]));
                }
                let index = self
                    .queue
                    .jobs
                    .iter()
                    .position(|j| j.id == id)
                    .context("This download was removed")?;
                let job = &mut self.queue.jobs[index];
                ensure!(
                    renewal::eligible(job)
                        && job.url == previous
                        && job.done == done
                        && job.status == status
                        && !self.active.contains_key(&id)
                        && !self.removing.contains(&id),
                    "The download changed while checking the new link. Try again."
                );
                let saved = job.clone();
                job.url = url;
                job.renewal = Some(*proof);
                job.stop(Status::Queued);
                job.expired = false;
                job.scheduled = None;
                job.error = None;
                if let Err(e) = self.save() {
                    self.queue.jobs[index] = saved;
                    return Err(e);
                }
                Ok(json!([id]))
            }
            Command::BrowserQueue { store } => {
                Ok(crate::inbox::queue_view(&self.queue.jobs, store))
            }
            Command::BrowserControl {
                id,
                operation,
                store,
            } => {
                if self.removing.contains(&id)
                    || !self.queue.jobs.iter().any(|job| {
                        job.id == id
                            && operation.allows(job.status)
                            && (!store || !crate::registration::store_excluded(&job.url))
                    })
                {
                    return Ok(json!(0));
                }
                let action = if operation == crate::wire::Control::Pause {
                    Action::Pause
                } else {
                    Action::Resume
                };
                self.act(action, vec![id])
            }
            Command::Target { id } => {
                let job = self
                    .queue
                    .jobs
                    .iter()
                    .find(|j| j.id == id)
                    .context("This download was removed")?;
                Ok(serde_json::to_value(job)?)
            }
            Command::Add { input, ticket } => {
                let source = input.torrent_ticket;
                let share = input.torrent_upload;
                let mut jobs = input.prepare(&self.queue.settings)?;
                if let Some(id) = ticket {
                    ensure!(
                        jobs.len() == 1,
                        "A browser message must contain a single link"
                    );
                    if let Some(saved) = self.queue.jobs.iter().find(|j| receipt(j, id)) {
                        ensure!(
                            saved.url == jobs[0].url
                                && saved.quality == jobs[0].quality
                                && saved.media == jobs[0].media
                                && saved.zip == jobs[0].zip,
                            "This delivery already belongs to another download"
                        );
                        return Ok(json!([saved.id]));
                    }
                    jobs[0].id = id;
                }
                if let Some(info) = jobs.first().and_then(|job| job.torrent.as_ref()) {
                    ensure!(ticket.is_none(), "Confirm torrents in Rill");
                    ensure!(
                        !self
                            .queue
                            .jobs
                            .iter()
                            .any(|old| old.status != Status::Completed
                                && old.torrent.as_ref().is_some_and(|t| t.hash == info.hash)),
                        "This torrent is already in the queue. Resume the existing download."
                    );
                }
                if let Some(key) = source {
                    crate::torrent::stage_input(&jobs[0], key).inspect_err(|_| {
                        let _ = work::cleanup(&jobs[0]);
                    })?;
                }
                let ids: Vec<_> = jobs.iter().map(|j| j.id).collect();
                let length = self.queue.jobs.len();
                self.queue.jobs.append(&mut jobs);
                // Consent in the Add dialog belongs to this submission. An
                // unsuccessful add must never change other peers' permissions.
                let previous = self.queue.settings.torrent_upload;
                if let Some(enabled) = share {
                    self.queue.settings.torrent_upload = enabled;
                }
                if let Err(e) = self.save() {
                    self.queue.settings.torrent_upload = previous;
                    if source.is_some() {
                        let _ = work::cleanup(&self.queue.jobs[length]);
                    }
                    self.queue.jobs.truncate(length);
                    return Err(e);
                }
                if previous != self.queue.settings.torrent_upload {
                    self.update_torrents();
                }
                if let Some(key) = source {
                    crate::torrent::consume(key);
                }
                Ok(json!(ids))
            }
            Command::RunRecipe { recipe_id } => {
                let jobs = crate::recipes::prepare(
                    self.path.parent().unwrap(),
                    recipe_id,
                    &self.queue.settings,
                )?;
                let ids: Vec<_> = jobs.iter().map(|j| j.id).collect();
                let old_len = self.queue.jobs.len();
                self.queue.jobs.extend(jobs);
                if let Err(e) = self.save() {
                    self.queue.jobs.truncate(old_len);
                    return Err(e);
                }
                Ok(json!(ids))
            }
            Command::Deadline { job: id, deadline } => {
                let index = self
                    .queue
                    .jobs
                    .iter()
                    .position(|j| j.id == id)
                    .context("Download removed")?;
                let job = &mut self.queue.jobs[index];
                ensure!(
                    job.status != Status::Completed
                        && job.torrent.is_none()
                        && job.quality.is_none()
                        && job.zip.is_none(),
                    "Choose an unfinished direct download"
                );
                ensure!(
                    deadline.is_none_or(|t| t > now().max(job.scheduled.unwrap_or_default())
                        && t <= 253_402_300_799_000),
                    "Choose a deadline after the start time"
                );
                let old = std::mem::replace(&mut job.deadline, deadline);
                if let Err(e) = self.save() {
                    self.queue.jobs[index].deadline = old;
                    return Err(e);
                }
                if let Some(active) = self.active.get(&id) {
                    active.live.update(|j| j.deadline = deadline);
                    let j = &self.queue.jobs[index];
                    active.limit.set_limit(crate::pacing::deadline_rate(
                        deadline,
                        j.total,
                        j.done,
                        now(),
                        j.speed_limit,
                    ));
                }
                Ok(Value::Null)
            }
            Command::Settings { settings } => {
                if settings.folder == self.queue.settings.folder
                    && settings.rules == self.queue.settings.rules
                {
                    settings.validate_limits()?;
                } else {
                    settings.validate()?;
                }
                let old = std::mem::replace(&mut self.queue.settings, settings);
                if let Err(e) = self.save() {
                    self.queue.settings = old;
                    return Err(e);
                }
                if old.connections != self.queue.settings.connections {
                    self.pool.set_connections(self.queue.settings.connections);
                }
                if old.labs != self.queue.settings.labs {
                    let labs = &self.queue.settings.labs;
                    self.pool
                        .configure_acceleration(self.path.parent().unwrap(), labs);
                    self.pool.transport.reconfigure(labs);
                    self.pool.gaming.configure(labs.gaming_ms);
                }
                if old.theme != self.queue.settings.theme
                    || old.palette != self.queue.settings.palette
                {
                    crate::appearance::publish(&self.path, &self.queue.settings);
                }
                if old.limit != self.queue.settings.limit {
                    self.temporary_limit(0, 0)?;
                }
                self.update_torrents();
                self.space = (
                    destination::free_space(&self.queue.settings.folder),
                    Instant::now(),
                );
                Ok(Value::Null)
            }
            Command::TemporaryLimit { seconds, limit } => self.temporary_limit(seconds, limit),
            Command::FileLimit { ids, limit } => self.file_limit(ids, limit),
            Command::Action { action, ids } => self.act(action, ids),
            Command::CheckUpdateIdle => self.check_update_idle().map(|_| Value::Null),
            Command::Shutdown | Command::InstallUpdate(_) => unreachable!(),
        }
    }

    fn update_torrents(&self) {
        for worker in self.active.values() {
            if let Some(control) = &worker.torrents {
                let limit =
                    crate::limiter::effective(self.pool.limiter.rate(), worker.limit.rate());
                control.update(&self.queue.settings, limit);
            }
        }
    }

    fn file_limit(&mut self, ids: Vec<Uuid>, limit: u64) -> Result<Value> {
        let selected: HashSet<_> = ids.into_iter().collect();
        ensure!(!selected.is_empty(), "Choose an unfinished download");
        let mut previous = Vec::with_capacity(selected.len());
        for (index, job) in self.queue.jobs.iter().enumerate() {
            if selected.contains(&job.id) {
                ensure!(
                    job.status != Status::Completed && !self.removing.contains(&job.id),
                    "Choose an unfinished download"
                );
                crate::model::validate_speed_limit(limit, job.torrent.is_some())?;
                previous.push((index, job.speed_limit));
            }
        }
        ensure!(
            previous.len() == selected.len(),
            "A selected download was removed"
        );
        for &(index, _) in &previous {
            self.queue.jobs[index].speed_limit = limit;
        }
        if let Err(error) = self.save() {
            for (index, rate) in previous {
                self.queue.jobs[index].speed_limit = rate;
            }
            return Err(error);
        }
        for &(index, _) in &previous {
            let j = &self.queue.jobs[index];
            if let Some(active) = self.active.get(&j.id) {
                active.live.update(|j| j.speed_limit = limit);
                active.limit.set_limit(crate::pacing::deadline_rate(
                    j.deadline,
                    j.total,
                    j.done,
                    now(),
                    limit,
                ));
            }
        }
        self.update_torrents();
        Ok(json!(selected.len()))
    }

    fn temporary_limit(&mut self, seconds: u32, limit: u64) -> Result<Value> {
        let normal = self.queue.settings.limit;
        let current = if seconds == 0 {
            self.limit_until = None;
            normal
        } else {
            ensure!(
                seconds <= 86400 && (1024..=10_737_418_240).contains(&limit),
                "Invalid temporary speed limit"
            );
            ensure!(
                normal == 0 || limit < normal,
                "Choose a temporary limit below your usual speed"
            );
            self.limit_until = Some(now() + u64::from(seconds) * 1000);
            limit
        };
        self.pool.limiter.set_limit(current);
        self.update_torrents();
        self.revision += 1;
        Ok(Value::Null)
    }

    fn act(&mut self, action: Action, ids: Vec<Uuid>) -> Result<Value> {
        use Action::*;
        if action == Restore {
            self.focus = None;
            self.revision += 1;
            return Ok(json!(1));
        }
        if action == Prioritize {
            ensure!(ids.len() == 1, "Choose one download to finish first");
            return self.prioritize(ids[0]);
        }
        let all = matches!(action, PauseAll | ResumeAll | ClearCompleted);
        if action == RetryPublic {
            ensure!(ids.len() == 1, "Choose one public magnet");
        }
        let ids: HashSet<_> = ids.into_iter().collect();
        ensure!(all || !ids.is_empty(), "Select a download first");
        let old = self.queue.jobs.clone();
        let jobs = &mut self.queue.jobs;
        let mut remove = Vec::new();
        let mut interrupt = Vec::new();
        let mut resume_after_pause = Vec::new();
        let mut affected = 0;
        match action {
            Top | Up | Down => {
                let chosen = |j: &Job| ids.contains(&j.id);
                match action {
                    Top => jobs.sort_by_key(|j| !chosen(j)),
                    Up => {
                        for i in 1..jobs.len() {
                            if chosen(&jobs[i]) && !chosen(&jobs[i - 1]) {
                                jobs.swap(i, i - 1);
                            }
                        }
                    }
                    Down => {
                        for i in (1..jobs.len()).rev() {
                            if chosen(&jobs[i - 1]) && !chosen(&jobs[i]) {
                                jobs.swap(i - 1, i);
                            }
                        }
                    }
                    _ => unreachable!(),
                }
                affected = ids.len();
            }
            _ => jobs.retain_mut(|j| {
                if !(all || ids.contains(&j.id)) || self.removing.contains(&j.id) {
                    return true;
                }
                if j.status == Status::Pausing {
                    match action {
                        Resume | ResumeAll => {
                            j.stop(Status::Queued);
                            j.error = None;
                            j.scheduled = None;
                            resume_after_pause.push(j.id);
                        }
                        Remove => interrupt.push(j.id),
                        _ => return true,
                    }
                    affected += 1;
                    return true;
                }
                match action {
                    Pause | PauseAll
                        if j.status.active()
                            || j.status == Status::Queued
                            || (action == Pause && j.status == Status::Scheduled) =>
                    {
                        if self.active.contains_key(&j.id) {
                            j.stop(Status::Pausing);
                            interrupt.push(j.id);
                        } else {
                            j.stop(Status::Paused);
                        }
                    }
                    RetryPublic
                        if matches!(j.status, Status::Paused | Status::Failed)
                            && j.torrent
                                .as_ref()
                                .is_some_and(|t| !t.private && !t.from_file && t.files == 0) =>
                    {
                        if let Some(info) = &mut j.torrent {
                            info.public_search = true;
                        }
                        j.stop(Status::Queued);
                        j.error = None;
                        j.scheduled = None;
                    }
                    Resume | ResumeAll
                        if j.status == Status::Paused
                            || (action == Resume
                                && matches!(j.status, Status::Scheduled | Status::Failed)) =>
                    {
                        j.stop(Status::Queued);
                        j.error = None;
                        j.scheduled = None;
                    }
                    Remove | ClearCompleted
                        if action == Remove || j.status == Status::Completed =>
                    {
                        if self.active.contains_key(&j.id) {
                            j.stop(Status::Pausing);
                            interrupt.push(j.id);
                        } else {
                            self.forget_source |= j.source_page.is_some();
                            if j.status != Status::Completed {
                                remove.push(work::Cleanup::from(&*j));
                            }
                            affected += 1;
                            return false;
                        }
                    }
                    _ => return true,
                }
                affected += 1;
                true
            }),
        }
        let restore = action == PauseAll
            || action == ResumeAll
            || (matches!(action, Pause | Remove) && self.focus.is_some_and(|id| ids.contains(&id)));
        if affected == 0 && !restore {
            return Ok(json!(0));
        }
        let before = self.queue.cleanup.len();
        self.queue.cleanup.extend(remove);
        if let Err(e) = self.save() {
            self.queue.jobs = old;
            self.queue.cleanup.truncate(before);
            return Err(e);
        }
        if restore {
            self.focus = None;
        }
        if action == PauseAll {
            self.held.clear();
            self.backoffs.clear();
        }
        if matches!(action, Pause | Remove) {
            self.held.retain(|id| !ids.contains(id));
            self.backoffs.retain(|id, _| !ids.contains(id));
        }
        self.held.extend(resume_after_pause);
        for id in interrupt {
            if action == Remove {
                self.removing.insert(id);
            }
            if let Some(a) = self.active.get(&id) {
                a.cancel.cancel();
            }
        }
        Ok(json!(affected))
    }

    /// Only yield transfers with a resumable segment plan. A stream or a
    /// media conversion may be unable to resume, so let it finish in place.
    fn prioritize(&mut self, id: Uuid) -> Result<Value> {
        let job = self
            .queue
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .context("This download was removed")?;
        ensure!(
            !matches!(
                job.status,
                Status::Completed | Status::Pausing | Status::Verifying
            ),
            "Choose an unfinished download"
        );
        if matches!(
            job.status,
            Status::Paused | Status::Failed | Status::Scheduled
        ) {
            let old = job.clone();
            job.stop(Status::Queued);
            job.scheduled = None;
            job.error = None;
            if let Err(e) = self.save() {
                if let Some(job) = self.queue.jobs.iter_mut().find(|j| j.id == id) {
                    *job = old;
                }
                return Err(e);
            }
        }
        self.focus = Some(id);
        self.revision += 1;
        Ok(json!(1))
    }

    // A priority file waiting for connectivity or Retry-After cannot use a slot.
    // Keep its priority choice, but let healthy work run until it becomes ready.
    fn yield_others(&mut self, offline: bool, now: u64) -> Option<Uuid> {
        let first = self.focus?;
        let target = self.queue.jobs.iter().find(|j| j.id == first)?;
        if target.status == Status::Queued
            && (target.retry_at.is_some_and(|t| t > now)
                || (offline && crate::connectivity::needs_internet(target)))
        {
            return None;
        }
        for job in &mut self.queue.jobs {
            if job.id != first
                && job.resumable
                && job.quality.is_none()
                && job.status == Status::Downloading
                && let Some(a) = self.active.get(&job.id)
                && !a.cancel.is_cancelled()
            {
                self.held.insert(job.id);
                a.cancel.cancel();
                // Leave the on-disk state resumable even on a sudden exit.
                job.stop(Status::Queued);
                self.revision += 1;
            }
        }
        Some(first)
    }

    /// Only drain tickets that were committed with the queue. A crash between
    /// deletion and the next save just replays an idempotent ownership check.
    fn retry_cleanup(&mut self) {
        if self.dirty || self.queue.cleanup.is_empty() {
            return;
        }
        self.last_cleanup = Instant::now();
        let mut first_error = None;
        self.queue.cleanup.retain(|item| match item.run() {
            Ok(()) => false,
            Err(e) => {
                first_error.get_or_insert(e);
                true
            }
        });
        let warning = first_error
            .map(|e| format!("Some temporary files could not be cleared. Rill will retry. {e}"));
        if self.cleanup_warning != warning {
            self.cleanup_warning = warning;
            self.revision += 1;
        }
    }

    fn synchronize(&mut self) {
        if self.active.is_empty() {
            return;
        }
        let t = Instant::now();
        let wall = now();
        let mut measured = 0_u64;
        for job in &mut self.queue.jobs {
            if let Some(a) = self.active.get_mut(&job.id) {
                if job.status == Status::Pausing || self.held.contains(&job.id) {
                    continue;
                }
                let mut latest = a.live.get();
                update_meter(&mut latest, &mut a.meter, t);
                if latest.deadline.is_some() {
                    let target = crate::pacing::deadline_rate(
                        latest.deadline,
                        latest.total,
                        latest.done,
                        wall,
                        latest.speed_limit,
                    );
                    let current = a.limit.rate();
                    if current.abs_diff(target) > target / 50
                        || current > latest.speed_limit && latest.speed_limit > 0
                    {
                        a.limit.set_limit(target);
                    }
                }
                if latest.quality.is_none() && latest.torrent.is_none() {
                    measured = measured.saturating_add(latest.speed);
                }
                *job = latest;
            }
        }
        self.pool.gaming.tick(measured, t);
    }

    fn schedule(&mut self, network: &watch::Receiver<bool>) {
        let offline = *network.borrow();
        let now = now();
        let focus = self.yield_others(offline, now);
        let settings = &self.queue.settings;
        self.next_due = None;
        let mut queue: Vec<_> = self
            .queue
            .jobs
            .iter_mut()
            .filter(|job| matches!(job.status, Status::Queued | Status::Scheduled))
            .collect();
        if queue.iter().any(|j| j.deadline.is_some()) {
            queue.sort_by_key(|j| j.deadline.unwrap_or(u64::MAX));
        }
        for job in queue {
            if job.status == Status::Scheduled && job.scheduled.is_none_or(|t| t <= now) {
                job.status = Status::Queued;
                job.scheduled = None;
                self.dirty = true;
                self.revision += 1;
            }
            if let (Status::Scheduled, Some(due)) = (job.status, job.scheduled) {
                self.next_due = Some(self.next_due.map_or(due, |t| t.min(due)));
            }
            if job.status != Status::Queued || self.active.contains_key(&job.id) {
                continue;
            }
            let blocked = offline && crate::connectivity::needs_internet(job);
            let retry_at = job.retry_at.filter(|&t| t > now);
            if let Some(due) = retry_at {
                self.next_due = Some(self.next_due.map_or(due, |t| t.min(due)));
            }
            let note = if blocked {
                Some("Waiting for network")
            } else {
                retry_at.map(|_| "Waiting to retry")
            };
            if job.note.as_deref() != note || job.retry_at != retry_at {
                job.note = note.map(str::to_string);
                job.retry_at = retry_at;
                self.revision += 1;
            }
            if blocked || retry_at.is_some() || focus.is_some_and(|f| f != job.id) {
                continue;
            }
            // Extra slots are only available to the batch that requested them.
            // Its ceiling includes other transfers, so boosts never stack. A
            // lower limit restricts just this group and leaves room for others.
            let ceiling = job.batch.map_or(settings.concurrent, |batch| {
                settings.concurrent.max(batch.limit)
            });
            if self.active.len() >= ceiling {
                continue;
            }
            if let Some(batch) = job.batch
                && batch.limit > 0
                && self
                    .active
                    .values()
                    .filter(|a| a.batch_id == Some(batch.id))
                    .count()
                    >= batch.limit
            {
                continue;
            }
            let id = job.id;
            job.stop(Status::Connecting);
            job.expired = false;
            job.error = None;
            job.sha256 = None;
            job.media_height = None;
            job.resumable = false;
            let cancel = CancellationToken::new();
            let live = Live::new(job.clone());
            let limit = Arc::new(Limiter::new(crate::pacing::deadline_rate(
                job.deadline,
                job.total,
                job.done,
                now,
                job.speed_limit,
            )));
            let pool = self.pool.for_file(limit.clone());
            let torrents = job.torrent.as_ref().map(|_| {
                let ctl = crate::torrent::Control::new(settings);
                ctl.update(settings, pool.effective_rate());
                ctl
            });
            self.active.insert(
                id,
                Active {
                    live: live.clone(),
                    batch_id: job.batch.map(|batch| batch.id),
                    limit,
                    torrents: torrents.clone(),
                    cancel: cancel.clone(),
                    meter: Speed::default(),
                },
            );
            let (job, mut settings) = (job.clone(), settings.clone());
            settings.limit = pool.effective_rate();
            let control = transfer::Control {
                torrents,
                cancel,
                offline: network.clone(),
                retry: self.backoffs.remove(&id),
            };
            self.tasks.spawn(async move {
                let run = transfer::run(pool, &job, &live, settings, control);
                let result = AssertUnwindSafe(run)
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| {
                        Err(anyhow!("Transfer stopped unexpectedly. You can retry it."))
                    });
                if !matches!(result, Ok(transfer::Outcome::Finished(_))) {
                    let stopped = live.get();
                    if stopped.torrent.is_none() && stopped.quality.is_none() && !stopped.resumable
                    {
                        match work::discard_stream(&stopped) {
                            Ok(true) => live.update(|job| {
                                job.done = 0;
                                job.parts.clear();
                            }),
                            Ok(false) => {}
                            Err(_) => live.update(|job| {
                                job.note = Some("Partial data is still in use.".into());
                            }),
                        }
                    }
                }
                (id, result)
            });
            self.revision += 1;
        }
    }

    fn finish(&mut self, (id, result): Outcome) {
        let Some(a) = self.active.remove(&id) else {
            return;
        };
        if self.active.is_empty() {
            self.pool.gaming.reset();
        }
        let mut job = a.live.get();
        let Some(index) = self.queue.jobs.iter().position(|j| j.id == id) else {
            return;
        };
        let paused = self.queue.jobs[index].status == Status::Pausing;
        let had_page = self.queue.jobs[index].source_page.is_some();
        let removed = self.removing.remove(&id);
        let hold = self.held.remove(&id);
        match result {
            Ok(transfer::Outcome::Finished(saved)) => complete(&mut job, saved),
            Ok(transfer::Outcome::Deferred(retry)) if !removed && !paused && !hold => {
                job.stop(Status::Queued);
                job.retry_at = (retry.until != 0).then_some(retry.until);
                self.backoffs.insert(id, retry);
            }
            Ok(transfer::Outcome::Paused | transfer::Outcome::Deferred(_)) => job.stop(
                if hold || (self.shutdown.is_some() && !paused && self.queue.settings.auto_resume) {
                    Status::Queued
                } else {
                    Status::Paused
                },
            ),
            Err(e) => {
                job.stop(Status::Failed);
                job.expired = crate::http::expired(&e);
                job.error = Some(format!("{e:#}"));
            }
        }
        // A deferred job temporarily returned its slot, but the user's
        // priority choice still applies when its retry becomes eligible.
        if self.focus == Some(id) && (removed || job.status != Status::Queued) {
            self.focus = None;
        }
        if removed {
            self.queue.jobs.remove(index);
        } else {
            self.queue.jobs[index] = job.clone();
        }
        if removed || job.status == Status::Completed {
            self.forget_source |= had_page;
            self.queue.cleanup.push(work::Cleanup::from(&job));
        }
        if self.save().is_ok()
            && !removed
            && self.shutdown.is_none()
            && self.queue.settings.notifications
            && let Some(summary) = self.completion(&job)
        {
            let _ = self.notices.send(summary);
        }
    }

    /// Only the worker that settles the last outstanding member announces it.
    /// Looking at the durable group also handles a pause and a later restart.
    fn completion(&self, job: &Job) -> Option<Completion> {
        if !matches!(job.status, Status::Completed | Status::Failed) {
            return None;
        }
        let Some(group) = job.batch else {
            return Some(Completion {
                completed: usize::from(job.status == Status::Completed),
                failed: usize::from(job.status == Status::Failed),
            });
        };
        let mut summary = Completion::default();
        for item in self
            .queue
            .jobs
            .iter()
            .filter(|j| j.batch.is_some_and(|batch| batch.id == group.id))
        {
            match item.status {
                Status::Completed => summary.completed += 1,
                Status::Failed => summary.failed += 1,
                _ => return None,
            }
        }
        Some(summary)
    }

    async fn run(mut self, mut rx: mpsc::Receiver<(Command, Reply)>) {
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut network = crate::connectivity::monitor();
        self.schedule(&network);
        loop {
            let revision = self.revision;
            let needs_tick = !self.active.is_empty()
                || self.next_due.is_some()
                || self.limit_until.is_some()
                || self.dirty
                || !self.queue.cleanup.is_empty();
            tokio::select! {
                Ok(()) = network.changed(), if self.shutdown.is_none() => {
                    self.revision += 1;
                }
                req = rx.recv(), if self.shutdown.is_none() => {
                    match req {
                        Some((Command::Shutdown, tx)) => self.shutdown = Some(tx),
                        Some((Command::InstallUpdate(package), tx)) => {
                            // No new work can start between the final idle
                            // check and the handoff. A failed swap leaves the
                            // existing service available, including the tray.
                            let result = self.check_update_idle()
                                .and_then(|()| self.save())
                                .and_then(|()| package.install());
                            let restarted = result.is_ok();
                            let _ = tx.send(result.map(|()| Value::Null));
                            if restarted { break; }
                        }
                        None => self.shutdown = Some(oneshot::channel().0),
                        Some((cmd, tx)) => {
                            let _ = tx.send(self.dispatch(cmd));
                        }
                    }
                    if self.shutdown.is_some() {
                        rx.close();
                        for active in self.active.values() {
                            active.cancel.cancel();
                        }
                    }
                }
                Some(result) = self.tasks.join_next(), if !self.tasks.is_empty() => {
                    match result {
                        Ok(outcome) => self.finish(outcome),
                        Err(e) => self.warning = Some(format!("A worker stopped unexpectedly. {e}")),
                    }
                }
                _ = tick.tick(), if needs_tick => {
                    if self.limit_until.is_some_and(|t| t <= now()) {
                        let _ = self.temporary_limit(0, 0);
                    }
                    self.synchronize();
                    self.yield_others(*network.borrow(), now());
                    if self.dirty && self.last_saved.elapsed() >= Duration::from_secs(4) {
                        self.last_saved = Instant::now();
                        let _ = self.save();
                    } else if !self.queue.cleanup.is_empty()
                        && self.last_cleanup.elapsed() >= Duration::from_secs(10) {
                        self.retry_cleanup();
                    }
                }
            }
            if self.shutdown.is_none() {
                if self.revision != revision || self.next_due.is_some_and(|t| t <= now()) {
                    self.schedule(&network);
                }
            } else if self.tasks.is_empty() {
                let result = self.save().map(|_| Value::Null);
                if let Some(tx) = self.shutdown.take() {
                    let _ = tx.send(result);
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn save_warning_distinguishes_windows_access_denial_from_sharing_errors() {
        let warning = |code| {
            let cause = std::io::Error::from_raw_os_error(code);
            let error = anyhow::Error::new(cause).context("Cannot replace queue.json.bak");
            queue_save_warning(&error)
        };
        assert!(warning(5).contains("Windows denied access"));
        assert!(warning(5).contains("queue.json.bak"));
        for code in [32, 33] {
            assert!(warning(code).contains("locked"));
        }
        assert!(warning(112).contains("Cannot replace queue.json.bak"));
    }

    #[test]
    fn reconnects_ignore_restored_bytes_and_restart_the_forecast() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut job = Add {
            urls: "https://example.invalid/file.bin".into(),
            folder: Some(root.path().into()),
            ..Add::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        let mut meter = Speed::default();
        let mut now = Instant::now();
        for status in [Status::Connecting, Status::Retrying, Status::Verifying] {
            job.status = status;
            update_meter(&mut job, &mut meter, now);
            assert_eq!((job.speed, job.eta), (0, None));

            job.status = Status::Downloading;
            job.done += 1_000_000;
            job.total = None;
            for i in 0..=5 {
                now += Duration::from_secs(1);
                if i > 0 {
                    job.done += 100;
                }
                update_meter(&mut job, &mut meter, now);
                assert_eq!(job.speed, if i == 0 { 0 } else { 100 });
                assert_eq!(job.eta, None);
            }
            job.total = Some(job.done + 1000);
            update_meter(&mut job, &mut meter, now);
            assert_eq!(job.eta, Some(10));
        }
        Ok(())
    }

    #[test]
    fn torrent_speed_tracks_peer_bytes_between_verified_pieces() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut job = Add {
            urls: "magnet:?xt=urn:btih:0123456789012345678901234567890123456789".into(),
            folder: Some(root.path().into()),
            ..Add::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        job.status = Status::Downloading;
        job.total = Some(16 * 1024 * 1024);
        let mut meter = Speed::default();
        let start = Instant::now();
        for seconds in 0..=10 {
            let info = job.torrent.as_mut().unwrap();
            info.fetched = seconds * 1024 * 1024;
            info.remaining = Some(job.total.unwrap() - info.fetched);
            job.done = (seconds / 8) * 8 * 1024 * 1024;
            update_meter(&mut job, &mut meter, start + Duration::from_secs(seconds));
            if seconds > 0 {
                assert_eq!(job.speed, 1024 * 1024);
            }
            if seconds >= 5 {
                assert_eq!(job.eta, Some(16 - seconds));
            }
        }
        Ok(())
    }

    #[test]
    fn eta_ranges_follow_snapshot_and_poll_counters_until_pause() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut engine = Manager::new(root.path().into())?;
        for (url, total) in [
            ("https://example.invalid/file.bin", Some(100_000)),
            (
                "magnet:?xt=urn:btih:0123456789012345678901234567890123456789",
                Some(160_000),
            ),
            ("https://example.invalid/unknown.bin", None),
        ] {
            let mut job = Add {
                urls: url.into(),
                folder: Some(root.path().into()),
                ..Add::default()
            }
            .prepare(&engine.queue.settings)?
            .remove(0);
            job.status = Status::Downloading;
            job.total = total;
            let mut meter = Speed::default();
            let mut time = Instant::now();
            update_meter(&mut job, &mut meter, time);
            for rate in [1_000, 3_000, 1_000, 3_000] {
                for _ in 0..5 {
                    time += Duration::from_secs(1);
                    if let Some(info) = &mut job.torrent {
                        // No whole piece has been checked yet.
                        info.fetched += rate;
                        info.remaining = total.map(|n| n - info.fetched);
                    } else {
                        job.done += rate;
                    }
                    update_meter(&mut job, &mut meter, time);
                }
            }
            engine.active.insert(
                job.id,
                Active {
                    live: Live::new(job.clone()),
                    batch_id: None,
                    limit: Arc::new(Limiter::new(0)),
                    torrents: None,
                    cancel: CancellationToken::new(),
                    meter,
                },
            );
            engine.queue.jobs.push(job);
        }
        let direct = engine.queue.jobs[0].id;
        let torrent = engine.queue.jobs[1].id;
        // Workers can have advanced since the last engine tick. Do not
        // pair these newer byte counts with an older displayed ETA.
        engine.active[&direct].live.update(|job| job.done += 55_000);
        engine.active[&torrent].live.update(|job| {
            job.torrent.as_mut().unwrap().remaining = Some(5_000);
        });
        let expected = json!({
            (direct.to_string()): {"fast":20, "slow":60},
            (torrent.to_string()): {"fast":40, "slow":120},
        });
        let snapshot = engine.dispatch(Command::Snapshot)?;
        assert_eq!(snapshot["performance"]["eta_ranges"], expected);
        assert_eq!(snapshot["jobs"][0]["eta"], 30);
        assert_eq!(snapshot["jobs"][1]["eta"], 60);
        assert!(snapshot["jobs"][2]["eta"].is_null());
        assert!(snapshot["jobs"][0].get("eta_ranges").is_none());

        // A long inactive queue must not enlarge either live map or updates.
        let mut waiting = engine.queue.jobs[0].clone();
        waiting.stop(Status::Paused);
        for id in 1..=1_000 {
            waiting.id = Uuid::from_u128(id);
            engine.queue.jobs.push(waiting.clone());
        }
        let revision = engine.revision;
        let poll = engine.dispatch(Command::Poll { revision })?;
        assert_eq!(poll["performance"]["eta_ranges"], expected);
        assert_eq!(poll["updates"], snapshot["jobs"]);
        let activity = engine.dispatch(Command::Activity { revision })?;
        assert!(activity.get("performance").is_none());
        engine.queue.jobs.truncate(engine.active.len());

        // The active meters survive until cancellation finishes.
        engine.act(Action::Pause, vec![direct, torrent])?;
        let paused = engine.dispatch(Command::Snapshot)?;
        assert_eq!(paused["performance"]["eta_ranges"], json!({}));
        Ok(())
    }

    #[test]
    fn empty_commands_only_accept_their_tag() {
        for cmd in ["snapshot", "shutdown"] {
            assert!(serde_json::from_value::<Command>(json!({"cmd":cmd})).is_ok());
            assert!(serde_json::from_value::<Command>(json!({"cmd":cmd,"extra":1})).is_err());
        }
    }

    #[test]
    fn browser_buttons_operate_only_on_the_eligible_row() -> Result<()> {
        use crate::wire::Control::{Pause, Resume, Retry};
        let root = tempfile::tempdir()?;
        let mut engine = Manager::new(root.path().into())?;
        let _ = engine.dispatch(Command::Add {
            input: Box::new(Add {
                urls: "https://example.org/one\nhttps://example.org/two".into(),
                folder: Some(root.path().into()),
                ..Default::default()
            }),
            ticket: None,
        })?;
        let id = engine.queue.jobs[0].id;
        let cmd = |operation| Command::BrowserControl {
            id,
            operation,
            store: false,
        };
        engine.queue.jobs[0].url = "https://www.youtube.com/watch?v=abcdefghijk".into();
        let store_view = engine.dispatch(Command::BrowserQueue { store: true })?;
        assert_eq!(store_view["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            engine.dispatch(Command::BrowserControl {
                id,
                operation: Pause,
                store: true
            })?,
            0
        );
        assert_eq!(engine.dispatch(cmd(Pause))?, 1);
        assert_eq!(engine.queue.jobs[0].status, Status::Paused);
        assert_eq!(engine.dispatch(cmd(Pause))?, 0);
        assert_eq!(engine.dispatch(cmd(Retry))?, 0);
        assert_eq!(engine.dispatch(cmd(Resume))?, 1);
        assert_eq!(engine.queue.jobs[0].status, Status::Queued);
        engine.queue.jobs[0].stop(Status::Failed);
        engine.queue.jobs[0].error = Some("Lost connection".into());
        assert_eq!(engine.dispatch(cmd(Resume))?, 0);
        assert_eq!(engine.dispatch(cmd(Retry))?, 1);
        assert!(engine.queue.jobs[0].error.is_none());
        engine.removing.insert(id);
        assert_eq!(engine.dispatch(cmd(Pause))?, 0);
        engine.removing.remove(&id);
        engine.queue.jobs[0].stop(Status::Completed);
        for operation in [Pause, Resume, Retry] {
            assert_eq!(engine.dispatch(cmd(operation))?, 0);
        }
        assert_eq!(engine.queue.jobs[1].status, Status::Queued);
        assert!(
            serde_json::from_value::<Command>(
                json!({"cmd":"browser_control", "id":id, "operation":"pause"})
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_browser_delivery_is_saved_once_even_after_a_restart() -> Result<()> {
        let root = tempfile::tempdir()?;
        let id = Uuid::new_v4();
        let mut engine = Manager::new(root.path().into())?;
        let send = |quality: &str| Command::Add {
            input: Box::new(Add {
                urls: "https://x.com/demo/status/123".into(),
                quality: Some(quality.to_owned()),
                folder: Some(root.path().into()),
                paused: true,
                ..Add::default()
            }),
            ticket: Some(id),
        };
        assert_eq!(engine.dispatch(Command::Receipt { id })?, false);
        assert_eq!(engine.dispatch(send("best"))?, json!([id]));
        assert_eq!(engine.dispatch(Command::Receipt { id })?, true);
        assert_eq!(engine.dispatch(send("best"))?, json!([id]));
        assert_eq!(engine.queue.jobs.len(), 1);
        drop(engine);
        let mut engine = Manager::new(root.path().into())?;
        assert_eq!(engine.dispatch(Command::Receipt { id })?, true);
        assert_eq!(engine.dispatch(send("best"))?, json!([id]));
        assert!(engine.dispatch(send("gif")).is_err());
        assert_eq!(engine.queue.jobs.len(), 1);
        assert!(serde_json::from_value::<Command>(json!({"cmd":"receipt","id":id})).is_err());
        assert!(
            serde_json::from_value::<Command>(
                json!({"cmd":"add","input":{"urls":"https://example.org"},"ticket":id})
            )
            .is_err()
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn only_a_successful_torrent_add_can_change_upload_consent() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir()?;
        let mut engine = Manager::new(root.path().into())?;
        let make = |urls: &str, enable| Command::Add {
            input: Box::new(Add {
                urls: urls.into(),
                folder: Some(root.path().into()),
                paused: true,
                torrent_upload: Some(enable),
                ..Add::default()
            }),
            ticket: None,
        };
        let magnet = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789";
        assert!(
            engine
                .dispatch(make("https://example.invalid/file", true))
                .is_err()
        );
        assert!(!engine.queue.settings.torrent_upload);
        engine.save()?;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&engine.path)?;
        assert!(engine.dispatch(make(magnet, true)).is_err());
        assert!(engine.queue.jobs.is_empty());
        assert!(!engine.queue.settings.torrent_upload);
        drop(lock);
        engine.dispatch(make(magnet, true))?;
        assert!(engine.queue.settings.torrent_upload);
        assert!(engine.dispatch(make(magnet, false)).is_err());
        assert!(engine.queue.settings.torrent_upload);
        drop(engine);
        let restored = Manager::new(root.path().into())?;
        assert!(restored.queue.settings.torrent_upload);
        assert_eq!(restored.queue.jobs.len(), 1);
        Ok(())
    }

    #[test]
    fn upgrades_require_an_idle_queue_even_without_a_tray() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut engine = Manager::new(root.path().into())?;
        engine.queue.settings.tray = false;
        engine.dispatch(Command::CheckUpdateIdle)?;
        engine.dispatch(Command::Add {
            input: Box::new(Add {
                urls: "https://example.invalid/file".into(),
                folder: Some(root.path().into()),
                ..Add::default()
            }),
            ticket: None,
        })?;
        for status in [
            Status::Queued,
            Status::Connecting,
            Status::Downloading,
            Status::Verifying,
            Status::Retrying,
            Status::Pausing,
            Status::Scheduled,
        ] {
            engine.queue.jobs[0].status = status;
            assert!(engine.dispatch(Command::CheckUpdateIdle).is_err());
        }
        engine.queue.jobs[0].scheduled = Some(now() + 3_600_000);
        engine.dispatch(Command::CheckUpdateIdle)?;
        for status in [Status::Paused, Status::Completed, Status::Failed] {
            engine.queue.jobs[0].status = status;
            engine.dispatch(Command::CheckUpdateIdle)?;
        }
        for cmd in ["check_update_idle", "install_update"] {
            assert!(serde_json::from_value::<Command>(json!({"cmd":cmd})).is_err());
        }
        Ok(())
    }

    #[test]
    fn idle_poll_does_not_resend_history_and_close_reads_current_queue() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut engine = Manager::new(root.path().into())?;
        engine.queue.settings.tray = true;
        let revision = engine.revision;
        assert!(engine.dispatch(Command::Poll { revision })?.is_null());
        assert_eq!(engine.dispatch(Command::KeepRunning)?, false);
        let input = Add {
            urls: "https://example.invalid/upcoming".into(),
            folder: Some(root.path().into()),
            scheduled: Some(now() + 60_000),
            ..Add::default()
        };
        engine.dispatch(Command::Add {
            input: Box::new(input),
            ticket: None,
        })?;
        assert_eq!(engine.dispatch(Command::KeepRunning)?, true);
        let update = engine.dispatch(Command::Poll { revision })?;
        assert_eq!(update["jobs"].as_array().unwrap().len(), 1);
        let tray = engine.dispatch(Command::Activity { revision })?;
        assert_eq!(tray["updates"], json!([]));
        assert_eq!(tray["settings"]["keep_awake"], false);
        assert!(!tray.to_string().contains("upcoming"));
        assert!(
            engine
                .dispatch(Command::Activity {
                    revision: engine.revision
                })?
                .is_null()
        );
        assert!(
            engine
                .dispatch(Command::Poll {
                    revision: engine.revision
                })?
                .is_null()
        );
        let settings = Settings {
            tray: false,
            ..engine.queue.settings.clone()
        };
        engine.dispatch(Command::Settings { settings })?;
        assert_eq!(engine.dispatch(Command::KeepRunning)?, false);
        engine.queue.settings.tray = true;
        let id = engine.queue.jobs[0].id;
        engine.act(Action::Pause, vec![id])?;
        assert_eq!(engine.dispatch(Command::KeepRunning)?, false);
        Ok(())
    }

    #[test]
    fn migrate_legacy_jobs_and_isolate_invalid_records() -> Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("queue.json");
        let job = Add {
            urls: "https://example.invalid/test.zip?signature=secret".into(),
            folder: Some(root.path().into()),
            ..Add::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        let saved = json!({
            "settings":{"folder":root.path(),"limit":1,"retries":40,"concurrent":0,"connections":90,"newField":true},
            "jobs":[job,job,{"broken":true}]
        });
        std::fs::write(&file, serde_json::to_vec(&saved)?)?;
        let mut manager = Manager::new(root.path().into())?;
        assert_eq!(manager.queue.jobs.len(), 1);
        assert_eq!(manager.queue.jobs[0].status, Status::Paused);
        let settings = &manager.queue.settings;
        assert_eq!(
            (
                settings.limit,
                settings.retries,
                settings.concurrent,
                settings.connections
            ),
            (1024, 10, 1, 16)
        );
        assert!(
            manager.dispatch(Command::Snapshot)?["warning"]
                .as_str()
                .unwrap()
                .contains("2 invalid")
        );
        for path in [file.clone(), root.path().join("queue.json.bak")] {
            assert!(!std::fs::read_to_string(path)?.contains("secret"));
        }
        let archive = std::fs::read_dir(root.path())?
            .flatten()
            .find(|e| e.path().extension().is_some_and(|x| x == "dpapi"))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&crate::privacy::unprotect(&std::fs::read(
                archive.path()
            )?)?)?,
            saved
        );
        assert!(Manager::new(root.path().into())?.recovery.is_none());
        Ok(())
    }

    #[test]
    fn damaged_entry_does_not_hide_other_encrypted_downloads() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut job = Add {
            urls: "https://example.invalid/archive.zip".into(),
            folder: Some(root.path().into()),
            paused: true,
            ..Add::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        let mut entries = vec![json!(job), json!({"invalid":"entry"})];
        job.id = Uuid::new_v4();
        job.url = "invalid".into();
        entries.push(json!(job));
        let disk = json!({"settings":{"future":true},"jobs":crate::privacy::encode(&entries)?});
        std::fs::write(root.path().join("queue.json"), serde_json::to_vec(&disk)?)?;
        let mut engine = Manager::new(root.path().into())?;
        assert_eq!(engine.queue.jobs.len(), 1);
        engine.queue.settings.folder = PathBuf::from(r"?:\missing");
        let settings = Settings {
            limit: 2048,
            ..engine.queue.settings.clone()
        };
        engine.dispatch(Command::Settings { settings })?;
        let snap = engine.dispatch(Command::Snapshot)?;
        assert_eq!(snap["effective_limit"], 2048);
        assert!(snap["warning"].as_str().unwrap().contains("2 invalid"));
        Ok(())
    }

    #[test]
    fn recovery_from_backup_is_visible_after_the_next_save() -> Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("queue.json");
        storage::save(&file, &Queue::default())?;
        std::fs::write(&file, b"{")?;
        let mut engine = Manager::new(root.path().into())?;
        engine.save()?;
        assert!(
            engine.dispatch(Command::Snapshot)?["warning"]
                .as_str()
                .unwrap()
                .contains("backup")
        );
        Ok(())
    }

    #[test]
    fn resume_and_remove_while_pausing_are_honored() -> Result<()> {
        for action in [Action::Resume, Action::Remove] {
            let root = tempfile::tempdir()?;
            let mut engine = Manager::new(root.path().into())?;
            let mut job = Add {
                urls: "https://example.invalid/a.bin".into(),
                folder: Some(root.path().into()),
                ..Add::default()
            }
            .prepare(&Settings::default())?
            .remove(0);
            job.status = Status::Downloading;
            let id = job.id;
            engine.active.insert(
                id,
                Active {
                    live: Live::new(job.clone()),
                    batch_id: None,
                    limit: Arc::new(Limiter::new(0)),
                    torrents: None,
                    cancel: CancellationToken::new(),
                    meter: Speed::default(),
                },
            );
            engine.queue.jobs.push(job);
            engine.act(Action::Pause, vec![id])?;
            assert_eq!(engine.act(action, vec![id])?, 1);
            engine.synchronize();
            engine.finish((id, Ok(transfer::Outcome::Paused)));
            if action == Action::Remove {
                assert!(engine.queue.jobs.is_empty());
            } else {
                assert_eq!(engine.queue.jobs[0].status, Status::Queued);
            }
        }
        Ok(())
    }

    #[test]
    fn cleanup_never_consumes_a_restored_transfer_or_a_plaintext_ticket() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("queue.json");
        let mut queue = Queue::default();
        let job = Add {
            urls: "https://example.invalid/partial".into(),
            folder: Some(root.path().into()),
            paused: true,
            ..Add::default()
        }
        .prepare(&queue.settings)?
        .remove(0);
        let dir = work::prepare(&job)?;
        let part = dir.join("download.part");
        std::fs::write(&part, b"keep my data")?;
        let ticket = work::Cleanup::from(&job);
        queue.cleanup.push(ticket.clone());
        queue.jobs.push(job.clone());
        storage::save(&path, &queue)?;
        let engine = Manager::new(root.path().into())?;
        assert_eq!(engine.queue.jobs.len(), 1);
        assert!(engine.queue.cleanup.is_empty());
        assert!(engine.recovery.is_some());
        assert_eq!(std::fs::read(&part)?, b"keep my data");
        let forged = json!({"settings":{}, "jobs":[], "cleanup":[ticket]});
        storage::save(&path, &forged)?;
        let engine = Manager::new(root.path().into())?;
        assert!(engine.recovery.is_some());
        assert!(engine.queue.cleanup.is_empty());
        assert_eq!(std::fs::read(&part)?, b"keep my data");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_save_defers_partial_cleanup_until_a_successful_retry() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir()?;
        let mut engine = Manager::new(root.path().into())?;
        let input = Add {
            urls: "https://example.invalid/partial".into(),
            folder: Some(root.path().into()),
            paused: true,
            ..Add::default()
        };
        engine.dispatch(Command::Add {
            input: Box::new(input),
            ticket: None,
        })?;
        let job = engine.queue.jobs.pop().unwrap();
        let staging = work::prepare(&job)?;
        engine.queue.cleanup.push(work::Cleanup::from(&job));
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&engine.path)?;
        assert!(engine.save().is_err());
        assert!(staging.is_dir());
        assert_eq!(engine.queue.cleanup.len(), 1);
        drop(lock);
        engine.save()?;
        assert!(!staging.exists());
        assert!(engine.queue.cleanup.is_empty());
        Ok(())
    }
}
