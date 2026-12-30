//! User limits always win. Deadline pacing and latency control are independent
//! so that disabling either never removes a user's temporary or permanent cap.
use crate::limiter::{Limiter, effective};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) fn deadline_rate(
    end: Option<u64>,
    total: Option<u64>,
    done: u64,
    now: u64,
    cap: u64,
) -> u64 {
    let (Some(end), Some(total)) = (end, total) else {
        return cap;
    };
    let left = end.saturating_sub(now);
    if left < 30_000 || done >= total {
        return cap;
    }
    // 15% headroom for speed variation, verification and final file placement.
    let target = (u128::from(total - done) * 1150).div_ceil(u128::from(left));
    effective(cap, target.clamp(32 * 1024, 10_737_418_240) as u64)
}

#[derive(Default)]
struct Observations {
    // Origins exist only in memory for the duration of the active downloads.
    floors: Vec<(url::Origin, u64)>,
    excess: Vec<u64>,
    recent: Option<u64>,
    congestion: u8,
    last: Option<Instant>,
    idle: u8,
}

pub(crate) struct Gaming {
    target: AtomicU32,
    observations: Mutex<Observations>,
    pub limiter: Limiter,
}

impl Default for Gaming {
    fn default() -> Self {
        Self {
            target: AtomicU32::new(0),
            observations: Mutex::default(),
            limiter: Limiter::new(0),
        }
    }
}

impl Gaming {
    pub fn configure(&self, target: u32) {
        if self.target.swap(target, Ordering::Relaxed) != target {
            self.reset();
        }
    }

    pub fn reset(&self) {
        *self.observations.lock().unwrap() = Observations::default();
        self.limiter.set_limit(0);
    }

    // Passive measurement only. Server processing time and handshakes can
    // affect response time, so use the median and require sustained pressure.
    pub fn observe(&self, url: &url::Url, elapsed: Duration) {
        if self.target.load(Ordering::Relaxed) == 0 || elapsed.as_secs() >= 5 {
            return;
        }
        let ms = elapsed.as_millis() as u64;
        let mut o = self.observations.lock().unwrap();
        let origin = url.origin();
        let Some((_, floor)) = o.floors.iter_mut().find(|(k, _)| *k == origin) else {
            if o.floors.len() == 32 {
                o.floors.remove(0);
            }
            o.floors.push((origin, ms));
            return;
        };
        *floor = ms.min(*floor);
        let diff = ms - *floor;
        if o.excess.len() < 256 {
            o.excess.push(diff);
        }
    }

    pub fn tick(&self, rate: u64, now: Instant) {
        let target = u64::from(self.target.load(Ordering::Relaxed));
        if target == 0 {
            return;
        }
        let mut o = self.observations.lock().unwrap();
        if o.last
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(2))
        {
            return;
        }
        o.last = Some(now);
        let cap = self.limiter.rate();
        if o.excess.is_empty() {
            o.idle = o.idle.saturating_add(1);
            if o.idle >= 5 {
                o.recent = None;
                o.congestion = 0;
                self.limiter.set_limit(0);
            }
            return;
        }
        o.idle = 0;
        let i = o.excess.len() / 2;
        let delay = *o.excess.select_nth_unstable(i).1;
        o.excess.clear();
        o.recent = Some(delay);
        if delay > target {
            o.congestion = o.congestion.saturating_add(1);
            if o.congestion >= 2 && rate > 0 {
                let next = effective(rate, cap).saturating_mul(85) / 100;
                self.limiter.set_limit(next.max(128 * 1024));
            }
        } else {
            o.congestion = 0;
            if cap > 0 && delay <= target * 3 / 4 {
                self.limiter.set_limit(if rate < cap * 3 / 4 {
                    0
                } else {
                    (cap * 11 / 10).min(10_737_418_240)
                });
            }
        }
    }

    pub fn delay(&self) -> Option<u64> {
        self.observations.lock().unwrap().recent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pacing_respects_caps_and_releases_near_deadline() {
        let end = Some(101000);
        assert_eq!(deadline_rate(end, Some(100000000), 0, 1000, 0), 1_150_000);
        assert_eq!(
            deadline_rate(end, Some(100000000), 0, 50000, 900000),
            900000
        );
        assert_eq!(deadline_rate(end, Some(100000000), 0, 90000, 0), 0);
        assert_eq!(deadline_rate(end, None, 0, 1000, 10), 10);
    }
    #[test]
    fn high_delay_must_persist_and_limiter_recovers() {
        let g = Gaming::default();
        let now = Instant::now();
        let url = url::Url::parse("https://example.org/file").unwrap();
        g.configure(10);
        g.observe(&url, Duration::from_millis(12));
        for i in 0..2 {
            assert_eq!(g.limiter.rate(), 0);
            g.observe(&url, Duration::from_millis(42));
            g.tick(1_000_000, now + Duration::from_secs(i * 2));
        }
        assert_eq!(g.delay(), Some(30));
        assert_eq!(g.limiter.rate(), 850000);
        g.observe(&url, Duration::from_millis(14));
        g.tick(850000, now + Duration::from_secs(4));
        assert!(g.limiter.rate() > 850000);
        for i in 3..8 {
            g.tick(850000, now + Duration::from_secs(i * 2));
        }
        assert_eq!(g.limiter.rate(), 0);
    }
}
