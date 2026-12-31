//! Share range requests by final origin, including alternate download sources.
//! A file has at most one place in each site's queue. Its owner starts the
//! range (and its stall timer) only after admission. Dropping the future
//! returns the slot even on pause, request failure or panic.
use super::{Arc, Duration, Mutex, Pool};
use std::collections::HashMap;
use tokio::{sync::Notify, time::Instant};
use url::Origin;

type Waiter = Arc<Notify>;

#[derive(Default)]
pub(super) struct Budget {
    sites: Mutex<HashMap<Origin, Site>>,
}

#[derive(Default)]
struct Site {
    starting: usize,
    // Both lists are tiny. At most 16 requests run and 12 files compete.
    active: Vec<Waiter>,
    waiting: Vec<(Waiter, Instant)>,
}

impl Site {
    fn count(&self, file: &Waiter) -> usize {
        self.active
            .iter()
            .filter(|id| Arc::ptr_eq(id, file))
            .count()
    }

    // A batch may include several files already receiving data and several
    // still probing. Give each launch its whole share, then let the active
    // files split the remainder. A two-lane connection keeps the short wait
    // so a slow probe cannot halve the site's usable capacity for a second.
    fn reserve_for_launches(&self, limit: usize, held: usize) -> bool {
        if self.starting == 0 || limit <= 2 {
            return false;
        }
        let mut files = self.starting;
        for (index, file) in self.active.iter().enumerate() {
            if !self.active[..index].iter().any(|f| Arc::ptr_eq(file, f)) {
                files += 1;
            }
        }
        let reserved = self.starting * (limit / files).max(1);
        held >= limit.div_ceil(files) || self.active.len() + reserved >= limit
    }

    // Ties go to the oldest waiter. Under contention, each file gets its
    // first lane before another gets a second, then the spare lanes rotate.
    fn next_index(&self) -> Option<usize> {
        (0..self.waiting.len()).min_by_key(|&i| self.count(&self.waiting[i].0))
    }

    fn next(&self) -> Option<&Waiter> {
        self.next_index().map(|i| &self.waiting[i].0)
    }

    fn wake(&self) {
        if let Some(file) = self.next() {
            file.notify_one();
        }
    }
}

impl Budget {
    pub fn settings_changed(&self) {
        for site in self
            .sites
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            site.wake();
        }
    }

    fn release(&self, origin: &Origin, update: impl FnOnce(&mut Site)) {
        let mut sites = self.sites.lock().unwrap_or_else(|e| e.into_inner());
        let Some(site) = sites.get_mut(origin) else {
            return;
        };
        update(site);
        if site.active.is_empty() && site.waiting.is_empty() && site.starting == 0 {
            sites.remove(origin);
        } else {
            site.wake();
        }
    }
}

pub(super) struct Permit<'a> {
    budget: &'a Budget,
    origin: Origin,
    file: Waiter,
}

impl Permit<'_> {
    // A request may be waiting for headers or another body chunk, so the
    // normal check after a write may not run until the HTTP read timeout.
    // Let an idle range yield too. The scheduler requeues from its last
    // recorded write, just as it does when a range is paused.
    pub async fn lend_if_stalled(&self, pool: &Pool, block: &super::Block) {
        let mut last = block.done();
        let mut idle = false;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let done = block.done();
            if done == last && block.remaining() > 0 && self.can_lend(pool, Instant::now(), idle) {
                return;
            }
            idle = done == last;
            last = done;
        }
    }

    // A late file must not wait through an entire multi-megabyte range on a
    // capped connection. Only lend a spare lane, and only to a file that has
    // received no lane at all after a second. Normal completions are cheaper.
    pub fn should_share(&self, pool: &Pool, now: Instant) -> bool {
        self.can_lend(pool, now, false)
    }

    fn can_lend(&self, pool: &Pool, now: Instant, stalled: bool) -> bool {
        let limit = pool.connection_limit(&self.origin, *pool.connections.borrow());
        let mut sites = self.budget.sites.lock().unwrap_or_else(|e| e.into_inner());
        let Some(site) = sites.get_mut(&self.origin) else {
            return false;
        };
        if site.waiting.is_empty() || site.active.len() < limit {
            return false;
        }
        let held = site.count(&self.file);
        if held < 2 {
            return false;
        }
        let Some(pos) = site.next_index() else {
            return false;
        };
        let fewest = site.count(&site.waiting[pos].0);
        // A productive range only makes way for a file with no slots.
        // After two idle seconds, a 3:1 split can also become 2:2.
        // Requiring a gap of two prevents an odd slot bouncing back and forth.
        if fewest > 0 && (!stalled || held <= fewest + 1) {
            return false;
        }
        let queued = &mut site.waiting[pos].1;
        if now.duration_since(*queued) < Duration::from_secs(1) {
            return false;
        }
        // After a live reduction the excess must drain first. Only the
        // handoff which actually makes room starts the next grace period.
        if site.active.len() == limit {
            *queued = now;
        }
        true
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.budget.release(&self.origin, |site| {
            if let Some(i) = site.active.iter().position(|f| Arc::ptr_eq(f, &self.file)) {
                site.active.swap_remove(i);
            }
        });
    }
}

pub(super) struct Turn<'a> {
    pool: &'a Pool,
    file: Waiter,
    starting: Option<Origin>,
    queued: Vec<Origin>,
    launch_started: Option<Instant>,
    balance_until: Option<Instant>,
    alarm: Option<Instant>,
}

impl<'a> Turn<'a> {
    pub fn new(pool: &'a Pool) -> Self {
        Self {
            pool,
            file: Arc::default(),
            starting: None,
            queued: Vec::new(),
            launch_started: None,
            balance_until: None,
            alarm: None,
        }
    }

    // Register simultaneous launches while resolving the server and setting
    // up the destination. They have no effect on unrelated sites.
    pub fn starting(&mut self, origin: Origin) {
        if self.starting.as_ref() == Some(&origin) {
            return;
        }
        self.ready();
        let mut sites = self
            .pool
            .budget
            .sites
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sites.entry(origin.clone()).or_default().starting += 1;
        self.starting = Some(origin);
    }

    fn ready(&mut self) {
        if let Some(origin) = self.starting.take() {
            self.pool.budget.release(&origin, |site| site.starting -= 1);
        }
    }

    pub fn withdraw(&mut self) {
        self.alarm = None;
        for origin in self.queued.drain(..) {
            self.pool.budget.release(&origin, |site| {
                site.waiting.retain(|(f, _)| !Arc::ptr_eq(f, &self.file));
            });
        }
    }

    pub fn retune(&mut self) {
        self.launch_started = None;
        self.balance_until = None;
        self.alarm = None;
    }

    // A second file starting, sharing or waiting at any of our origins can
    // change observed throughput independently of a connection-count trial.
    pub fn contended(&self) -> bool {
        let sites = self
            .pool
            .budget
            .sites
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sites.values().any(|site| {
            let ours = site.count(&self.file);
            ours > 0
                && (site.starting > 0
                    || ours < site.active.len()
                    || site
                        .waiting
                        .iter()
                        .any(|(id, _)| !Arc::ptr_eq(id, &self.file)))
        })
    }

    // Only split a slow range for a helper if there is idle capacity. A
    // queued file needs that slot more. Admission still rechecks the limit.
    pub fn has_spare(&self, origin: &Origin) -> bool {
        let pool = self.pool;
        let limit = pool.connection_limit(origin, *pool.connections.borrow());
        let sites = pool.budget.sites.lock().unwrap_or_else(|e| e.into_inner());
        sites
            .get(origin)
            .is_none_or(|site| site.waiting.is_empty() && site.active.len() < limit)
    }

    pub fn try_enter(&mut self, origin: &Origin) -> Option<Permit<'a>> {
        if self.starting.as_ref() != Some(origin) {
            self.ready();
        }
        let pool = self.pool;
        let limit = pool.connection_limit(origin, *pool.connections.borrow());
        let mut sites = pool.budget.sites.lock().unwrap_or_else(|e| e.into_inner());
        let site = sites.entry(origin.clone()).or_default();
        // Swap our launch reservation for a position in line atomically.
        let starting = self.starting.take().is_some();
        if starting {
            site.starting -= 1;
        }
        if !self.queued.contains(origin) {
            self.queued.push(origin.clone());
            site.waiting.push((self.file.clone(), Instant::now()));
        }
        if site.active.len() >= limit {
            return None;
        }
        if site.next().is_none_or(|f| !Arc::ptr_eq(f, &self.file)) {
            if starting && site.starting == 0 {
                site.wake();
            }
            return None;
        }
        // Give simultaneous probes time to claim their first lane. Similarly,
        // when the user raises the limit, one worker may see the new setting
        // a little earlier than its peers. Let the others catch up before
        // borrowing their spare lanes. A lone job never waits.
        let held = site.count(&self.file);
        const BALANCE: Duration = Duration::from_millis(40);
        let until = if held > 0 && site.starting > 0 {
            // Retrying never renews a stuck probe's reservation.
            let grace = if site.reserve_for_launches(limit, held) {
                Duration::from_secs(1)
            } else {
                BALANCE
            };
            Some(*self.launch_started.get_or_insert_with(Instant::now) + grace)
        } else if held > 1 && site.active.iter().any(|other| site.count(other) < held) {
            // The last probe just took its first lane. Allow it to claim
            // the rest even if the launch grace has already elapsed.
            Some(
                *self
                    .balance_until
                    .get_or_insert_with(|| Instant::now() + BALANCE),
            )
        } else {
            None
        };
        if until.is_some_and(|t| t > Instant::now()) {
            self.alarm = until;
            return None;
        }
        site.active.push(self.file.clone());
        drop(sites);
        self.withdraw();
        Some(Permit {
            budget: &pool.budget,
            origin: origin.clone(),
            file: self.file.clone(),
        })
    }

    pub async fn wait(&mut self) {
        if let Some(until) = self.alarm.take() {
            let _ = tokio::time::timeout_at(until, self.file.notified()).await;
        } else {
            self.file.notified().await;
        }
    }

    pub async fn enter(&mut self, origin: &Origin) -> Permit<'a> {
        loop {
            if let Some(slot) = self.try_enter(origin) {
                return slot;
            }
            self.wait().await;
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.ready();
        self.withdraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    fn site() -> Origin {
        url::Url::parse("https://example.test/file")
            .unwrap()
            .origin()
    }

    #[test]
    fn tuning_ignores_unrelated_sites_but_waits_for_its_competitors() {
        let pool = Pool::new(reqwest::Client::new(), 0, 2);
        let origin = site();
        let other = url::Url::parse("https://other.test/").unwrap().origin();
        let mut turn = Turn::new(&pool);
        let _ours = turn.try_enter(&origin).unwrap();
        let mut peer = Turn::new(&pool);
        let _elsewhere = peer.try_enter(&other).unwrap();
        assert!(!turn.contended());
        peer.starting(origin.clone());
        assert!(turn.contended());
        let theirs = peer.try_enter(&origin).unwrap();
        assert!(turn.contended());
        let mut waiting = Turn::new(&pool);
        assert!(waiting.try_enter(&origin).is_none());
        drop(theirs);
        assert!(turn.contended());
        drop(waiting);
        assert!(!turn.contended());
    }

    #[tokio::test(start_paused = true)]
    async fn only_one_spare_lane_is_lent_to_a_starved_file() {
        let pool = Pool::new(reqwest::Client::new(), 0, 2);
        let origin = site();
        let mut earlier = Turn::new(&pool);
        let a = earlier.try_enter(&origin).unwrap();
        let b = earlier.try_enter(&origin).unwrap();
        let mut later = Turn::new(&pool);
        assert!(later.try_enter(&origin).is_none());
        assert!(!a.should_share(&pool, Instant::now()));
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(a.should_share(&pool, Instant::now()));
        assert!(!b.should_share(&pool, Instant::now()));
        drop(a);
        let c = later.try_enter(&origin).unwrap();
        let mut next = Turn::new(&pool);
        assert!(next.try_enter(&origin).is_none());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(!b.should_share(&pool, Instant::now()));
        assert!(!c.should_share(&pool, Instant::now()));
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_stalled_request_lends_an_extra_slot_to_an_active_file() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let origin = site();
        let mut early = Turn::new(&pool);
        let mut late = Turn::new(&pool);
        let a = early.try_enter(&origin).unwrap();
        let b = early.try_enter(&origin).unwrap();
        let c = early.try_enter(&origin).unwrap();
        let d = late.try_enter(&origin).unwrap();
        assert!(late.try_enter(&origin).is_none());
        tokio::time::advance(Duration::from_secs(3)).await;
        assert!(!a.should_share(&pool, Instant::now()));
        assert!(a.can_lend(&pool, Instant::now(), true));
        assert!(!b.can_lend(&pool, Instant::now(), true));
        drop(a);
        let e = late.try_enter(&origin).unwrap();
        assert!(late.try_enter(&origin).is_none());
        tokio::time::advance(Duration::from_secs(3)).await;
        assert!(!b.can_lend(&pool, Instant::now(), true));
        drop((b, c, d, e));
    }

    #[tokio::test(start_paused = true)]
    async fn lowering_the_limit_can_still_free_a_lane_for_a_waiting_file() {
        let pool = Pool::new(reqwest::Client::new(), 0, 3);
        let origin = site();
        let mut first = Turn::new(&pool);
        let a = first.try_enter(&origin).unwrap();
        let b = first.try_enter(&origin).unwrap();
        let c = first.try_enter(&origin).unwrap();
        pool.set_connections(2);
        let mut later = Turn::new(&pool);
        assert!(later.try_enter(&origin).is_none());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(a.should_share(&pool, Instant::now()));
        drop(a);
        assert!(later.try_enter(&origin).is_none());
        assert!(b.should_share(&pool, Instant::now()));
        drop(b);
        assert!(later.try_enter(&origin).is_some());
        assert!(!c.should_share(&pool, Instant::now()));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_next_in_line_wakes_its_successor() {
        let pool = Pool::new(reqwest::Client::new(), 0, 1);
        let origin = site();
        let holder = Turn::new(&pool).try_enter(&origin).unwrap();
        let mut cancelled = Turn::new(&pool);
        let mut next = Turn::new(&pool);
        assert!(cancelled.try_enter(&origin).is_none());
        assert!(next.try_enter(&origin).is_none());
        drop(holder);
        assert!(!next.has_spare(&origin));
        assert!(next.try_enter(&origin).is_none());
        drop(cancelled);
        timeout(Duration::from_secs(1), next.wait()).await.unwrap();
        let permit = next.try_enter(&origin).unwrap();
        assert!(!next.has_spare(&origin));
        drop(permit);
        assert!(next.has_spare(&origin));
        assert!(pool.budget.sites.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_probe_can_claim_its_share_before_the_first_file_takes_every_lane() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let origin = site();
        let mut delayed = Turn::new(&pool);
        delayed.starting(origin.clone());
        let mut quick = Turn::new(&pool);
        let a = quick.try_enter(&origin).unwrap();
        let b = timeout(Duration::from_millis(100), quick.enter(&origin))
            .await
            .unwrap();
        assert!(quick.try_enter(&origin).is_none());
        tokio::time::advance(Duration::from_millis(500)).await;
        assert!(quick.try_enter(&origin).is_none());
        let c = delayed.try_enter(&origin).unwrap();
        let d = delayed.try_enter(&origin).unwrap();
        assert!(quick.try_enter(&origin).is_none());
        drop((c, d, delayed));
        let e = quick.try_enter(&origin).unwrap();
        let f = quick.try_enter(&origin).unwrap();
        drop((a, b, e, f, quick));
        assert!(pool.budget.sites.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn pending_launches_share_the_budget_with_every_active_file() {
        let origin = site();
        for (limit, files, late) in [(8, 3, 1), (8, 4, 2), (8, 5, 1), (8, 8, 3), (16, 6, 1)] {
            let pool = Pool::new(reqwest::Client::new(), 0, limit);
            let mut turns: Vec<_> = (0..files).map(|_| Turn::new(&pool)).collect();
            for turn in &mut turns {
                turn.starting(origin.clone());
            }
            let mut slots = Vec::new();
            // Give the early files another chance between *each* request
            // of a later file, even when all completions are still held.
            for ready in [files - late, files] {
                for _ in 0..8 {
                    for turn in &mut turns[..ready] {
                        if let Some(slot) = turn.try_enter(&origin) {
                            slots.push(slot);
                        }
                    }
                    tokio::time::advance(Duration::from_millis(30)).await;
                }
                if ready < files {
                    assert!(slots.len() <= limit - late * (limit / files));
                }
            }
            assert_eq!(slots.len(), limit);
            let sites = pool.budget.sites.lock().unwrap();
            for turn in &turns {
                let count = sites[&origin].count(&turn.file);
                assert!(
                    (limit / files..=limit.div_ceil(files)).contains(&count),
                    "{count} of {limit} slots for {files} files with {late} late"
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_launch_cannot_extend_the_reservation_on_each_retry() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let origin = site();
        let mut delayed = Turn::new(&pool);
        delayed.starting(origin.clone());
        let mut quick = Turn::new(&pool);
        let start = Instant::now();
        let a = quick.enter(&origin).await;
        let b = quick.enter(&origin).await;
        for _ in 0..4 {
            tokio::time::advance(Duration::from_millis(200)).await;
            assert!(quick.try_enter(&origin).is_none());
        }
        let c = timeout(Duration::from_millis(200), quick.enter(&origin))
            .await
            .unwrap();
        let d = quick.try_enter(&origin).unwrap();
        assert!(start.elapsed() >= Duration::from_secs(1));
        drop((a, b, c, d, quick, delayed));
        assert!(pool.budget.sites.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_probe_never_holds_the_remaining_capacity() {
        let pool = Pool::new(reqwest::Client::new(), 0, 2);
        let origin = site();
        let mut delayed = Turn::new(&pool);
        delayed.starting(origin.clone());
        let mut quick = Turn::new(&pool);
        let first = quick.try_enter(&origin).unwrap();
        assert!(quick.try_enter(&origin).is_none());
        let second = timeout(Duration::from_millis(100), quick.enter(&origin))
            .await
            .unwrap();
        assert!(delayed.try_enter(&origin).is_none());
        drop(first);
        assert!(quick.try_enter(&origin).is_none());
        let late = delayed.try_enter(&origin).unwrap();
        drop((late, second, quick));
        assert!(pool.budget.sites.lock().unwrap().is_empty());
    }

    #[test]
    fn choosing_a_mirror_releases_the_place_in_other_origin_queues() {
        let pool = Pool::new(reqwest::Client::new(), 0, 1);
        let origin = site();
        let mirror = url::Url::parse("https://example.test:444/")
            .unwrap()
            .origin();
        let primary = Turn::new(&pool).try_enter(&origin).unwrap();
        let mut turn = Turn::new(&pool);
        assert!(turn.try_enter(&origin).is_none());
        let other = turn.try_enter(&mirror).unwrap();
        drop(primary);
        let acquired = Turn::new(&pool).try_enter(&origin).unwrap();
        drop((other, acquired));
        assert!(pool.budget.sites.lock().unwrap().is_empty());
    }
}
