use std::time::{Duration, Instant};

const MIN_INTERVAL: Duration = Duration::from_millis(100);
const STARTUP_SECONDS: f64 = 1.5;
const SMOOTHING_SECONDS: f64 = 5.0;
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
const ETA_WINDOW: Duration = Duration::from_secs(5);
const HISTORY_SECONDS: f64 = 30.0;

/// Timed byte counts keep a burst and the quiet time before it together.
/// The ETA uses a longer history than the displayed speed. Only completed
/// windows enter the range, regardless of how often the meter is polled.
#[derive(Debug, Default)]
struct Forecast {
    elapsed: Duration,
    bytes: u64,
    previous: Option<(f64, f64)>, // elapsed seconds and rate of the previous window
    history: f64,
    rate: f64,
    recent: [f64; 6], // newest first, zero marks an unmeasured window
}

impl Forecast {
    /// Return a new display baseline after startup or a sustained rate change.
    fn progress(&mut self, elapsed: Duration, bytes: u64) -> Option<f64> {
        self.elapsed += elapsed;
        self.bytes += bytes;
        // More than eight windows' worth of bytes could include a restored
        // checkpoint. Drop the range immediately. Wait for a second fast
        // window before counting a jump toward the point estimate.
        let jump =
            self.rate > 0.0 && self.bytes as f64 > self.rate * ETA_WINDOW.as_secs_f64() * 8.0;
        if jump {
            self.recent.fill(0.0);
        }
        if self.elapsed < ETA_WINDOW {
            return None;
        }
        let seconds = std::mem::take(&mut self.elapsed).as_secs_f64();
        let rate = std::mem::take(&mut self.bytes) as f64 / seconds;
        if !jump {
            self.recent.rotate_right(1);
            self.recent[0] = rate;
        }
        let Some((last_seconds, last_rate)) = self.previous.replace((seconds, rate)) else {
            self.history = seconds;
            self.rate = rate;
            return Some(rate);
        };

        // A single slow or fast window is common with segmented transfers.
        // Require two independent windows on the same side of a 1.5x change.
        let huge = self.rate * 8.0;
        if rate > huge && last_rate <= huge {
            return None;
        }
        if (rate.min(last_rate) > self.rate * 1.5 && (last_rate <= huge || rate > huge))
            || rate.max(last_rate) * 1.5 < self.rate
        {
            self.history = last_seconds + seconds;
            self.rate = (last_rate * last_seconds + rate * seconds) / self.history;
            self.recent[2..].fill(0.0);
            return Some(self.rate);
        }

        // Start with the actual mean, then age out old data gradually.
        self.history = (self.history + seconds).min(HISTORY_SECONDS);
        self.rate += (rate - self.rate) * (seconds / self.history);
        None
    }
}

/// A smoothed transfer rate for one cumulative download counter.
#[derive(Debug, Default)]
pub struct Speed {
    baseline: Option<(Instant, u64)>,
    last_received: u64,
    last_progress: Option<Instant>,
    bytes_per_second: f64,
    forecast: Forecast,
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
        // An observed stall or a long gap in sampling (e.g. sleep) invalidates
        // the forecast. A short pause between packets still counts as time.
        if elapsed >= STALL_TIMEOUT
            || (bytes == 0
                && self
                    .last_progress
                    .is_some_and(|t| now.saturating_duration_since(t) >= STALL_TIMEOUT))
        {
            self.last_progress = None;
            self.forecast = Forecast::default();
        }
        if self.last_progress.is_none() {
            self.bytes_per_second = rate;
        } else {
            // Let the first packet's influence fade quickly until we have
            // a full window. Time weighting keeps refresh jitter out.
            let smoothing = if self.forecast.previous.is_none() {
                STARTUP_SECONDS
            } else {
                SMOOTHING_SECONDS
            };
            let weight = 1.0 - (-seconds / smoothing).exp();
            self.bytes_per_second += weight * (rate - self.bytes_per_second);
        }
        if bytes > 0 {
            let last = self.last_progress.replace(now).unwrap_or(start);
            if elapsed < STALL_TIMEOUT
                && let Some(mean) = self
                    .forecast
                    .progress(now.saturating_duration_since(last), bytes)
            {
                self.bytes_per_second = mean;
            }
        }
        self.bytes_per_second.round() as u64
    }

    /// Withhold a prediction until a full window has been measured.
    pub fn eta(&self, remaining: u64) -> Option<u64> {
        eta(remaining, self.forecast.rate.round() as u64)
    }

    /// Seconds left at recent faster and slower paces. Trim one window on
    /// each side so a single burst or lull cannot create a range by itself.
    pub(crate) fn eta_range(&self, remaining: u64) -> Option<(u64, u64)> {
        let expected = self.eta(remaining)?;
        let mut rates = self.forecast.recent;
        let count = rates.partition_point(|&rate| rate > 0.0);
        if count < 4 || expected < 15 {
            return None;
        }
        rates[..count].sort_unstable_by(f64::total_cmp);
        let (low, high) = (rates[1], rates[count - 2]);
        // Avoid giving a minutes-to-hours range for a link that alternates
        // between near-stalls and full speed.
        if high < low * 1.25 || high > low * 4.0 {
            return None;
        }

        let fast = (remaining as f64 / high).floor() as u64;
        let slow = (remaining as f64 / low).ceil() as u64;
        if fast < 5 || slow - fast < 5 || !(fast..=slow).contains(&expected) {
            return None;
        }
        // Round outwards. Longer waits don't warrant second-level precision.
        let step = |seconds| match seconds {
            0..120 => 5,
            120..600 => 15,
            600..3600 => 60,
            3600..86400 => 300,
            _ => 3600,
        };
        let fast = fast - fast % step(fast);
        let slow = slow.checked_next_multiple_of(step(slow))?;
        Some((fast, slow))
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
    fn eta_waits_for_new_data_after_start_stall_reset_and_sleep() {
        let mut speed = Speed::default();
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        speed.sample(start, 5_000);
        for second in 1..5 {
            speed.sample(at(second), 5_000 + second * 1_000);
            assert_eq!(speed.eta(60_000), None);
        }
        speed.sample(at(5), 10_000);
        assert_eq!(speed.eta(60_000), Some(60));
        assert!(speed.sample(at(7), 10_000) > 500);
        assert_eq!(speed.eta(60_000), Some(60));
        assert_eq!(speed.sample(at(8), 10_000), 0);
        assert_eq!(speed.eta(60_000), None);
        assert_eq!(speed.eta(0), Some(0));
        for second in 9..=13 {
            assert_eq!(speed.sample(at(second), 10_000 + (second - 8) * 500), 500);
        }
        assert_eq!(speed.eta(60_000), Some(120));
        assert_eq!(speed.sample(at(13), 0), 0);
        assert_eq!(speed.eta(60_000), None);
        for second in 14..=18 {
            speed.sample(at(second), (second - 13) * 200);
        }
        assert_eq!(speed.eta(60_000), Some(300));
        speed.sample(at(100), 2_000);
        assert_eq!(speed.eta(60_000), None);
    }

    #[test]
    fn bursts_keep_their_quiet_intervals_in_the_forecast() {
        let mut speed = Speed::default();
        let start = Instant::now();
        speed.sample(start, 0);
        // Uneven delivery with two-second gaps, averaging one thousand bytes/s.
        let mut done = 0;
        for i in 1..=60 {
            done += [3_000, 0, 0, 1_600, 400][(i - 1) % 5];
            let rate = speed.sample(start + Duration::from_secs(i as u64), done);
            if i >= 5 {
                assert!((650..1_450).contains(&rate), "second {i}: {rate}");
                assert_eq!(speed.eta(60_000), Some(60));
                assert_eq!(speed.eta_range(60_000), None);
            }
        }
    }

    fn measure_windows(rates: &[u64], tick_ms: u64) -> (Speed, Instant, u64) {
        let mut speed = Speed::default();
        let mut time = Instant::now();
        let mut done = 0;
        speed.sample(time, done);
        for rate in rates {
            let start = done;
            for tick in 1..=5_000 / tick_ms {
                time += Duration::from_millis(tick_ms);
                done = start + rate * tick * tick_ms / 1_000;
                speed.sample(time, done);
            }
        }
        (speed, time, done)
    }

    #[test]
    fn eta_range_needs_independent_windows_at_any_poll_cadence() {
        for tick in [20, 100, 200, 500, 1_000] {
            let (mut short, time, done) = measure_windows(&[1_000, 3_000, 1_000], tick);
            for _ in 0..100 {
                short.sample(time, done);
                assert_eq!(short.eta_range(60_000), None);
            }
            let (speed, _, _) = measure_windows(&[1_000, 3_000, 1_000, 3_000], tick);
            assert_eq!(speed.eta(60_000), Some(30));
            assert_eq!(speed.eta_range(60_000), Some((20, 60)));
            assert_eq!(speed.eta_range(62_000), Some((20, 65)));
            assert_eq!(speed.eta_range(6_200_000), Some((2_040, 6_300)));
            assert_eq!(speed.eta_range(20_000), None);
            assert_eq!(speed.eta_range(0), None);
        }
    }

    #[test]
    fn eta_range_ignores_noise_outliers_and_obsolete_paces() {
        for rates in [
            [1_000; 6],
            [1_000, 1_100, 900, 900, 1_100, 1_000],
            [1_000, 1_000, 1_000, 1_000, 1_000, 5_000],
            [1_000, 1_000, 1_000, 1_000, 1_000, 100],
            [1_000, 3_000, 1_000, 3_000, 5_000, 5_000],
            [1_000, 3_000, 1_000, 3_000, 2_000, 10_000],
        ] {
            let (speed, _, _) = measure_windows(&rates, 200);
            assert_eq!(speed.eta_range(120_000), None, "{rates:?}");
        }
        let (speed, _, _) = measure_windows(
            &[
                1_000, 3_000, 1_000, 3_000, 2_000, 2_000, 2_000, 2_000, 2_000,
            ],
            200,
        );
        assert_eq!(speed.eta_range(120_000), None);
    }

    #[test]
    fn eta_range_does_not_span_orders_of_magnitude() {
        for rates in [
            [1_000_000, 1_000, 1_000_000, 1_000],
            [1_000, 1_000_000, 1_000, 1_000_000],
            [1_000, 4_001, 1_000, 4_001],
        ] {
            assert_eq!(measure_windows(&rates, 200).0.eta_range(60_000_000), None);
        }
        let (speed, _, _) = measure_windows(&[1_000, 4_000, 1_000, 4_000], 200);
        assert_eq!(speed.eta_range(60_000), Some((15, 60)));
    }

    #[test]
    fn eta_range_drops_on_stall_sleep_counter_reset_or_jump() {
        let volatile = || measure_windows(&[1_000, 3_000, 1_000, 3_000], 200);
        let (mut speed, time, done) = volatile();
        assert_eq!(speed.eta_range(60_000), Some((20, 60)));
        for second in 1..=3 {
            speed.sample(time + Duration::from_secs(second), done);
        }
        assert_eq!(speed.eta_range(60_000), None);
        for second in 1..=5 {
            speed.sample(
                time + Duration::from_secs(second + 3),
                done + second * 1_000,
            );
        }
        assert_eq!(speed.eta(60_000), Some(60));
        assert_eq!(speed.eta_range(60_000), None);

        let (mut speed, time, done) = volatile();
        speed.sample(time + Duration::from_secs(10), done + 500);
        assert_eq!(speed.eta_range(60_000), None);
        let (mut speed, time, _) = volatile();
        speed.sample(time, 0);
        assert_eq!(speed.eta_range(60_000), None);
        let (mut speed, time, done) = volatile();
        speed.sample(time + TICK, done + 1_000_000);
        assert_eq!(speed.eta(60_000), Some(30));
        assert_eq!(speed.eta_range(60_000), None);
        for tick in 2..=40 {
            speed.sample(time + TICK * tick, done + 1_000_000 + u64::from(tick) * 500);
            assert_eq!(speed.eta(60_000), Some(30));
            assert_eq!(speed.eta_range(60_000), None);
        }
        let (speed, _, _) = measure_windows(&[1_000, 1_000, 20_000, 20_000], 200);
        assert_eq!(speed.eta(60_000), Some(3));
    }

    #[test]
    fn replay_bursty_transfer_at_engine_tick_rate() {
        // Rounded one-second increments in hundredths of a MiB. Replay the
        // same bytes over five ticks per second, including two empty seconds.
        const TRACE: [u64; 90] = [
            73, 130, 186, 38, 25, 33, 56, 112, 153, 28, 20, 41, 150, 75, 69, 156, 178, 69, 2, 5,
            20, 155, 183, 150, 77, 23, 27, 59, 22, 86, 91, 198, 78, 103, 103, 11, 56, 14, 70, 111,
            211, 78, 41, 52, 150, 19, 0, 23, 73, 114, 117, 66, 17, 30, 95, 44, 108, 94, 41, 23,
            138, 100, 48, 27, 0, 33, 28, 122, 191, 261, 103, 0, 8, 34, 12, 41, 0, 0, 30, 169, 153,
            44, 50, 136, 319, 102, 0, 12, 38, 0,
        ];
        const MIB: u64 = 1024 * 1024;
        let mut speed = Speed::default();
        let mut time = Instant::now();
        let mut done = 0;
        let mut saw_range = false;
        speed.sample(time, done);
        for (second, delta) in TRACE.iter().enumerate() {
            let start = done;
            for tick in 1..=5 {
                time += Duration::from_millis(200);
                done = start + delta * MIB * tick / 500;
                let displayed = speed.sample(time, done);
                if second >= 5 {
                    assert!((MIB / 4..MIB * 3 / 2).contains(&displayed));
                    let remaining = 26 * 1024 * MIB - done;
                    let seconds_left = speed.eta(remaining).unwrap();
                    assert!((7 * 3600..12 * 3600).contains(&seconds_left));
                    if let Some((fast, slow)) = speed.eta_range(remaining) {
                        assert!(second >= 19 && (fast..=slow).contains(&seconds_left));
                        saw_range = true;
                    }
                }
            }
        }
        assert!(saw_range);
    }

    #[test]
    fn sustained_changes_replace_old_rates_but_one_slow_window_does_not() {
        let mut speed = Speed::default();
        let mut time = Instant::now();
        let mut done = 0;
        speed.sample(time, done);
        let mut advance = |seconds, rate| {
            let mut displayed = 0;
            for _ in 0..seconds {
                time += Duration::from_secs(1);
                done += rate;
                displayed = speed.sample(time, done);
            }
            (displayed, speed.eta(60_000).unwrap())
        };
        assert_eq!(advance(30, 1_000), (1_000, 60));
        let (_, eta) = advance(5, 100);
        assert!((60..80).contains(&eta));
        assert_eq!(advance(5, 100), (100, 600));
        assert_eq!(advance(10, 2_000), (2_000, 30));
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
