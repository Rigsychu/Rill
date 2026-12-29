use std::time::{Duration, Instant};

const MIN_INTERVAL: Duration = Duration::from_millis(100);
const SMOOTHING_SECONDS: f64 = 1.0;
const STALL_TIMEOUT: Duration = Duration::from_secs(3);

/// A smoothed transfer rate for one cumulative download counter.
#[derive(Debug, Default)]
pub struct Speed {
    baseline: Option<(Instant, u64)>,
    last_received: u64,
    last_progress: Option<Instant>,
    bytes_per_second: f64,
}

impl Speed {
    /// Return bytes per second. The first observation, including after a
    /// counter reset, establishes a baseline so resumed bytes are excluded.
    pub fn sample(&mut self, now: Instant, received: u64) -> u64 {
        if received < self.last_received {
            *self = Self::default();
        }
        self.last_received = received;

        let (start, before) = *self.baseline.get_or_insert((now, received));
        let elapsed = now.saturating_duration_since(start);
        // Keep the old baseline so closely spaced calls count every byte.
        if elapsed < MIN_INTERVAL {
            return self.bytes_per_second.round() as u64;
        }
        self.baseline = Some((now, received));

        let bytes = received - before;
        let seconds = elapsed.as_secs_f64();
        let rate = bytes as f64 / seconds;
        if self
            .last_progress
            .is_none_or(|t| now.saturating_duration_since(t) >= STALL_TIMEOUT)
        {
            // Seed immediately on progress and discard stale rates on stalls.
            self.bytes_per_second = rate;
        } else {
            // Weight by elapsed time so UI refresh jitter doesn't change the decay.
            let weight = 1.0 - (-seconds / SMOOTHING_SECONDS).exp();
            self.bytes_per_second += weight * (rate - self.bytes_per_second);
        }
        if bytes > 0 {
            self.last_progress = Some(now);
        }
        self.bytes_per_second.round() as u64
    }
}

/// Whole seconds left, rounded up. A completed transfer has no wait even
/// when its current rate is zero.
pub fn eta(remaining: u64, speed: u64) -> Option<u64> {
    match (remaining, speed) {
        (0, _) => Some(0),
        (_, 0) => None,
        _ => Some(remaining.div_ceil(speed)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(250);

    #[test]
    fn steady_download_excludes_resumed_bytes() {
        let mut speed = Speed::default();
        let start = Instant::now();
        let base = u64::MAX - 1000;
        assert_eq!(speed.sample(start, base), 0);
        for i in 1_u32..=4 {
            let received = base + 250 * u64::from(i);
            assert_eq!(speed.sample(start + TICK * i, received), 1000);
        }
    }

    #[test]
    fn coalesces_rapid_updates_and_smooths_bursts() {
        let mut speed = Speed::default();
        let start = Instant::now();
        assert_eq!(speed.sample(start, 0), 0);
        assert_eq!(speed.sample(start, 100), 0);
        assert_eq!(speed.sample(start + Duration::from_millis(5), 200), 0);
        assert_eq!(speed.sample(start + TICK, 250), 1000);
        let burst = speed.sample(start + TICK * 2, 1250);
        assert!((1001..2000).contains(&burst));
        let quiet = speed.sample(start + TICK * 3, 1250);
        assert!(quiet > 0 && quiet < burst);
    }

    #[test]
    fn stall_decays_to_zero_and_restarts_at_the_new_rate() {
        let mut speed = Speed::default();
        let start = Instant::now();
        speed.sample(start, 0);
        let mut previous = speed.sample(start + TICK, 1000);
        for i in 2..=12 {
            let current = speed.sample(start + TICK * i, 1000);
            assert!(current > 0 && current < previous);
            previous = current;
        }
        assert_eq!(speed.sample(start + TICK * 13, 1000), 0);
        assert_eq!(speed.sample(start + TICK * 14, 1250), 1000);
    }

    #[test]
    fn missed_refreshes_do_not_change_the_decay() {
        let start = Instant::now();
        let mut regular = Speed::default();
        let mut delayed = Speed::default();
        for speed in [&mut regular, &mut delayed] {
            speed.sample(start, 0);
            speed.sample(start + TICK, 1000);
        }
        for i in 2..=4 {
            regular.sample(start + TICK * i, 1000);
        }
        let end = start + TICK * 5;
        assert_eq!(regular.sample(end, 1000), delayed.sample(end, 1000));
    }

    #[test]
    fn detects_resets_even_between_rate_updates() {
        let mut speed = Speed::default();
        let start = Instant::now();
        speed.sample(start, 0);
        assert_eq!(speed.sample(start + TICK, 1000), 4000);
        assert_eq!(speed.sample(start + TICK, 1600), 4000);
        assert_eq!(speed.sample(start + TICK, 1200), 0);
        assert_eq!(speed.sample(start + TICK * 2, 1450), 1000);
    }

    #[test]
    fn eta_handles_completion_stalls_and_large_counters() {
        assert_eq!(eta(0, 0), Some(0));
        assert_eq!(eta(0, 10), Some(0));
        assert_eq!(eta(1, 0), None);
        assert_eq!(eta(1, 10), Some(1));
        assert_eq!(eta(20, 10), Some(2));
        assert_eq!(eta(21, 10), Some(3));
        assert_eq!(eta(u64::MAX, 1), Some(u64::MAX));
        assert_eq!(eta(u64::MAX, 2), Some(1_u64 << 63));
        assert_eq!(eta(u64::MAX, u64::MAX), Some(1));
    }
}
