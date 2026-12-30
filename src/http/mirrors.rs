//! Admit alternate copies before committing a single byte from them. ETags
//! are scoped to origins. Size and several samples guard against mixing up
//! releases. A publisher-supplied SHA-256 verifies the entire assembled file.
mod discovery;
use super::budget::{Permit, Turn};
use super::{
    Arc, Block, Duration, IF_RANGE, Instant, Pool, RANGE, Result, SegmentSession, ensure, probe,
};
use futures_util::{StreamExt, stream};
use std::cmp::Reverse;

pub(super) struct Source {
    pub client: reqwest::Client,
    pub url: String,
    pub tag: String,
    origin: url::Origin,
}

impl Source {
    fn primary(session: &SegmentSession<'_>, pool: &Pool) -> Self {
        Self {
            client: pool.client.clone(),
            url: session.meta.final_url.clone(),
            tag: session.tag.into(),
            origin: session.origin.clone(),
        }
    }
}

pub(super) struct Sources {
    // Stable indices keep late results from a retired mirror from ever
    // crediting a different one. At most 16 lanes exist across all sources.
    items: Vec<Option<Mirror>>,
    preferred: Option<usize>,
    pub automatic_pending: bool,
    limited: bool,
    turn: usize,
}

impl Sources {
    fn new(primary: Source, automatic_pending: bool, limited: bool) -> Self {
        Self {
            items: vec![Some(Mirror::new(primary))],
            preferred: None,
            automatic_pending,
            limited,
            turn: 0,
        }
    }

    fn eligible(session: &SegmentSession<'_>, lanes: usize, remaining: usize) -> bool {
        !session.job.primary_only && remaining >= 2 && lanes >= 2 && session.total >= 1024 * 1024
    }

    fn automatic(session: &SegmentSession<'_>, lanes: usize, remaining: usize) -> bool {
        session.job.mirrors.is_empty()
            && Self::eligible(session, lanes, remaining)
            && discovery::available(session)
    }

    pub async fn discover(session: &SegmentSession<'_>, lanes: usize, remaining: usize) -> Self {
        let mut result = Self::new(
            Source::primary(session, session.pool),
            Self::automatic(session, lanes, remaining),
            session.pool.effective_rate() != 0,
        );
        if session.job.mirrors.is_empty() || !Self::eligible(session, lanes, remaining) {
            return result;
        }
        session
            .live
            .update(|j| j.note = Some("Checking alternate links…".into()));
        let mut verified = Vec::new();
        let check = Self::verify(
            session,
            session.pool,
            &session.job.mirrors,
            lanes,
            &mut verified,
        );
        let _ = tokio::time::timeout(Duration::from_secs(4), check).await;
        result.extend(verified);
        session.live.update(|j| j.note = None);
        result
    }

    /// Polled alongside the primary transfers. The timeout covers finding
    /// candidates and validating them. No worker outlives the download.
    pub async fn discover_automatic(session: &SegmentSession<'_>, lanes: usize) -> Vec<Source> {
        let mut verified = Vec::new();
        let check = async {
            let Some(client) = crate::client::direct_client() else {
                return;
            };
            // Share the very same rate limits and per-origin budget, but
            // keep discovery, sampling and every alternate range on the
            // approved hosts by disallowing redirects.
            let pool = Pool {
                client: client.clone(),
                ..session.pool.clone()
            };
            let checks = (lanes / 2).clamp(1, 2);
            let urls = discovery::candidates(session, checks).await;
            if !urls.is_empty() {
                Self::verify(session, &pool, &urls, checks, &mut verified).await;
            }
        };
        // The primary is already writing data. Allow for TLS and several
        // round trips to distant mirrors, without delaying a finished file.
        let _ = tokio::time::timeout(Duration::from_secs(7), check).await;
        verified
    }

    async fn verify(
        session: &SegmentSession<'_>,
        pool: &Pool,
        urls: &[String],
        lanes: usize,
        verified: &mut Vec<Source>,
    ) {
        let total = session.total;
        let primary = Source::primary(session, pool);
        let Ok(reference) = primary.samples(pool, total).await else {
            return;
        };
        let check_one = |url: &String| {
            let url = url.clone();
            let reference = &reference;
            async move {
                let meta = {
                    let origin = reqwest::Url::parse(&url).ok()?.origin();
                    let mut turn = Turn::new(pool);
                    let _slot = turn.enter(&origin).await;
                    probe::probe(&pool.client, &url).await.ok()?
                };
                let tag = meta.validator?;
                if !meta.ranges
                    || meta.total != Some(total)
                    || meta.final_url == session.meta.final_url
                    || (session.meta.final_url.starts_with("https:")
                        && !meta.final_url.starts_with("https:"))
                    || (session.job.expected.is_none()
                        && (!tag.starts_with('"') || tag != session.tag))
                {
                    return None;
                }
                let source = Source {
                    client: pool.client.clone(),
                    origin: reqwest::Url::parse(&meta.final_url).ok()?.origin(),
                    url: meta.final_url,
                    tag,
                };
                (source.samples(pool, total).await.ok()? == *reference).then_some(source)
            }
        };
        let mut checks = stream::iter(urls.iter().map(check_one)).buffer_unordered(lanes);
        while let Some(candidate) = checks.next().await {
            if let Some(source) = candidate
                && !verified.iter().any(|other| other.url == source.url)
            {
                verified.push(source);
            }
        }
    }

    pub fn extend(&mut self, alternates: Vec<Source>) {
        self.automatic_pending = false;
        self.items
            .extend(alternates.into_iter().map(|s| Some(Mirror::new(s))));
        if self.items.len() == 1
            && let Some(primary) = &mut self.items[0]
        {
            // The single-source fast path won't consult these counters again.
            primary.active.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.items.iter().flatten().count()
    }

    /// Retired mirrors still contributed to earlier throughput samples.
    /// Only an unassisted primary can teach us this origin's useful limits.
    pub fn unassisted(&self) -> bool {
        self.items.len() == 1 && !self.automatic_pending
    }

    /// Prefer the highest useful rate per additional lane, but never wait
    /// for one site when another can start. Admission is always through the
    /// shared origin budget, including two URLs on the same server.
    pub fn admit<'a>(
        &mut self,
        turn: &mut Turn<'a>,
        block: &Arc<Block>,
    ) -> Option<(usize, Arc<Source>, Permit<'a>)> {
        self.admit_at(turn, block, Instant::now())
    }

    fn admit_at<'a>(
        &mut self,
        turn: &mut Turn<'a>,
        block: &Arc<Block>,
        now: Instant,
    ) -> Option<(usize, Arc<Source>, Permit<'a>)> {
        // The common direct download has no mirror bookkeeping.
        if self.items.len() == 1 && !self.automatic_pending {
            let source = &self.items[0].as_ref()?.source;
            return Some((0, source.clone(), turn.try_enter(&source.origin)?));
        }
        let mut choices = Vec::with_capacity(self.items.len());
        let mut total = 0.;
        let mut measured = 0;
        for (index, entry) in self.items.iter_mut().enumerate() {
            if let Some(mirror) = entry {
                let (avoid, rate) = mirror.measure(now, self.limited);
                if let Some(value) = rate {
                    total += value;
                    measured += 1;
                }
                choices.push((index, mirror, avoid, rate));
            }
        }
        // A new mirror is initially neutral on both slow and fast networks.
        // With no measurements, only the lane counts and turn order matter.
        let baseline = if measured > 0 {
            total / measured as f64
        } else {
            1024.
        };
        choices.sort_unstable_by_key(|(index, mirror, avoid, rate)| {
            // Give new sources a chance. Occasionally retry an idle one so
            // a transient slowdown does not sideline it forever.
            let trial = mirror.selected == 0
                || (mirror.active.is_empty() && self.turn - mirror.selected >= 24);
            let reuse = if rate.is_some() && self.preferred == Some(*index) {
                1.1
            } else {
                1.0
            };
            let score = rate.unwrap_or(baseline) * reuse / (mirror.active.len() + 1) as f64;
            (
                *avoid,
                !trial,
                Reverse(score as u64),
                mirror.selected,
                *index,
            )
        });
        for (index, mirror, _, _) in choices {
            if let Some(slot) = turn.try_enter(&mirror.source.origin) {
                self.preferred = None;
                self.turn += 1;
                mirror.selected = self.turn;
                mirror.active.push(Flight::new(block, now, self.limited));
                return Some((index, mirror.source.clone(), slot));
            }
        }
        None
    }

    pub fn finish(&mut self, block: &Arc<Block>, success: bool, unlimited: bool) {
        self.finish_at(block, success, unlimited, Instant::now());
    }

    fn finish_at(&mut self, block: &Arc<Block>, success: bool, unlimited: bool, now: Instant) {
        if self.items.len() == 1 && !self.automatic_pending {
            return;
        }
        if !self.limited && !unlimited {
            for lane in self.items.iter_mut().flatten().flat_map(|m| &mut m.active) {
                lane.limited = true;
            }
        }
        self.limited = !unlimited;
        for mirror in self.items.iter_mut().flatten() {
            if let Some(pos) = mirror
                .active
                .iter()
                .position(|f| Arc::ptr_eq(&f.block, block))
            {
                let mut flight = mirror.active.swap_remove(pos);
                if !unlimited || flight.limited {
                    return;
                }
                let (stalled, rate) = flight.observe(now);
                if success {
                    if let Some(rate) = rate {
                        mirror.rate =
                            Some(mirror.rate.map_or(rate, |old| 0.65 * old + 0.35 * rate));
                    }
                    mirror.cooldown = None;
                } else if stalled {
                    // A helper may have stopped a stalled range. A shared
                    // connection with recent progress incurs no penalty.
                    mirror.cooldown = Some(now + Duration::from_secs(10));
                }
                return;
            }
        }
    }

    pub fn has_spare(&self, turn: &Turn<'_>) -> bool {
        self.items
            .iter()
            .flatten()
            .any(|s| turn.has_spare(&s.source.origin))
    }

    /// Only a verified copy on another origin may race the final bytes.
    /// Do not disturb mirror scoring or wait behind normal traffic.
    pub fn race<'a>(
        &self,
        turn: &mut Turn<'a>,
        active: usize,
    ) -> Option<(Arc<Source>, Permit<'a>)> {
        let origin = &self.items.get(active)?.as_ref()?.source.origin;
        let now = Instant::now();
        let mirror = self
            .items
            .iter()
            .flatten()
            .filter(|m| {
                m.source.origin != *origin
                    && turn.has_spare(&m.source.origin)
                    && m.cooldown.is_none_or(|until| until <= now)
            })
            .max_by_key(|m| m.rate.unwrap_or_default() as u64)?;
        Some((
            mirror.source.clone(),
            turn.try_enter(&mirror.source.origin)?,
        ))
    }

    pub fn prefer(&mut self, index: usize) {
        if self.items.len() > 1 {
            self.preferred = Some(index);
        }
    }

    pub fn retire(&mut self, index: usize) -> bool {
        if self.items[index].is_some() && self.len() <= 1 {
            return false;
        }
        self.items[index] = None;
        true
    }
}

// One reading per admitted range. Reading the existing committed-byte
// counters on scheduling decisions avoids timers or locks on the write path.
struct Flight {
    block: Arc<Block>,
    started: Instant,
    initial: u64,
    last_progress: Instant,
    observed: u64,
    limited: bool,
}

impl Flight {
    fn new(block: &Arc<Block>, now: Instant, limited: bool) -> Self {
        let initial = block.done();
        Self {
            block: block.clone(),
            started: now,
            last_progress: now,
            initial,
            observed: initial,
            limited,
        }
    }

    fn observe(&mut self, now: Instant) -> (bool, Option<f64>) {
        let done = self.block.done();
        if done != self.observed {
            self.observed = done;
            self.last_progress = now;
        }
        let bytes = done.saturating_sub(self.initial);
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64();
        let stalled =
            now.saturating_duration_since(self.last_progress) >= Duration::from_millis(2500);
        // Tiny resumed tails and helper fragments are noisy speed samples.
        let rate = (bytes >= 128 * 1024).then(|| bytes as f64 / elapsed.max(0.01));
        (stalled, rate)
    }
}

struct Mirror {
    source: Arc<Source>,
    active: Vec<Flight>,
    rate: Option<f64>,
    cooldown: Option<Instant>,
    selected: usize,
}

impl Mirror {
    fn new(source: Source) -> Self {
        Self {
            source: Arc::new(source),
            active: Vec::new(),
            rate: None,
            cooldown: None,
            selected: 0,
        }
    }

    fn measure(&mut self, now: Instant, limited: bool) -> (bool, Option<f64>) {
        if limited {
            return (false, None);
        }
        let mut stalled = 0;
        let mut rates = 0.;
        let mut samples = 0;
        for flight in &mut self.active {
            if !flight.limited {
                let (idle, rate) = flight.observe(now);
                if idle {
                    stalled += 1;
                } else if let Some(rate) = rate {
                    samples += 1;
                    rates += rate;
                }
            }
        }
        let avoid = (stalled != 0 && stalled == self.active.len())
            || self.cooldown.is_some_and(|until| until > now);
        let rate = if samples > 0 {
            let live = rates / samples as f64;
            Some(self.rate.map_or(live, |old| 0.4 * old + 0.6 * live))
        } else {
            self.rate
        };
        (avoid, rate)
    }
}

impl Source {
    async fn samples(&self, pool: &Pool, total: u64) -> Result<Vec<u8>> {
        const WINDOW: u64 = 4096;
        let mut sample = Vec::with_capacity(3 * WINDOW as usize);
        let mut turn = Turn::new(pool);
        for start in [0, (total - WINDOW) / 2, total - WINDOW] {
            let _slot = turn.enter(&self.origin).await;
            let end = start + WINDOW - 1;
            let mut resp = self
                .client
                .get(&self.url)
                .header(RANGE, format!("bytes={start}-{end}"))
                .header(IF_RANGE, &self.tag)
                .send()
                .await
                .map_err(reqwest::Error::without_url)?;
            probe::check_range(&resp, start, end, total, Some(&self.tag))?;
            ensure!(
                resp.url().as_str() == self.url,
                "Mirror changed during validation"
            );
            let expected = sample.len() + WINDOW as usize;
            while let Some(chunk) = resp.chunk().await.map_err(reqwest::Error::without_url)? {
                ensure!(
                    chunk.len() <= expected - sample.len(),
                    "Oversized mirror sample"
                );
                pool.acquire(chunk.len()).await;
                sample.extend_from_slice(&chunk);
            }
            ensure!(sample.len() == expected, "Incomplete mirror sample");
        }
        Ok(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ranges::Span;
    use std::sync::atomic::Ordering::Relaxed;

    const M: u64 = 1024 * 1024;
    const PRIMARY: &str = "https://primary.test/file";
    const COPY: &str = "https://alternate.test/file";

    fn source(pool: &Pool, url: &str) -> Source {
        Source {
            client: pool.client.clone(),
            url: url.to_owned(),
            tag: "\"version\"".to_owned(),
            origin: reqwest::Url::parse(url).unwrap().origin(),
        }
    }

    fn setup(pool: &Pool) -> Sources {
        let mut sources = Sources::new(source(pool, PRIMARY), false, false);
        sources.extend(vec![source(pool, COPY)]);
        sources
    }

    fn range(saved: u64) -> Arc<Block> {
        Block::new(
            0,
            Span {
                start: 0,
                end: 8 * M - 1,
            },
            saved,
        )
    }

    #[test]
    fn ranks_in_flight_rates_without_counting_the_old_checkpoint() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let now = Instant::now();
        let a = range(6 * M);
        let b = range(0);
        let (first, _, _slot_a) = sources.admit_at(&mut turn, &a, now).unwrap();
        let (second, _, _slot_b) = sources.admit_at(&mut turn, &b, now).unwrap();
        assert_eq!((first, second), (0, 1));
        a.written.fetch_add(M / 4, Relaxed);
        b.written.fetch_add(4 * M, Relaxed);
        sources.prefer(0);
        let at = now + Duration::from_secs(2);
        assert_eq!(sources.admit_at(&mut turn, &range(0), at).unwrap().0, 1);
    }

    #[test]
    fn a_short_quiet_spell_does_not_overload_the_unmeasured_site() {
        for bytes in [M / 4, 6 * M] {
            let pool = Pool::new(reqwest::Client::new(), 0, 4);
            let mut sources = setup(&pool);
            let mut turn = Turn::new(&pool);
            let now = Instant::now();
            let a = range(0);
            let (_, _, _slot_a) = sources.admit_at(&mut turn, &a, now).unwrap();
            let (_, _, _slot_b) = sources.admit_at(&mut turn, &range(0), now).unwrap();
            a.written.store(bytes, Relaxed);
            let later = now + Duration::from_secs(2);
            let (third, _, _slot_c) = sources.admit_at(&mut turn, &range(0), later).unwrap();
            let (fourth, _, _slot_d) = sources.admit_at(&mut turn, &range(0), later).unwrap();
            assert_eq!((third, fourth), (0, 1));
        }
    }

    #[test]
    fn an_alias_does_not_bypass_a_site_limit_or_leave_its_place_in_line() {
        let pool = Pool::new(reqwest::Client::new(), 0, 1);
        let mut sources = Sources::new(source(&pool, PRIMARY), false, false);
        sources.extend(vec![
            source(&pool, "https://primary.test/alias"),
            source(&pool, COPY),
        ]);
        let mut turn = Turn::new(&pool);
        let mut other_file = Turn::new(&pool);
        let (first, primary, slot_a) = sources.admit(&mut turn, &range(0)).unwrap();
        let (next, _, _slot_b) = sources.admit(&mut turn, &range(0)).unwrap();
        assert_eq!((first, next), (0, 2));
        drop(slot_a);
        assert!(other_file.try_enter(&primary.origin).is_some());
    }

    #[test]
    fn stale_lanes_yield_new_work_and_recover_on_progress() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let now = Instant::now();
        let a = range(0);
        let b = range(0);
        let (_i, _, _slot_a) = sources.admit_at(&mut turn, &a, now).unwrap();
        let (_j, _, _slot_b) = sources.admit_at(&mut turn, &b, now).unwrap();
        let later = now + Duration::from_secs(4);
        b.written.store(M / 4, Relaxed);
        let (chosen, _, _slot_c) = sources.admit_at(&mut turn, &range(0), later).unwrap();
        assert_eq!(chosen, 1);
        a.written.store(5 * M, Relaxed);
        let after = later + Duration::from_secs(1);
        assert_eq!(sources.admit_at(&mut turn, &range(0), after).unwrap().0, 0);
    }

    #[test]
    fn a_cooled_mirror_is_still_available_when_the_better_site_is_full() {
        let pool = Pool::new(reqwest::Client::new(), 0, 1);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let now = Instant::now();
        let a = range(0);
        let b = range(0);
        let (_, _, slot_a) = sources.admit_at(&mut turn, &a, now).unwrap();
        let (_, _, _slot_b) = sources.admit_at(&mut turn, &b, now).unwrap();
        let later = now + Duration::from_secs(4);
        b.written.store(M, Relaxed);
        assert!(sources.admit_at(&mut turn, &range(0), later).is_none());
        drop(slot_a);
        sources.finish_at(&a, false, true, later);
        assert!(sources.items[0].as_ref().unwrap().cooldown.is_some());
        assert_eq!(sources.admit_at(&mut turn, &a, later).unwrap().0, 0);
    }

    #[test]
    fn automatic_mirrors_get_a_trial_after_the_primary_started() {
        let pool = Pool::new(reqwest::Client::new(), 0, 3);
        let mut sources = Sources::new(source(&pool, PRIMARY), true, false);
        let mut turn = Turn::new(&pool);
        let block = range(0);
        let (first, _, _slot) = sources.admit(&mut turn, &block).unwrap();
        assert_eq!(first, 0);
        block.written.store(5 * M, Relaxed);
        sources.extend(vec![source(&pool, COPY)]);
        sources.prefer(0);
        assert_eq!(sources.admit(&mut turn, &range(0)).unwrap().0, 1);
        sources.finish(&block, true, true);
        assert!(sources.items[0].as_ref().unwrap().rate.is_some());
    }

    #[test]
    fn no_match_releases_the_provisional_bookkeeping_and_keeps_the_primary() {
        let pool = Pool::new(reqwest::Client::new(), 0, 3);
        let mut sources = Sources::new(source(&pool, PRIMARY), true, false);
        let mut turn = Turn::new(&pool);
        let a = range(0);
        let (_, _, _slot_a) = sources.admit(&mut turn, &a).unwrap();
        assert!(!sources.unassisted());
        sources.extend(Vec::new());
        assert!(sources.unassisted());
        assert!(!sources.automatic_pending);
        assert_eq!(Arc::strong_count(&a), 1);
        sources.finish(&a, true, true);
        let (next, source, _) = sources.admit(&mut turn, &range(0)).unwrap();
        assert_eq!((next, source.url.as_str()), (0, PRIMARY));
        assert!(!sources.retire(0));
    }

    #[test]
    fn a_late_result_cannot_revive_a_retired_source_or_remove_the_last_one() {
        let pool = Pool::new(reqwest::Client::new(), 0, 2);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let a = range(0);
        let (_, _, _slot) = sources.admit(&mut turn, &a).unwrap();
        assert!(sources.retire(0));
        assert!(sources.retire(0));
        a.written.store(8 * M, Relaxed);
        sources.finish(&a, true, true);
        sources.prefer(0);
        assert!(!sources.retire(1));
        let (index, src, _) = sources.admit(&mut turn, &range(0)).unwrap();
        assert_eq!(index, 1);
        assert_eq!(src.url, COPY);
        assert_eq!(sources.len(), 1);
        assert!(!sources.unassisted());
    }

    #[test]
    fn a_slow_mirror_gets_another_chance_without_dominating_assignments() {
        let pool = Pool::new(reqwest::Client::new(), 0, 2);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let mut time = Instant::now();
        let mut visits = [0; 2];
        for _ in 0..32 {
            let block = range(0);
            let (index, _, _slot) = sources.admit_at(&mut turn, &block, time).unwrap();
            visits[index] += 1;
            time += Duration::from_secs(if index == 0 { 8 } else { 1 });
            block.written.store(8 * M, Relaxed);
            sources.finish_at(&block, true, true, time);
            sources.prefer(index);
        }
        assert_eq!(visits, [2, 30]);
    }

    #[test]
    fn a_user_limit_and_partial_transfers_do_not_train_the_rate() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let mut now = Instant::now();
        for (saved, success, unlimited) in
            [(0, true, false), (0, false, true), (8 * M - 64, true, true)]
        {
            let block = range(saved);
            let (_, _, _slot) = sources.admit_at(&mut turn, &block, now).unwrap();
            now += Duration::from_secs(1);
            block.written.store(8 * M, Relaxed);
            sources.finish_at(&block, success, unlimited, now);
        }
        assert!(
            sources
                .items
                .iter()
                .flatten()
                .all(|entry| entry.rate.is_none())
        );
    }

    #[test]
    fn changing_a_cap_excludes_all_overlapping_ranges_then_resumes_learning() {
        let pool = Pool::new(reqwest::Client::new(), 0, 4);
        let mut sources = setup(&pool);
        let mut turn = Turn::new(&pool);
        let now = Instant::now();
        let a = range(0);
        let b = range(0);
        let (_, _, _slot_a) = sources.admit_at(&mut turn, &a, now).unwrap();
        let (_, _, _slot_b) = sources.admit_at(&mut turn, &b, now).unwrap();
        a.written.store(8 * M, Relaxed);
        b.written.store(8 * M, Relaxed);
        sources.finish_at(&a, true, false, now + Duration::from_secs(3));
        sources.finish_at(&b, true, true, now + Duration::from_secs(5));
        assert!(sources.items.iter().flatten().all(|m| m.rate.is_none()));
        let c = range(0);
        let (index, _, _slot_c) = sources
            .admit_at(&mut turn, &c, now + Duration::from_secs(6))
            .unwrap();
        c.written.store(8 * M, Relaxed);
        sources.finish_at(&c, true, true, now + Duration::from_secs(8));
        assert_eq!(
            sources.items[index].as_ref().unwrap().rate,
            Some((4 * M) as f64)
        );
    }
}
