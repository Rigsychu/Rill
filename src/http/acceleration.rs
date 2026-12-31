//! Optional, bounded HTTP experiments. Only successful, uncontended
//! single-origin trials inform another download's starting concurrency.
use super::{Arc, Duration, Mutex, Path, PathBuf, Read, fingerprint, open_regular, work};
use crate::model::{Labs, now};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

#[derive(Default)]
pub(super) struct Features {
    pub smart_ranges: AtomicBool,
    pub predictive: AtomicBool,
    pub endgame: AtomicBool,
    pub disk: AtomicBool,
    pub shadow: AtomicBool,
    history: Mutex<Option<History>>,
}

const WEEK: u64 = 7 * 24 * 60 * 60 * 1000;
const CAPACITY: usize = 128;
const CACHE: &str = "connection-memory.json";

#[derive(Serialize, Deserialize)]
struct Entry {
    key: String,
    at: u64,
    ceiling: usize,
    lanes: usize,
}

impl Entry {
    fn valid(&self, time: u64) -> bool {
        (4..=16).contains(&self.ceiling)
            && (2..=self.ceiling).contains(&self.lanes)
            && self.at <= time
            && time - self.at < WEEK
            && self.key.len() == 64
            && self.key.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

struct History {
    path: PathBuf,
    entries: VecDeque<Entry>,
}

impl History {
    fn load(path: PathBuf) -> Self {
        let mut bytes = Vec::new();
        let mut entries: VecDeque<Entry> = open_regular(&path)
            .ok()
            .and_then(|file| file.take(32 * 1024 + 1).read_to_end(&mut bytes).ok())
            .filter(|n| *n <= 32 * 1024)
            .and_then(|_| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let time = now();
        let count = entries.len();
        entries.retain(|e| e.valid(time));
        entries.truncate(CAPACITY);
        if entries.len() != count {
            let _ = work::write_json(&path, &entries);
        }
        Self { path, entries }
    }
}

impl Features {
    pub fn configure(&self, data_dir: &Path, labs: &Labs) {
        // A separate network has its own per-request payload allowance.
        self.smart_ranges
            .store(labs.smart_ranges && labs.interfaces.is_empty(), Relaxed);
        self.predictive.store(labs.predictive, Relaxed);
        self.disk.store(labs.disk, Relaxed);
        self.endgame
            .store(labs.endgame && labs.interfaces.len() <= 1, Relaxed);
        self.shadow.store(labs.shadow, Relaxed);
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        if labs.memory {
            history.get_or_insert_with(|| History::load(data_dir.join(CACHE)));
        } else if let Some(old) = history.take() {
            // Drop the cache for active transfers too. A late save cannot
            // recreate it because every writer takes this same lock.
            let _ = std::fs::remove_file(old.path);
        }
    }

    pub fn recall(&self, origin: &url::Origin, ceiling: usize) -> Option<usize> {
        let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let entries = &history.as_ref()?.entries;
        let key = fingerprint(&origin.ascii_serialization());
        let time = now();
        entries
            .iter()
            .find(|e| e.key == key && e.ceiling == ceiling && e.valid(time))
            .map(|e| e.lanes)
    }

    pub fn remember(&self, origin: &url::Origin, ceiling: usize, lanes: usize) {
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let Some(cache) = history.as_mut() else {
            return;
        };
        let key = fingerprint(&origin.ascii_serialization());
        let at = now();
        cache.entries.retain(|e| e.key != key && e.valid(at));
        cache.entries.push_front(Entry {
            key,
            at,
            ceiling,
            lanes,
        });
        cache.entries.truncate(CAPACITY);
        // Caching is optional. A read-only cache must never fail a download.
        let _ = work::write_json(&cache.path, &cache.entries);
    }
}

#[derive(Clone, Copy, Serialize, Default)]
pub(super) struct Snapshot {
    pub range_kib: u64,
    pub head_start: u64,
    pub checking_mirrors: bool,
    pub sharing_site: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_bytes: Option<u64>,
    pub lanes: usize,
    pub ceiling: usize,
    pub remembered: usize,
    pub write_kib: usize,
    pub write_ms: f64,
    pub splits: usize,
    pub races: usize,
    pub wins: usize,
    pub shadow_lanes: usize,
    pub shadow_bps: u64,
}

#[derive(Clone, Default)]
pub(super) struct Metrics(Arc<Mutex<Option<Snapshot>>>);

impl Metrics {
    pub fn snapshot(&self) -> Option<Snapshot> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start(&self, lanes: usize, ceiling: usize, remembered: usize) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Snapshot {
            lanes,
            ceiling,
            remembered,
            write_kib: 128,
            ..Snapshot::default()
        });
    }

    pub fn update(&self, change: impl FnOnce(&mut Snapshot)) {
        if let Some(snapshot) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            change(snapshot);
        }
    }
}

impl Snapshot {
    /// Replay the two real observations under an alternate policy: the
    /// fewest connections within 3% of the fastest observed rate. No extra
    /// network requests and no claim about untested connection counts.
    pub fn simulate(&mut self, mut samples: [(usize, u64); 2]) {
        samples.sort_unstable_by_key(|s| s.0);
        let [small, large] = samples;
        let (count, rate) = if small.1 as f64 >= 0.97 * large.1 as f64 {
            small
        } else {
            large
        };
        self.shadow_lanes = count;
        self.shadow_bps = rate;
    }
}

pub(super) struct Buffer {
    pub bytes: usize,
    average: f64,
    samples: usize,
}

impl Default for Buffer {
    fn default() -> Self {
        Self {
            bytes: 128 * 1024,
            average: 0.,
            samples: 0,
        }
    }
}

impl Buffer {
    /// A larger allocation should last through at least two sampling
    /// windows and still fill before the progress timer flushes it.
    pub fn can_grow(&self, fill: Duration, remaining: Option<u64>) -> bool {
        fill <= Duration::from_millis(40)
            && remaining.is_none_or(|n| n >= 8 * (2 * self.bytes) as u64)
    }

    /// Target short synchronous writes. Grow only on full buffers and
    /// shrink on slow writes. The 85 ms progress cutoff remains in force.
    pub fn wrote(&mut self, grow: bool, elapsed: Duration, adaptive: bool, metrics: &Metrics) {
        let ms = elapsed.as_secs_f64() * 1000.;
        self.average = if self.samples == 0 {
            ms
        } else {
            self.average * 0.75 + ms * 0.25
        };
        self.samples += 1;
        if !adaptive {
            self.bytes = 128 * 1024;
        } else if self.samples.is_multiple_of(4) {
            if self.average > 8. {
                self.bytes = (self.bytes / 2).max(32 * 1024);
            } else if self.average < 2. && grow {
                self.bytes = (self.bytes * 2).min(1024 * 1024);
            }
        }
        if self.samples == 1 || self.samples.is_multiple_of(4) {
            metrics.update(|stats| {
                stats.write_kib = self.bytes / 1024;
                stats.write_ms = self.average;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_expires_and_only_retains_hashed_origins_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut labs = Labs {
            memory: true,
            ..Default::default()
        };
        let origin = url::Url::parse("https://example.test/file?token=secret")
            .unwrap()
            .origin();
        let features = Features::default();
        features.configure(dir.path(), &labs);
        features.remember(&origin, 16, 8);
        let path = dir.path().join(CACHE);
        let data = std::fs::read_to_string(&path).unwrap();
        assert!(!data.contains("example.test") && !data.contains("secret"));
        let fresh = Features::default();
        fresh.configure(dir.path(), &labs);
        assert_eq!(fresh.recall(&origin, 16), Some(8));
        assert_eq!(fresh.recall(&origin, 4), None);
        let mut entries: Vec<Entry> = serde_json::from_str(&data).unwrap();
        entries[0].at -= WEEK;
        work::write_json(&path, &entries).unwrap();
        let expired = Arc::new(Features::default());
        expired.configure(dir.path(), &labs);
        assert_eq!(expired.recall(&origin, 16), None);
        let existing = expired.clone();
        labs.memory = false;
        labs.endgame = true;
        labs.smart_ranges = true;
        expired.configure(dir.path(), &labs);
        assert!(existing.endgame.load(Relaxed));
        assert!(existing.smart_ranges.load(Relaxed));
        labs.interfaces = vec!["a".into(), "b".into()];
        expired.configure(dir.path(), &labs);
        assert!(!existing.endgame.load(Relaxed));
        assert!(!existing.smart_ranges.load(Relaxed));
        existing.remember(&origin, 16, 8);
        assert!(!path.exists());
    }

    #[test]
    fn adaptive_buffer_bounds_and_shadow_policy() {
        let mut size = Buffer::default();
        assert!(!size.can_grow(Duration::from_millis(55), None));
        assert!(!size.can_grow(Duration::from_millis(5), Some(512 * 1024)));
        assert!(size.can_grow(Duration::from_millis(5), Some(8 * 1024 * 1024)));
        let metrics = Metrics::default();
        metrics.start(8, 8, 0);
        for _ in 0..100 {
            size.wrote(true, Duration::from_micros(100), true, &metrics);
        }
        assert_eq!(size.bytes, 1024 * 1024);
        for _ in 0..100 {
            size.wrote(true, Duration::from_millis(15), true, &metrics);
        }
        assert_eq!(size.bytes, 32 * 1024);
        size.wrote(true, Duration::from_millis(15), false, &metrics);
        assert_eq!(size.bytes, 128 * 1024);
        let mut s = metrics.snapshot().unwrap();
        assert!(s.write_ms > 10.);
        s.simulate([(8, 100), (4, 97)]);
        assert_eq!(s.shadow_lanes, 4);
        s.simulate([(4, 95), (8, 100)]);
        assert_eq!(s.shadow_lanes, 8);
        assert_eq!(s.shadow_bps, 100);
    }
}
