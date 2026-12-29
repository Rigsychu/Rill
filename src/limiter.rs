use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::time::{Instant, timeout_at};

// One nanosecond at one byte/s earns one unit. Keep sub-byte credit across
// timer wakeups, especially when the rate is only a few bytes per second.
const BYTE: u128 = 1_000_000_000;

/// Combine two independently optional caps. A zero cap imposes no limit.
pub(crate) fn effective(global: u64, file: u64) -> u64 {
    match (global, file) {
        (0, rate) | (rate, 0) => rate,
        _ => global.min(file),
    }
}

#[derive(Debug)]
struct Bucket {
    updated: Instant,
    credit: u128,
}

impl Bucket {
    fn capacity(rate: u64) -> u128 {
        // 100 ms of traffic plus one byte so even a 1 B/s cap can progress.
        if rate == 0 {
            0
        } else {
            u128::from(rate) * (BYTE / 10) + BYTE
        }
    }

    fn refill(&mut self, rate: u64, now: Instant) {
        let elapsed = now.duration_since(self.updated).as_nanos();
        let earned = elapsed.saturating_mul(u128::from(rate));
        self.credit = self.credit.saturating_add(earned).min(Self::capacity(rate));
        self.updated = now;
    }
}

/// Share one limiter across transfers and segments. Zero means unlimited.
#[derive(Debug)]
pub struct Limiter {
    // The atomic lets unlimited traffic skip both locks. Every rate change
    // and every credit calculation is serialized by the bucket lock.
    rate: AtomicU64,
    bucket: Mutex<Bucket>,
    turn: AsyncMutex<()>,
    changed: Notify,
}

impl Limiter {
    pub fn rate(&self) -> u64 {
        self.rate.load(Ordering::Acquire)
    }

    pub fn new(bytes_per_second: u64) -> Self {
        Self {
            rate: AtomicU64::new(bytes_per_second),
            bucket: Mutex::new(Bucket {
                updated: Instant::now(),
                credit: 0,
            }),
            turn: AsyncMutex::new(()),
            changed: Notify::new(),
        }
    }

    pub fn set_limit(&self, bytes_per_second: u64) {
        let mut bucket = self.bucket.lock().unwrap();
        let old_rate = self.rate.load(Ordering::Relaxed);
        if old_rate == bytes_per_second {
            return;
        }
        bucket.refill(old_rate, Instant::now());
        bucket.credit = bucket.credit.min(Bucket::capacity(bytes_per_second));
        self.rate.store(bytes_per_second, Ordering::Release);
        drop(bucket);
        // Only the holder of 'turn' can be sleeping. notify_one stores a
        // permit even if the update races with registering the timer.
        self.changed.notify_one();
    }

    /// Charge one buffer before processing it. Dropping the future releases
    /// its place in line immediately. No future bandwidth is reserved.
    pub async fn acquire(&self, mut bytes: usize) {
        if bytes == 0 || self.rate.load(Ordering::Acquire) == 0 {
            return;
        }

        while bytes > 0 {
            // Tokio's FIFO mutex puts a large request at the back of the
            // queue after each quantum. Only one timer runs for the queue.
            let _turn = self.turn.lock().await;
            loop {
                match self.try_take(bytes) {
                    Ok(granted) => {
                        bytes -= granted;
                        break;
                    }
                    Err(deadline) => {
                        let _ = timeout_at(deadline, self.changed.notified()).await;
                    }
                }
            }
        }
    }

    fn try_take(&self, remaining: usize) -> Result<usize, Instant> {
        let mut bucket = self.bucket.lock().unwrap();
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return Ok(remaining);
        }
        let now = Instant::now();
        bucket.refill(rate, now);

        // Each turn costs at most 10 ms of traffic, or one byte at low rates.
        let rate = u128::from(rate);
        let grant = (rate / 100).max(1).min(remaining as u128);
        let cost = grant * BYTE;
        if bucket.credit >= cost {
            bucket.credit -= cost;
            Ok(grant as usize)
        } else {
            let nanos = (cost - bucket.credit).div_ceil(rate);
            Err(now + Duration::from_nanos(nanos as u64))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::time::{advance, sleep, timeout};

    fn assert_elapsed(start: Instant, millis: u64) {
        let elapsed = start.elapsed();
        let expected = Duration::from_millis(millis);
        assert!(
            (expected..=expected + Duration::from_millis(2)).contains(&elapsed),
            "expected {expected:?}, observed {elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn low_rates_keep_fractional_credit() {
        let limiter = Limiter::new(7);
        let start = Instant::now();
        limiter.acquire(14).await;
        assert_elapsed(start, 2_000);
    }

    #[tokio::test(start_paused = true)]
    async fn idle_credit_is_bounded() {
        let limiter = Limiter::new(1_000);
        advance(Duration::from_secs(60)).await;
        let start = Instant::now();
        limiter.acquire(201).await;
        assert_elapsed(start, 100);
    }

    #[tokio::test(start_paused = true)]
    async fn requests_share_the_rate_and_take_turns() {
        let limiter = Limiter::new(1_000);
        let start = Instant::now();
        tokio::join!(
            biased;
            limiter.acquire(100),
            async {
                limiter.acquire(10).await;
                assert_elapsed(start, 20);
            }
        );
        assert_elapsed(start, 110);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_front_waiter_leaves_no_debt() {
        let limiter = Limiter::new(1);
        let start = Instant::now();
        let (result, ()) = tokio::join!(
            biased;
            timeout(Duration::from_millis(500), limiter.acquire(usize::MAX)),
            limiter.acquire(1)
        );
        assert!(result.is_err());
        assert_elapsed(start, 1_000);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rate_change_preserves_credit_and_interrupts_the_timer() {
        let limiter = Limiter::new(1);
        let start = Instant::now();
        tokio::join!(limiter.acquire(1), async {
            sleep(Duration::from_millis(500)).await;
            limiter.set_limit(2);
        });
        assert_elapsed(start, 750);
    }

    #[tokio::test(start_paused = true)]
    async fn uncapping_releases_the_queue_without_banking_credit() {
        let limiter = Arc::new(Limiter::new(1));
        let start = Instant::now();
        let worker = || {
            let limiter = Arc::clone(&limiter);
            tokio::spawn(async move { limiter.acquire(usize::MAX).await })
        };
        let waiting = [worker(), worker()];
        sleep(Duration::from_millis(10)).await;
        limiter.set_limit(0);
        for task in waiting {
            task.await.unwrap();
        }
        assert_elapsed(start, 10);

        advance(Duration::from_secs(5)).await;
        limiter.set_limit(1);
        let start = Instant::now();
        limiter.acquire(1).await;
        assert_elapsed(start, 1_000);
    }
}
