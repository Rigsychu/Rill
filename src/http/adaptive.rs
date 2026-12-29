//! A helper is allowed to take only the unwritten suffix of a slow range.
//! The coordinator and all writes run in the same task, so changing a boundary
//! cannot interleave with a synchronous write and counter update.
use super::{Arc, AtomicU64, CancellationToken, Duration, Instant, Relaxed, Span};
use crate::speed::Speed;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

pub(super) const MAX_BLOCKS: usize = 2048;
const MIN_TAIL: u64 = 256 * 1024;

/// One entry per outstanding HTTP range, including a helper that has taken
/// the unwritten tail of a larger range. Sampling reads the existing atomic
/// counters. No extra synchronization is needed on the write path.
#[derive(Clone, Default)]
pub(crate) struct Connections(Arc<Mutex<BTreeMap<usize, Reading>>>);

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
    // All suffixes still belong to the same cell in the live progress display.
    group: Arc<Group>,
}

impl Block {
    pub fn new(index: usize, span: Span, saved: u64) -> Arc<Self> {
        Arc::new(Self {
            start: span.start,
            length: span.length().into(),
            written: saved.into(),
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
    pub fn remaining(&self) -> u64 {
        self.length.load(Relaxed) - self.done()
    }
    pub fn record(&self, bytes: u64) -> (usize, f32) {
        let count = self.group.written.fetch_add(bytes, Relaxed) + bytes;
        (self.group.index, count as f32 / self.group.length as f32)
    }
    fn split(&self, keep: u64) -> Arc<Self> {
        let next = self.done() + keep;
        let old = self.length.swap(next, Relaxed);
        debug_assert!(keep >= MIN_TAIL && old - next >= MIN_TAIL);
        Arc::new(Self {
            start: self.start + next,
            length: (old - next).into(),
            written: 0.into(),
            group: self.group.clone(),
        })
    }
}

struct Flight {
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
}
impl Balancer {
    pub fn start(&mut self, index: usize, block: &Block) -> CancellationToken {
        let stop = CancellationToken::new();
        let now = Instant::now();
        self.active.insert(
            index,
            Flight {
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
            self.best *= 0.94;
            if rate > self.best {
                self.best = rate;
                self.preferred = Some(source);
            }
        }
    }

    // Observe all lanes, but spend a spare connection only when another
    // successful response demonstrated enough headroom to save useful time.
    pub fn assist(&mut self, blocks: &[Arc<Block>], now: Instant) -> Option<Arc<Block>> {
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
            if left < 2 * MIN_TAIL
                || flight.rate * 1.65 > self.best
                || now.duration_since(flight.start) < Duration::from_millis(300)
            {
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
        b.start(0, &slow);
        b.start(1, &fast);
        slow.written.store(2 * M, Relaxed);
        assert_eq!(slow.record(M), (0, 0.25));
        fast.written.store(7 * M, Relaxed);
        let suffix = b
            .assist(&blocks, Instant::now() + Duration::from_millis(400))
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
        let stop = b.start(0, &blocks[0]);
        let now = Instant::now();
        assert!(b.assist(&blocks, now + Duration::from_secs(5)).is_none());
        assert!(!stop.is_cancelled());
        b.best = M as f64;
        blocks[0].written.store(M, Relaxed);
        assert!(
            b.assist(&blocks, now + Duration::from_millis(700))
                .is_none()
        );
        assert!(!stop.is_cancelled());
        assert!(b.assist(&blocks, now + Duration::from_secs(4)).is_none());
        assert!(stop.is_cancelled());
        assert_eq!(blocks[0].remaining(), 7 * M);
    }
}
