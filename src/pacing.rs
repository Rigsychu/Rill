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

const MIN_GAMING_RATE: u64 = 128 * 1024;
const MAX_SAMPLES: usize = 256;
const IDLE_WINDOWS: u8 = 5;

#[derive(Default)]
struct Baseline {
    ms: u64,
    samples: Vec<u64>,
    idle: u8,
    // Keep the original pace through a slow drain to the minimum cap.
    pressure_rate: u64,
    // One median per sampled two-second window.
    plateau: [u64; 5],
}

impl Baseline {
    fn reconsider(&mut self, target: u64, rate: u64, cap: u64, shared_pressure: bool) {
        if shared_pressure {
            self.plateau.fill(0);
        }
        let Some(&fastest) = self.samples.iter().min() else {
            // Other origins can keep the app busy after this one goes quiet.
            self.idle = self.idle.saturating_add(1);
            if self.idle == IDLE_WINDOWS {
                self.plateau.fill(0);
                self.pressure_rate = 0;
            }
            return;
        };
        self.idle = 0;
        // Even one quick response argues against a permanent shift. Never
        // learn a higher baseline from a stall or from an isolated spike.
        if fastest <= self.ms + target || rate == 0 {
            self.plateau.fill(0);
            self.pressure_rate = 0;
            return;
        }
        self.pressure_rate = self.pressure_rate.max(effective(rate, cap));
        if shared_pressure {
            return;
        }
        let i = self.samples.len() / 2;
        let median = *self.samples.select_nth_unstable(i).1;
        self.plateau.rotate_left(1);
        *self.plateau.last_mut().unwrap() = median;
        let first = self.plateau[0];
        // A flat delay despite substantial backoff suggests server latency.
        // Reject both a growing queue and one still draining after a cut.
        // Merely hitting the minimum cap is not evidence of slower
        // transfers when the server already sends less than the minimum.
        let backed_off = cap > 0 && cap <= self.pressure_rate - self.pressure_rate / 4;
        if first == 0 || !backed_off {
            return;
        }
        let low = *self.plateau.iter().min().unwrap();
        let high = *self.plateau.iter().max().unwrap();
        let jitter = (target / 4).clamp(2, 10);
        // A slightly noisy plateau can end on a different value than it
        // started. Use all five points to reject directional trends. The
        // expression is 10 times the fitted slope in ms per window.
        let [a, b, _, d, e] = self.plateau;
        let trend = (2 * a + b).abs_diff(d + 2 * e);
        let monotone = self.plateau.is_sorted() || self.plateau.iter().rev().is_sorted();
        if high == low || (high - low <= jitter && !monotone && trend <= jitter) {
            // Leave some margin for jitter and let the normal recovery ramp
            // raise throughput gradually. A faster reply still wins instantly.
            self.ms = low.saturating_sub(jitter).min(fastest);
            self.plateau.fill(0);
            self.pressure_rate = 0;
        }
    }
}

#[derive(Default)]
struct Observations {
    // Origins exist only in memory for the duration of the active downloads.
    floors: Vec<(url::Origin, Baseline)>,
    samples: usize,
    recent: Option<u64>,
    congestion: u8,
    healthy: u8,
    last: Option<Instant>,
    idle: u8,
}

impl Observations {
    fn take_delay(&mut self, target: u64, rate: u64, cap: u64) -> Option<u64> {
        self.samples = 0;
        // Simultaneously high medians across origins point to a common
        // bottleneck. Do not learn that delay as each server's new floor.
        let shared_pressure = self
            .floors
            .iter()
            .filter(|(_, floor)| {
                !floor.samples.is_empty()
                    && floor
                        .samples
                        .iter()
                        .filter(|&&ms| ms > floor.ms + target)
                        .count()
                        * 2
                        >= floor.samples.len()
            })
            .nth(1)
            .is_some();
        // Recalculate against each origin's own floor, then give each
        // response equal weight in the app-wide median.
        let mut excess = [0; MAX_SAMPLES];
        let mut n = 0;
        for (_, floor) in &mut self.floors {
            floor.reconsider(target, rate, cap, shared_pressure);
            for ms in floor.samples.drain(..) {
                excess[n] = ms - floor.ms;
                n += 1;
            }
        }
        // Origin eviction can discard all samples collected this window.
        (n > 0).then(|| *excess[..n].select_nth_unstable(n / 2).1)
    }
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
        if o.samples == MAX_SAMPLES {
            return;
        }
        let origin = url.origin();
        let Some((_, floor)) = o.floors.iter_mut().find(|(k, _)| *k == origin) else {
            if o.floors.len() == 32 {
                o.floors.remove(0);
            }
            o.floors.push((
                origin,
                Baseline {
                    ms,
                    ..Default::default()
                },
            ));
            return;
        };
        floor.ms = ms.min(floor.ms);
        floor.samples.push(ms);
        o.samples += 1;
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
        let Some(delay) = o.take_delay(target, rate, cap) else {
            o.idle = o.idle.saturating_add(1);
            if o.idle == IDLE_WINDOWS {
                o.recent = None;
                o.congestion = 0;
                o.healthy = 0;
                o.floors.clear();
                self.limiter.set_limit(0);
            }
            return;
        };
        o.idle = 0;
        o.recent = Some(delay);
        if delay > target {
            o.healthy = 0;
            o.congestion = o.congestion.saturating_add(1);
            if o.congestion >= 2 && rate > 0 {
                let next = effective(rate, cap).saturating_mul(85) / 100;
                self.limiter.set_limit(next.max(MIN_GAMING_RATE));
            }
        } else {
            o.congestion = 0;
            o.healthy = o.healthy.saturating_add(1);
            // A queue can drain to just under the target and stay there.
            // Allow slower recovery in that band after three good windows.
            let clear = delay <= target * 3 / 4;
            if cap > 0 && (clear || o.healthy >= 3) {
                let step = if clear { cap / 10 } else { cap / 20 };
                self.limiter.set_limit(if rate < cap * 3 / 4 {
                    0
                } else {
                    (cap + step).min(10_737_418_240)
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

    fn trace() -> (Gaming, url::Url, Instant) {
        let g = Gaming::default();
        let url = url::Url::parse("https://example.org/file").unwrap();
        g.configure(40);
        g.observe(&url, Duration::from_millis(12));
        (g, url, Instant::now())
    }

    // Model a 1 MB/s transfer following each change in the Gaming cap.
    fn window(g: &Gaming, url: &url::Url, now: &mut Instant, samples: &[u64]) -> u64 {
        for &ms in samples {
            g.observe(url, Duration::from_millis(ms));
        }
        g.tick(effective(1_000_000, g.limiter.rate()), *now);
        *now += Duration::from_secs(2);
        g.limiter.rate()
    }

    #[test]
    fn outliers_and_isolated_bad_windows_do_not_throttle() {
        let (g, url, mut now) = trace();
        for _ in 0..8 {
            assert_eq!(window(&g, &url, &mut now, &[14, 820, 15, 5000]), 0);
            assert_eq!(g.delay(), Some(3));
            assert_eq!(window(&g, &url, &mut now, &[135]), 0);
        }
    }

    #[test]
    fn even_a_slowly_rising_queue_keeps_backing_off() {
        let (g, url, mut now) = trace();
        let mut previous = 1_000_000;
        for ms in 60..85 {
            let cap = window(&g, &url, &mut now, &[ms]);
            assert_eq!(g.delay(), Some(ms - 12));
            if ms > 60 {
                assert!((MIN_GAMING_RATE..=previous).contains(&cap));
                previous = cap;
            }
        }
        assert_eq!(g.limiter.rate(), MIN_GAMING_RATE);
    }

    #[test]
    fn periodic_timer_jitter_can_settle_but_a_slow_rise_cannot() {
        let (g, url, mut now) = trace();
        for ms in [60, 60, 60, 60, 61] {
            window(&g, &url, &mut now, &[ms]);
            assert_eq!(g.delay(), Some(ms - 12));
        }
        for ms in [92, 94, 96].into_iter().cycle().take(9) {
            window(&g, &url, &mut now, &[ms]);
        }
        assert!(g.delay().unwrap() <= 40);
        assert!(g.limiter.rate() > MIN_GAMING_RATE);
    }

    #[test]
    fn slow_server_below_the_minimum_cap_is_not_evidence_of_backoff() {
        let (g, url, mut now) = trace();
        for _ in 0..12 {
            g.observe(&url, Duration::from_millis(92));
            g.tick(MIN_GAMING_RATE / 2, now);
            now += Duration::from_secs(2);
            assert_eq!(g.delay(), Some(80));
        }
        assert_eq!(g.limiter.rate(), MIN_GAMING_RATE);
    }

    #[test]
    fn sustained_delay_on_two_origins_keeps_protecting_the_link() {
        let (g, url, mut now) = trace();
        let other = url::Url::parse("https://other.example/file").unwrap();
        g.observe(&other, Duration::from_millis(30));
        for _ in 0..18 {
            g.observe(&other, Duration::from_millis(110));
            window(&g, &url, &mut now, &[92]);
            assert_eq!(g.delay(), Some(80));
        }
        assert_eq!(g.limiter.rate(), MIN_GAMING_RATE);
        for _ in 0..4 {
            window(&g, &url, &mut now, &[92]);
            assert_eq!(g.delay(), Some(80));
        }
        assert!(window(&g, &url, &mut now, &[92]) > MIN_GAMING_RATE);
    }

    #[test]
    fn sparse_samples_distinguish_a_draining_queue_from_a_plateau() {
        let (g, url, mut now) = trace();
        for ms in (80..96).rev() {
            let cap = window(&g, &url, &mut now, &[ms]);
            assert_eq!(g.delay(), Some(ms - 12));
            // A slow range can occupy the entire following window.
            assert_eq!(window(&g, &url, &mut now, &[]), cap);
        }
        assert_eq!(g.limiter.rate(), MIN_GAMING_RATE);
        for _ in 0..5 {
            window(&g, &url, &mut now, &[80]);
            window(&g, &url, &mut now, &[]);
        }
        assert!(g.limiter.rate() > MIN_GAMING_RATE);
        assert!(g.delay().unwrap() <= 40);
    }

    #[test]
    fn quick_replies_rule_out_rebasing_a_high_median() {
        let (g, url, mut now) = trace();
        for _ in 0..10 {
            window(&g, &url, &mut now, &[12, 92, 92]);
            assert_eq!(g.delay(), Some(80));
        }
        assert!((MIN_GAMING_RATE..300_000).contains(&g.limiter.rate()));
    }

    #[test]
    fn unrelated_traffic_cannot_keep_old_plateau_evidence_alive() {
        let (g, url, mut now) = trace();
        let other = url::Url::parse("https://other.example/file").unwrap();
        g.observe(&other, Duration::from_millis(20));
        for _ in 0..4 {
            window(&g, &url, &mut now, &[92]);
        }
        for ms in 100..105 {
            window(&g, &other, &mut now, &[ms]);
        }
        let before = g.limiter.rate();
        assert!(window(&g, &url, &mut now, &[92]) < before);
        assert_eq!(g.delay(), Some(80));
    }

    #[test]
    fn a_stable_server_shift_recovers_then_detects_new_pressure() {
        let (g, url, mut now) = trace();
        let other = url::Url::parse("https://other.example/file").unwrap();
        g.observe(&other, Duration::from_millis(30));
        for ms in [132, 133, 131, 135] {
            window(&g, &url, &mut now, &[ms]);
            assert!(g.delay().unwrap() > 100);
        }
        let low = g.limiter.rate();
        assert!((MIN_GAMING_RATE..700_000).contains(&low));
        assert!(window(&g, &url, &mut now, &[132]) > low);
        assert!(g.delay().unwrap() <= 40);
        for _ in 0..12 {
            window(&g, &url, &mut now, &[132]);
        }
        assert_eq!(g.limiter.rate(), 0);
        // Learning this origin's new floor must leave other origins alone.
        window(&g, &other, &mut now, &[60]);
        assert_eq!(g.delay(), Some(30));
        assert_eq!(window(&g, &url, &mut now, &[195]), 0);
        assert_eq!(window(&g, &url, &mut now, &[210]), 850_000);
        window(&g, &url, &mut now, &[12]);
        assert_eq!(g.delay(), Some(0));
    }

    #[test]
    fn partial_queue_relief_allows_cautious_recovery() {
        let (g, url, mut now) = trace();
        for ms in [90, 110, 125] {
            window(&g, &url, &mut now, &[ms]);
        }
        let low = g.limiter.rate();
        assert!(low > 0);
        // 38 ms is inside the target but outside the fast recovery band.
        for _ in 0..2 {
            assert_eq!(window(&g, &url, &mut now, &[50]), low);
        }
        assert_eq!(window(&g, &url, &mut now, &[50]), low + low / 20);
        for _ in 0..18 {
            window(&g, &url, &mut now, &[50]);
        }
        assert_eq!(g.limiter.rate(), 0);
    }

    #[test]
    fn missing_or_timed_out_samples_expire_the_cap_and_old_evidence() {
        let (g, url, mut now) = trace();
        assert_eq!(window(&g, &url, &mut now, &[92]), 0);
        assert_eq!(window(&g, &url, &mut now, &[92]), 850_000);
        for _ in 0..4 {
            assert_eq!(window(&g, &url, &mut now, &[]), 850_000);
        }
        assert_eq!(window(&g, &url, &mut now, &[5000]), 0);
        assert_eq!(g.delay(), None);
        window(&g, &url, &mut now, &[92, 93]);
        assert_eq!(g.delay(), Some(1));
    }

    #[test]
    fn live_opt_out_preserves_both_manual_limits_and_forgets_pressure() {
        use std::sync::Arc;
        let pool = crate::http::Pool::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            650_000,
            1,
        );
        let file_limit = Arc::new(Limiter::new(300_000));
        let file = pool.for_file(file_limit.clone());
        let g = &pool.gaming;
        let url = url::Url::parse("https://example.org/file").unwrap();
        let mut now = Instant::now();
        g.configure(40);
        for ms in [12, 92, 95, 99, 100, 101] {
            window(g, &url, &mut now, &[ms]);
            assert!((1..=650_000).contains(&pool.effective_rate()));
            assert_eq!(file.effective_rate(), 300_000);
        }
        assert!((1..650_000).contains(&g.limiter.rate()));
        g.configure(0);
        assert_eq!(window(g, &url, &mut now, &[12, 120, 140]), 0);
        assert_eq!(g.delay(), None);
        assert_eq!(pool.effective_rate(), 650_000);
        assert_eq!(file.effective_rate(), 300_000);
        assert_eq!(file_limit.rate(), 300_000);
        g.configure(40);
        assert_eq!(window(g, &url, &mut now, &[115, 120]), 0);
        assert_eq!(g.delay(), Some(5));
    }
}
