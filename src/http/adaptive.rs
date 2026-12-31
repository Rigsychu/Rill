//! Tune parallelism using the aggregate written byte count. An idle helper
//! is allowed to take only the unwritten suffix of a slow range.
//! The coordinator and all writes run in the same task, so changing a boundary
//! cannot interleave with a synchronous write and counter update.
use super::{
    Arc, AtomicU64, CancellationToken, Duration, Instant, Relaxed, Span, acceleration::Metrics,
};
use crate::speed::Speed;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

pub(super) const MAX_BLOCKS: usize = 2048;
const MIN_TAIL: u64 = 256 * 1024;

/// Take a short baseline at half capacity before trying the full allowance.
/// Measure useful file bytes rather than the sum of noisy per-lane speeds.
/// The scheduler changes admissions only, never interrupts an active request.
pub(super) struct Tuner {
    pub lanes: usize,
    ceiling: usize,
    start: Option<(Instant, u64)>,
    phase: Phase,
    pub trial_result: Option<[(usize, u64); 2]>,
    compare_down: bool,
}

#[derive(Clone, Copy)]
enum Phase {
    Baseline,
    Trial {
        previous: usize,
        rate: f64,
        short_requests: usize,
    },
    Stable {
        rate: f64,
        slow: bool,
        windows: u8,
    },
}

impl Tuner {
    pub fn new(ceiling: usize, pending: usize) -> Option<Self> {
        // Short transfers need their full allowance immediately. There must
        // be enough work for several complete batches of range requests.
        (ceiling >= 4 && pending >= 4 * ceiling).then_some(Self {
            lanes: ceiling.div_ceil(2),
            ceiling,
            start: None,
            phase: Phase::Baseline,
            trial_result: None,
            compare_down: false,
        })
    }

    pub fn seed(&mut self, count: usize) {
        self.lanes = count.clamp(2, self.ceiling);
        self.compare_down = self.lanes == self.ceiling;
    }

    /// A short file can be nearly finished before the first two-second
    /// tick. When a completed range shows that even half capacity would
    /// finish inside one comparison window, release the remaining slots.
    /// Leave very fast transfers alone: opening more connections may take
    /// as long as the remaining download.
    /// Starting a fresh baseline avoids teaching the cache from a burst.
    pub fn short_transfer(&mut self, now: Instant, done: u64, total: u64) -> bool {
        let Some((start, before)) = self.start else {
            return false;
        };
        let seconds = now.saturating_duration_since(start).as_secs_f64();
        let bytes = done.saturating_sub(before);
        if !matches!(self.phase, Phase::Baseline)
            || self.lanes >= self.ceiling
            || !(0.1..2.).contains(&seconds)
            || bytes < self.lanes as u64 * 1024 * 1024
            || (total.saturating_sub(done) as f64) * seconds < bytes as f64
            || total.saturating_sub(done) as f64 * seconds > bytes as f64 * 12.
        {
            return false;
        }
        self.lanes = self.ceiling;
        self.start = None;
        true
    }

    /// On long segments the additional lanes could take minutes to drain
    /// after a failed trial. Give these requests about six seconds' worth of
    /// real work at the previous rate. Their suffixes remain resumable.
    pub fn request_size(&mut self, active: usize) -> Option<u64> {
        match &mut self.phase {
            Phase::Trial {
                previous,
                rate,
                short_requests,
            } if active >= *previous && *short_requests > 0 => {
                *short_requests -= 1;
                Some(((*rate * 6. / *previous as f64) as u64).max(2 * MIN_TAIL))
            }
            _ => None,
        }
    }

    pub fn observe(&mut self, now: Instant, done: u64, active: usize, comparable: bool) {
        // Let the shared site budget and rate limiters control admission
        // during contention or speed caps. When another file leaves, its
        // slots are available immediately, even if no new bytes arrived.
        if !comparable {
            self.start = None;
            self.phase = Phase::Baseline;
            self.lanes = self.ceiling;
            self.compare_down = false;
            return;
        }
        if active != self.lanes {
            self.start = None;
            return;
        }
        let (start, before) = *self.start.get_or_insert((now, done));
        let elapsed = now.saturating_duration_since(start);
        let bytes = done.saturating_sub(before);
        let window = match self.phase {
            Phase::Baseline if bytes >= self.lanes as u64 * 4 * 1024 * 1024 => 2,
            Phase::Baseline => 4,
            _ => 12,
        };
        // Tokio may deliver the periodic tick a few milliseconds earlier
        // than the previous tick. Don't add a whole period for that jitter.
        if elapsed + Duration::from_millis(100) < Duration::from_secs(window) {
            return;
        }
        self.start = Some((now, done));
        // A sleeping PC or a full outage isn't a useful throughput reading.
        if elapsed > Duration::from_secs(30) || bytes == 0 {
            self.phase = Phase::Baseline;
            return;
        }
        let rate = bytes as f64 / elapsed.as_secs_f64();
        match self.phase {
            Phase::Baseline if self.lanes < self.ceiling => self.trial(self.ceiling, rate),
            Phase::Baseline if self.compare_down => {
                self.compare_down = false;
                self.trial(self.ceiling.div_ceil(2), rate);
            }
            Phase::Baseline => self.stable(rate),
            Phase::Trial {
                previous,
                rate: reference,
                ..
            } => {
                self.trial_result = Some([(previous, reference as u64), (self.lanes, rate as u64)]);
                // More requests must give a meaningful gain. Give a smaller
                // count the benefit of the doubt on a near tie.
                let threshold = if self.lanes > previous { 1.08 } else { 0.97 };
                if rate < reference * threshold {
                    self.lanes = previous;
                    self.stable(reference);
                } else {
                    self.stable(rate);
                }
            }
            Phase::Stable {
                rate: reference,
                slow,
                windows,
            } => {
                let dipped = rate < reference * 0.65;
                if dipped && slow && self.lanes > 2 {
                    // Two consecutive poor windows justify trying fewer
                    // requests. Revert if that costs throughput.
                    self.trial(self.lanes.div_ceil(2), rate);
                } else if self.lanes < self.ceiling && windows >= 9 && !dipped {
                    // Revisit earlier decisions after two steady minutes.
                    self.trial(self.ceiling, rate);
                } else {
                    self.phase = Phase::Stable {
                        rate: if dipped && !slow {
                            reference
                        } else {
                            0.75 * reference + 0.25 * rate
                        },
                        slow: dipped,
                        windows: windows.saturating_add(1),
                    };
                }
            }
        }
    }

    fn trial(&mut self, lanes: usize, rate: f64) {
        self.phase = Phase::Trial {
            previous: self.lanes,
            rate,
            // A sudden speedup after a slow baseline must not create an
            // unbounded series of small requests. Allow just two batches.
            short_requests: 2 * lanes.saturating_sub(self.lanes),
        };
        self.lanes = lanes;
    }

    fn stable(&mut self, rate: f64) {
        self.phase = Phase::Stable {
            rate,
            slow: false,
            windows: 0,
        };
    }
}

/// One entry per outstanding HTTP range, including a helper that has taken
/// the unwritten tail of a larger range. Sampling reads the existing atomic
/// counters. No extra synchronization is needed on the write path.
#[derive(Clone, Default)]
pub(crate) struct Connections(Arc<Mutex<BTreeMap<usize, Reading>>>, pub(super) Metrics);

struct Reading {
    block: Arc<Block>,
    meter: Speed,
}

#[derive(serde::Serialize)]
pub(crate) struct Channel {
    done: u64,
    total: u64,
    speed: u64,
}

/// Scoping the registration to the fetch future also handles cancellation,
/// sharing a slot with another job and falling back to a single stream.
pub(super) struct Observed<'a> {
    owner: &'a Connections,
    index: usize,
}

impl Drop for Observed<'_> {
    fn drop(&mut self) {
        self.owner
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.index);
    }
}

impl Connections {
    pub(crate) fn diagnostics(&self) -> Option<impl serde::Serialize> {
        self.1.snapshot()
    }
    pub(super) fn track(&self, index: usize, block: &Arc<Block>) -> Observed<'_> {
        let mut meter = Speed::default();
        meter.sample(Instant::now(), block.done());
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(
            index,
            Reading {
                block: block.clone(),
                meter,
            },
        );
        Observed { owner: self, index }
    }

    pub(crate) fn snapshot(&self, now: Instant) -> Vec<Channel> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
            .map(|lane| {
                let done = lane.block.done();
                Channel {
                    done,
                    total: lane.block.length.load(Relaxed),
                    speed: lane.meter.sample(now, done),
                }
            })
            .collect()
    }
}

struct Group {
    index: usize,
    length: u64,
    written: AtomicU64,
}

pub(super) struct Block {
    start: u64,
    length: AtomicU64,
    pub written: AtomicU64,
    // Header wait on this request only. An idle helper would pay that
    // cost too, so don't mistake it for a slow response body.
    header_wait_us: AtomicU64,
    // All suffixes still belong to the same cell in the live progress display.
    group: Arc<Group>,
}

impl Block {
    pub fn new(index: usize, span: Span, saved: u64) -> Arc<Self> {
        Arc::new(Self {
            start: span.start,
            length: span.length().into(),
            written: saved.into(),
            header_wait_us: 0.into(),
            group: Arc::new(Group {
                index,
                length: span.length(),
                written: saved.into(),
            }),
        })
    }
    pub fn span(&self) -> Span {
        Span {
            start: self.start,
            end: self.start + self.length.load(Relaxed) - 1,
        }
    }
    pub fn done(&self) -> u64 {
        self.written.load(Relaxed)
    }
    pub fn headers_after(&self, wait: Duration) {
        self.header_wait_us.store(wait.as_micros() as u64, Relaxed);
    }
    pub fn request(&self, size: Option<u64>) -> Option<Span> {
        let mut rest = self.span().remaining(self.done())?;
        if let Some(size) = size {
            rest.end = rest.end.min(rest.start.saturating_add(size - 1));
        }
        Some(rest)
    }
    pub fn remaining(&self) -> u64 {
        self.length.load(Relaxed) - self.done()
    }
    pub fn record(&self, bytes: u64) -> (usize, f32) {
        let count = self.group.written.fetch_add(bytes, Relaxed) + bytes;
        (self.group.index, count as f32 / self.group.length as f32)
    }
    pub(super) fn split(&self, keep: u64) -> Arc<Self> {
        let next = self.done() + keep;
        let old = self.length.swap(next, Relaxed);
        debug_assert!(keep >= MIN_TAIL && old - next >= MIN_TAIL);
        Arc::new(Self {
            start: self.start + next,
            length: (old - next).into(),
            written: 0.into(),
            header_wait_us: 0.into(),
            group: self.group.clone(),
        })
    }
}

struct Flight {
    source: usize,
    start: Instant,
    initial: u64,
    last: Instant,
    observed: u64,
    rate: f64,
    stop: CancellationToken,
}

#[derive(Default)]
pub(super) struct Balancer {
    active: HashMap<usize, Flight>,
    best: f64,
    pub preferred: Option<usize>,
    pub assists: usize,
    stalls: usize,
    rates: HashMap<usize, f64>,
    predictions: usize,
}
impl Balancer {
    pub fn start(&mut self, index: usize, block: &Block, source: usize) -> CancellationToken {
        block.headers_after(Duration::ZERO);
        let stop = CancellationToken::new();
        let now = Instant::now();
        self.active.insert(
            index,
            Flight {
                source,
                start: now,
                initial: block.done(),
                last: now,
                observed: block.done(),
                rate: 0.,
                stop: stop.clone(),
            },
        );
        stop
    }

    pub fn finish(&mut self, index: usize, block: &Block, success: bool, source: usize) {
        let Some(flight) = self.active.remove(&index) else {
            return;
        };
        let bytes = block.done() - flight.initial;
        if success && bytes >= MIN_TAIL {
            let rate = bytes as f64 / flight.start.elapsed().as_secs_f64().max(0.01);
            self.rates
                .entry(source)
                .and_modify(|r| *r = 0.4 * *r + 0.6 * rate)
                .or_insert(rate);
            self.best *= 0.94;
            if rate > self.best {
                self.best = rate;
                self.preferred = Some(source);
            }
        }
    }

    /// Before issuing the final batches of requests, aim for a common
    /// finish time. Give a slower source only what it has demonstrated it
    /// can fetch in one fast lane's time. A split consumes no duplicate data.
    pub fn predict(&mut self, block: &Block, source: usize) -> Option<Arc<Block>> {
        let left = block.remaining();
        if left < 8 * MIN_TAIL
            || self.predictions >= 32
            || block.group.length != block.span().length()
        {
            return None;
        }
        let rate = *self.rates.get(&source)?;
        let fastest = self.rates.values().copied().fold(0., f64::max);
        if rate * 1.25 >= fastest || left as f64 / rate - left as f64 / fastest < 0.35 {
            return None;
        }
        let keep = ((left as f64 / fastest * rate) as u64).clamp(2 * MIN_TAIL, left - 2 * MIN_TAIL);
        self.predictions += 1;
        Some(block.split(keep))
    }

    pub fn preview_size(&self, source: usize) -> u64 {
        let rate = self.rates.get(&source).copied().unwrap_or(MIN_TAIL as f64);
        ((2. * rate) as u64).clamp(2 * MIN_TAIL, 32 * MIN_TAIL)
    }

    /// The only eligible race is a final stalled request. Bound the extra
    /// traffic to 1% of the file and at most 512 KiB, once per transfer.
    pub fn delayed(
        &self,
        blocks: &[Arc<Block>],
        total: u64,
        now: Instant,
    ) -> Option<(usize, usize, Span)> {
        if self.active.len() != 1 || total < 8 * 1024 * 1024 {
            return None;
        }
        let (&index, f) = self.active.iter().next()?;
        let block = &blocks[index];
        if f.stop.is_cancelled()
            || block.done() != f.observed
            || now.saturating_duration_since(f.last) < Duration::from_secs(1)
            || block.remaining() > (total / 100).min(2 * MIN_TAIL)
        {
            return None;
        }
        Some((index, f.source, block.request(None)?))
    }

    // At a wave boundary a fast prefix can hide a recent slowdown. Keep a
    // progress baseline while all lanes are occupied, without starting any
    // requests or changing the stall timer on a lane that hasn't moved.
    pub fn sample_busy(&mut self, blocks: &[Arc<Block>], now: Instant) {
        for (&i, flight) in &mut self.active {
            let done = blocks[i].done();
            if done > flight.observed
                && now.duration_since(flight.last) >= Duration::from_millis(150)
            {
                flight.observed = done;
                flight.last = now;
            }
        }
    }

    // Observe all lanes, but spend a spare connection only when another
    // successful response demonstrated enough headroom to save useful time.
    pub fn assist(
        &mut self,
        blocks: &[Arc<Block>],
        now: Instant,
        predictive: bool,
    ) -> Option<Arc<Block>> {
        if self.best == 0. || self.assists >= 32 || blocks.len() >= MAX_BLOCKS {
            return None;
        }
        let mut candidate = None;
        let mut longest = 0.75;
        for (&i, flight) in &mut self.active {
            if flight.stop.is_cancelled() {
                continue;
            }
            let block = &blocks[i];
            let left = block.remaining();
            if left == 0 {
                continue;
            }
            let elapsed = now.duration_since(flight.last).as_secs_f64();
            let delta = block.done() - flight.observed;
            if delta == 0 {
                if elapsed >= 2.5 && self.stalls < 2 {
                    // Stop the outstanding request before scheduling the same
                    // range again. A stalled connection may still hold a buffer.
                    self.stalls += 1;
                    flight.stop.cancel();
                    return None;
                }
                continue;
            }
            let body_time = now
                .duration_since(flight.start)
                .saturating_sub(Duration::from_micros(block.header_wait_us.load(Relaxed)));
            let elapsed = elapsed.min(body_time.as_secs_f64());
            if elapsed < 0.15 {
                continue;
            }
            let rate = delta as f64 / elapsed;
            flight.rate = if flight.rate == 0. {
                rate
            } else {
                0.3 * flight.rate + 0.7 * rate
            };
            flight.observed = block.done();
            flight.last = now;
            // A large, sustained gap can justify helping on the first
            // observation. Keep the full warmup for closer calls.
            let warmup = if predictive && flight.rate * 4. <= self.best && delta >= MIN_TAIL {
                Duration::from_millis(200)
            } else {
                Duration::from_millis(300)
            };
            if left < 2 * MIN_TAIL || flight.rate * 1.65 > self.best || body_time < warmup {
                continue;
            }
            let seconds = left as f64 / flight.rate;
            if seconds > longest {
                longest = seconds;
                // A quick helper gets more of the tail. Reserve time for its
                // connection setup and leave both writers a meaningful chunk.
                let keep = ((left as f64 / (flight.rate + self.best) + 0.08) * flight.rate) as u64;
                candidate = Some((i, keep.clamp(MIN_TAIL, left / 2)));
            }
        }
        let (index, keep) = candidate?;
        self.assists += 1;
        Some(blocks[index].split(keep))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const M: u64 = 1024 * 1024;

    #[test]
    fn header_latency_does_not_make_a_fast_body_look_stalled() {
        let blocks = [Block::new(
            0,
            Span {
                start: 0,
                end: 16 * M - 1,
            },
            0,
        )];
        let mut b = Balancer {
            best: (40 * M) as f64,
            ..Default::default()
        };
        b.start(0, &blocks[0], 0);
        let start = b.active[&0].start;
        blocks[0].headers_after(Duration::from_millis(180));
        blocks[0].written.store(M, Relaxed);
        assert!(
            b.assist(&blocks, start + Duration::from_millis(205), true)
                .is_none()
        );
        blocks[0].written.store(13 * M, Relaxed);
        assert!(
            b.assist(&blocks, start + Duration::from_millis(420), true)
                .is_none()
        );
        assert_eq!(b.assists, 0);
        // A retry at normal latency must still get help if it really is slow.
        b.start(0, &blocks[0], 0);
        let start = b.active[&0].start;
        blocks[0].written.fetch_add(M / 2, Relaxed);
        assert!(
            b.assist(&blocks, start + Duration::from_millis(400), true)
                .is_some()
        );
    }

    #[test]
    fn quick_finish_uses_only_new_bytes_and_never_learns_a_trial_from_a_burst() {
        let mut t = Tuner::new(8, 64).unwrap();
        let start = Instant::now();
        t.observe(start, 500 * M, 4, true);
        let at = start + Duration::from_millis(500);
        assert!(!t.short_transfer(at, 503 * M, 600 * M));
        assert!(!t.short_transfer(at, 508 * M, 513 * M));
        assert!(!t.short_transfer(at, 508 * M, 900 * M));
        assert!(t.short_transfer(at, 508 * M, 600 * M));
        assert_eq!(t.lanes, 8);
        assert!(!t.short_transfer(at, 516 * M, 600 * M));
        t.observe(at, 516 * M, 8, true);
        t.observe(at + Duration::from_secs(4), 548 * M, 8, true);
        assert!(t.trial_result.is_none());
        assert_eq!(t.lanes, 8);
    }

    #[test]
    fn remembered_ceiling_is_rechecked_and_a_near_tie_keeps_fewer_lanes() {
        let mut t = Tuner::new(8, 1024).unwrap();
        t.seed(8);
        let start = Instant::now();
        assert_eq!(t.lanes, 8);
        t.observe(start, 0, 8, true);
        t.observe(start + Duration::from_secs(4), 40 * M, 8, true);
        assert_eq!(t.lanes, 4);
        t.observe(start + Duration::from_secs(16), 160 * M, 4, true);
        assert_eq!(t.trial_result, Some([(8, 10 * M), (4, 10 * M)]));
        assert_eq!(t.lanes, 4);
    }

    #[test]
    fn equal_time_partition_preserves_the_written_prefix_and_all_coverage() {
        let mut b = Balancer::default();
        b.rates.insert(0, M as f64);
        b.rates.insert(1, 3. * M as f64);
        let block = Block::new(
            0,
            Span {
                start: 0,
                end: 8 * M - 1,
            },
            2 * M,
        );
        assert!(b.predict(&block, 1).is_none());
        let suffix = b.predict(&block, 0).unwrap();
        assert_eq!(block.remaining(), 2 * M);
        assert_eq!(suffix.remaining(), 4 * M);
        assert!(crate::ranges::validate(
            8 * M,
            &[block.span(), suffix.span()]
        ));
        assert_eq!(block.request(None).unwrap().start, 2 * M);
        assert!(b.predict(&suffix, 0).is_none());
    }

    #[test]
    fn a_race_requires_a_stalled_final_lane_and_a_bounded_budget() {
        let blocks = vec![
            Block::new(
                0,
                Span {
                    start: 0,
                    end: 8 * M - 1,
                },
                8 * M - 128 * 1024,
            ),
            Block::new(
                1,
                Span {
                    start: 8 * M,
                    end: 16 * M - 1,
                },
                0,
            ),
        ];
        let mut b = Balancer::default();
        b.start(0, &blocks[0], 3);
        let at = Instant::now() + Duration::from_secs(2);
        assert!(b.delayed(&blocks, 16 * M, Instant::now()).is_none());
        assert!(b.delayed(&blocks, 8 * M, at).is_none());
        let (index, source, span) = b.delayed(&blocks, 16 * M, at).unwrap();
        assert_eq!((index, source, span.length()), (0, 3, 128 * 1024));
        b.start(1, &blocks[1], 0);
        assert!(b.delayed(&blocks, 16 * M, at).is_none());
        b.finish(1, &blocks[1], false, 0);
        blocks[0].written.fetch_add(1, Relaxed);
        assert!(b.delayed(&blocks, 16 * M, at).is_none());
    }

    #[test]
    fn tuning_requires_multiple_full_batches_and_never_exceeds_the_setting() {
        for ceiling in 1..=16 {
            assert!(Tuner::new(ceiling, ceiling * 4 - 1).is_none());
            let Some(mut t) = Tuner::new(ceiling, 1024) else {
                assert!(ceiling < 4);
                continue;
            };
            let start = Instant::now();
            assert_eq!(t.lanes, ceiling.div_ceil(2));
            t.observe(start, 500 * M, t.lanes, true);
            t.observe(start + Duration::from_millis(1998), 540 * M, t.lanes, true);
            assert_eq!(t.lanes, ceiling);
            t.observe(start + Duration::from_secs(14), 900 * M, t.lanes, true);
            assert_eq!(t.lanes, ceiling);
            assert_eq!(t.request_size(ceiling - 1), None);
        }
    }

    #[test]
    fn a_bursty_flat_server_can_use_fewer_lanes_and_recover_later() {
        let mut t = Tuner::new(16, 1024).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        t.observe(at(0), 0, 8, true);
        t.observe(at(4), 4 * M, 8, true);
        assert_eq!(t.lanes, 16);
        assert_eq!(t.request_size(7), None);
        assert_eq!(t.request_size(8), Some(3 * M / 4));
        // All active lanes can appear idle for several seconds. Evaluate
        // the whole trial including the bursts rather than the last tick.
        for (s, mb) in [(6, 4), (8, 10), (10, 10), (12, 11), (14, 11)] {
            t.observe(at(s), mb * M, 16, true);
            assert_eq!(t.lanes, 16);
        }
        t.observe(at(16), 16 * M, 16, true);
        assert_eq!(t.lanes, 8);
        // Waiting for outstanding ranges to finish must not train the next trial.
        t.observe(at(18), 17 * M, 14, true);
        for i in 0..=10 {
            t.observe(at(20 + i * 12), (20 + i * 12) * M, 8, true);
            assert_eq!(t.lanes, if i < 10 { 8 } else { 16 });
        }
        t.observe(at(152), 162 * M, 16, true);
        assert_eq!(t.lanes, 16);
        assert_eq!(t.request_size(15), None);
    }

    #[test]
    fn a_single_dip_is_ignored_and_a_failing_downshift_is_reversed() {
        let mut t = Tuner::new(8, 256).unwrap();
        let start = Instant::now();
        let mut observe = |s, mb| {
            t.observe(start + Duration::from_secs(s), mb * M, t.lanes, true);
            t.lanes
        };
        assert_eq!(observe(0, 0), 4);
        assert_eq!(observe(4, 8), 8);
        assert_eq!(observe(16, 56), 8);
        assert_eq!(observe(28, 68), 8);
        assert_eq!(observe(40, 116), 8);
        assert_eq!(observe(52, 128), 8);
        assert_eq!(observe(64, 140), 4);
        assert_eq!(observe(76, 146), 8);
    }

    #[test]
    fn a_sudden_speedup_cannot_turn_a_trial_into_unbounded_small_requests() {
        let mut t = Tuner::new(16, 1024).unwrap();
        let start = Instant::now();
        t.observe(start, 0, 8, true);
        t.observe(start + Duration::from_secs(4), 128 * 1024, 8, true);
        assert_eq!(t.lanes, 16);
        for _ in 0..16 {
            assert_eq!(t.request_size(15), Some(M / 2));
        }
        assert_eq!(t.request_size(15), None);
    }

    #[test]
    fn pauses_contention_and_rate_caps_invalidate_comparisons() {
        let mut t = Tuner::new(8, 256).unwrap();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        t.observe(at(0), 0, 4, true);
        t.observe(at(4), 0, 4, true);
        t.observe(at(60), 2 * M, 4, true);
        t.observe(at(64), 3 * M, 3, true);
        assert_eq!(t.lanes, 4);
        t.observe(at(68), 4 * M, 4, false);
        assert_eq!(t.lanes, 8);
        t.observe(at(70), 4 * M, 8, true);
        t.observe(at(74), 10 * M, 8, true);
        t.observe(at(80), 11 * M, 8, false);
        assert_eq!(t.request_size(6), None);
        t.observe(at(82), 12 * M, 8, true);
        t.observe(at(94), 13 * M, 8, true);
        assert_eq!(t.lanes, 8);
    }

    #[test]
    fn trial_ranges_continue_exactly_at_the_first_unwritten_byte() {
        let span = Span {
            start: 25 * M,
            end: 50 * M - 1,
        };
        let block = Block::new(0, span, 5 * M);
        let first = block.request(Some(M)).unwrap();
        assert_eq!(
            first,
            Span {
                start: 30 * M,
                end: 31 * M - 1
            }
        );
        block.written.fetch_add(first.length(), Relaxed);
        let rest = block.request(None).unwrap();
        assert_eq!(
            rest,
            Span {
                start: first.end + 1,
                end: span.end
            }
        );
        assert_eq!(block.request(Some(40 * M)), Some(rest));
        block.written.fetch_add(rest.length(), Relaxed);
        assert_eq!(block.request(Some(M)), None);
    }

    #[test]
    fn connection_readings_follow_splits_and_expire_with_the_fetch() {
        let lanes = Connections::default();
        let parent = Block::new(
            0,
            Span {
                start: 0,
                end: 8 * M - 1,
            },
            M,
        );
        let first = lanes.track(0, &parent);
        let at = Instant::now() + Duration::from_secs(1);
        assert_eq!(lanes.snapshot(at)[0].speed, 0);
        let helper = parent.split(2 * M);
        let second = lanes.track(1, &helper);
        parent.written.fetch_add(M, Relaxed);
        let both = lanes.snapshot(at + Duration::from_secs(1));
        assert_eq!(
            (both[0].done, both[0].total, both[0].speed),
            (2 * M, 3 * M, M)
        );
        assert_eq!((both[1].done, both[1].total, both[1].speed), (0, 5 * M, 0));
        drop(first);
        assert_eq!(lanes.snapshot(at + Duration::from_secs(2)).len(), 1);
        drop(second);
        assert!(lanes.snapshot(Instant::now()).is_empty());
    }

    #[test]
    fn predictive_help_requires_a_clear_gap_during_warmup() {
        for (predictive, bytes, help) in [
            (false, M / 2, false),
            (true, M / 2, true),
            (true, MIN_TAIL / 2, false),
            (true, 3 * M, false),
        ] {
            let mut b = Balancer {
                best: 32. * M as f64,
                ..Default::default()
            };
            let blocks = [Block::new(
                0,
                Span {
                    start: 0,
                    end: 8 * M - 1,
                },
                0,
            )];
            b.start(0, &blocks[0], 0);
            let now = b.active[&0].start + Duration::from_millis(250);
            blocks[0].written.store(bytes, Relaxed);
            assert_eq!(b.assist(&blocks, now, predictive).is_some(), help);
        }
    }

    #[test]
    fn a_fast_prefix_does_not_hide_a_slow_last_wave() {
        let mut b = Balancer {
            best: 32. * M as f64,
            ..Default::default()
        };
        let blocks = [Block::new(
            0,
            Span {
                start: 0,
                end: 8 * M - 1,
            },
            0,
        )];
        b.start(0, &blocks[0], 0);
        let start = b.active[&0].start;
        blocks[0].written.store(3 * M, Relaxed);
        b.sample_busy(&blocks, start + Duration::from_millis(250));
        assert_eq!(blocks[0].remaining(), 5 * M);
        blocks[0].written.store(3 * M + M / 2, Relaxed);
        let suffix = b
            .assist(&blocks, start + Duration::from_millis(500), true)
            .unwrap();
        assert!(blocks[0].remaining() < M / 2);
        assert!(crate::ranges::validate(
            8 * M,
            &[blocks[0].span(), suffix.span()]
        ));
        assert_eq!(blocks[0].done(), 3 * M + M / 2);
    }

    #[test]
    fn rebalances_only_slow_ranges_and_preserves_progress() {
        let mut b = Balancer {
            best: 24. * M as f64,
            ..Default::default()
        };
        let slow = Block::new(
            0,
            Span {
                start: 0,
                end: 8 * M - 1,
            },
            M,
        );
        let fast = Block::new(
            1,
            Span {
                start: 8 * M,
                end: 16 * M - 1,
            },
            0,
        );
        let blocks = [slow.clone(), fast.clone()];
        b.start(0, &slow, 0);
        b.start(1, &fast, 0);
        slow.written.store(2 * M, Relaxed);
        assert_eq!(slow.record(M), (0, 0.25));
        fast.written.store(7 * M, Relaxed);
        let suffix = b
            .assist(&blocks, Instant::now() + Duration::from_millis(400), false)
            .unwrap();
        assert!(suffix.start > 2 * M && suffix.start < 5 * M);
        assert!(crate::ranges::validate(
            16 * M,
            &[slow.span(), suffix.span(), fast.span()]
        ));
        assert!(suffix.remaining() >= MIN_TAIL);
        assert_eq!(suffix.done(), 0);
        assert_eq!(slow.record(slow.remaining()).0, 0);
        assert_eq!(suffix.record(suffix.remaining()), (0, 1.));
        assert_eq!(b.assists, 1);
    }

    #[test]
    fn a_spare_slot_alone_does_not_cause_extra_traffic() {
        let mut b = Balancer::default();
        let blocks = [Block::new(
            0,
            Span {
                start: 0,
                end: 8 * M - 1,
            },
            0,
        )];
        let stop = b.start(0, &blocks[0], 0);
        let now = Instant::now();
        assert!(
            b.assist(&blocks, now + Duration::from_secs(5), false)
                .is_none()
        );
        assert!(!stop.is_cancelled());
        b.best = M as f64;
        blocks[0].written.store(M, Relaxed);
        assert!(
            b.assist(&blocks, now + Duration::from_millis(700), false)
                .is_none()
        );
        assert!(!stop.is_cancelled());
        assert!(
            b.assist(&blocks, now + Duration::from_secs(4), false)
                .is_none()
        );
        assert!(stop.is_cancelled());
        assert_eq!(blocks[0].remaining(), 7 * M);
    }
}
