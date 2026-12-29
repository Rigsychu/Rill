//! Admit alternate copies before committing a single byte from them. ETags
//! are scoped to origins. Size and several samples guard against mixing up
//! releases. A publisher-supplied SHA-256 verifies the entire assembled file.
use super::budget::{Permit, Turn};
use super::{Arc, Duration, IF_RANGE, Pool, RANGE, Result, SegmentSession, ensure, probe};
use futures_util::{StreamExt, stream};

pub(super) struct Source {
    pub url: String,
    pub tag: String,
    origin: url::Origin,
}

pub(super) struct Sources {
    items: Vec<Option<Arc<Source>>>,
    next: usize,
    ready: Vec<usize>,
}

impl Sources {
    pub async fn discover(session: &SegmentSession<'_>, lanes: usize, remaining: usize) -> Self {
        let primary = Arc::new(Source {
            url: session.meta.final_url.clone(),
            tag: session.tag.into(),
            origin: session.origin.clone(),
        });
        let mut result = Self {
            items: vec![Some(primary.clone())],
            next: 0,
            ready: vec![],
        };
        let job = session.job;
        let total = session.total;
        if job.mirrors.is_empty() || remaining < 2 || lanes < 2 || total < 1024 * 1024 {
            return result;
        }
        session
            .live
            .update(|j| j.note = Some("Checking alternate links…".into()));
        // Bad optional links must not hold up a working primary indefinitely.
        let check = async {
            let Ok(reference) = primary.samples(session.pool, total).await else {
                return;
            };
            let check_one = |url: &String| {
                let url = url.clone();
                let reference = &reference;
                async move {
                    let meta = probe::probe(&session.pool.client, &url).await.ok()?;
                    let tag = meta.validator?;
                    if !meta.ranges
                        || meta.total != Some(total)
                        || meta.final_url == session.meta.final_url
                        || (session.meta.final_url.starts_with("https:")
                            && !meta.final_url.starts_with("https:"))
                        || (job.expected.is_none() && (!tag.starts_with('"') || tag != session.tag))
                    {
                        return None;
                    }
                    let source = Source {
                        origin: reqwest::Url::parse(&meta.final_url).ok()?.origin(),
                        url: meta.final_url,
                        tag,
                    };
                    (source.samples(session.pool, total).await.ok()? == *reference)
                        .then_some(source)
                }
            };
            let mut checks =
                stream::iter(job.mirrors.iter().map(check_one)).buffer_unordered(lanes);
            while let Some(candidate) = checks.next().await {
                if let Some(source) = candidate
                    && !result
                        .items
                        .iter()
                        .flatten()
                        .any(|other| other.url == source.url)
                {
                    result.items.push(Some(Arc::new(source)));
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(4), check).await;
        session.live.update(|j| j.note = None);
        result
    }

    pub fn len(&self) -> usize {
        self.items.iter().flatten().count()
    }

    // Give each source a chance. Once all are busy, a productive source
    // can immediately request another block on the connection it just freed.
    fn take(&mut self) -> (usize, Arc<Source>) {
        let n = self.items.len();
        if self.next >= n {
            while let Some(index) = self.ready.pop() {
                if let Some(source) = &self.items[index] {
                    return (index, source.clone());
                }
            }
        }
        loop {
            let index = self.next % n;
            self.next += 1;
            if let Some(source) = &self.items[index] {
                return (index, source.clone());
            }
        }
    }

    /// A busy mirror must not hold up a different origin with spare capacity.
    pub fn admit<'a>(&mut self, turn: &mut Turn<'a>) -> Option<(usize, Arc<Source>, Permit<'a>)> {
        let (index, source) = self.take();
        if let Some(slot) = turn.try_enter(&source.origin) {
            return Some((index, source, slot));
        }
        self.items.iter().enumerate().find_map(|(i, candidate)| {
            let fallback = candidate.as_ref()?;
            if fallback.origin == source.origin {
                return None;
            }
            let slot = turn.try_enter(&fallback.origin)?;
            Some((i, fallback.clone(), slot))
        })
    }

    pub fn has_spare(&self, turn: &Turn<'_>) -> bool {
        self.items
            .iter()
            .flatten()
            .any(|s| turn.has_spare(&s.origin))
    }

    pub fn prefer(&mut self, index: usize) {
        if self.items.len() > 1 && self.ready.len() < 16 {
            self.ready.push(index);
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

impl Source {
    async fn samples(&self, pool: &Pool, total: u64) -> Result<Vec<u8>> {
        const WINDOW: u64 = 4096;
        let mut sample = Vec::with_capacity(3 * WINDOW as usize);
        let mut turn = Turn::new(pool);
        for start in [0, (total - WINDOW) / 2, total - WINDOW] {
            let _slot = turn.enter(&self.origin).await;
            let end = start + WINDOW - 1;
            let mut resp = pool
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
