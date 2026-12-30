//! Reconnect an expired direct link to its own validated checkpoint.
//! The old link remains usable until the replacement has been checked and
//! atomically saved with the queue. No signed URLs go into ranges.json.
use super::{
    Deserialize, Duration, IF_RANGE, Job, Plan, Pool, RANGE, Read, Result, Seek, SeekFrom,
    Serialize, ensure, fingerprint, open_regular, probe, resource_key, work,
};
use anyhow::Context;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Renewal {
    from: String,
    to: String,
    pub(crate) delivery: Option<Uuid>,
}

fn binding(key: &str, tag: &str, total: u64) -> String {
    fingerprint(&format!("{key}\n{tag}\n{total}"))
}

impl Renewal {
    pub(super) fn accepts(&self, key: &str, tag: &str, total: u64) -> bool {
        self.to == binding(key, tag, total)
    }

    pub(super) fn matches_previous(&self, plan: &Plan, key: &str, tag: &str, total: u64) -> bool {
        self.accepts(key, tag, total) && plan.matches(tag, total, &self.from)
    }
}

pub(crate) fn eligible(job: &Job) -> bool {
    matches!(
        job.status,
        crate::model::Status::Failed | crate::model::Status::Paused
    ) && job.quality.is_none()
        && job.torrent.is_none()
        && job.zip.is_none()
        && job.fusion.is_none()
        && job.done > 0
        && job.total.is_some_and(|n| job.done < n)
}

// Automatic matching may ignore a rotated signature, never an identifying
// query such as ?id= or a different host, port, protocol, or path.
fn automatic_key(url: &str) -> Option<(String, Vec<(String, String)>)> {
    let parsed = url::Url::parse(url).ok()?;
    let pairs = parsed
        .query_pairs()
        .filter(|(key, _)| {
            !matches!(
                key.to_ascii_lowercase().as_str(),
                "signature"
                    | "sig"
                    | "token"
                    | "expires"
                    | "expiry"
                    | "policy"
                    | "key-pair-id"
                    | "x-amz-signature"
                    | "x-amz-expires"
                    | "x-amz-date"
                    | "x-amz-security-token"
                    | "x-goog-signature"
                    | "x-goog-expires"
                    | "x-goog-date"
                    | "se"
                    | "st"
            )
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    Some((endpoint(url).to_string(), pairs))
}

fn endpoint(url: &str) -> &str {
    url.split_once('?').map_or(url, |v| v.0)
}

pub(crate) fn candidate(job: &Job, url: &str, size: u64) -> bool {
    job.expired
        && job.status == crate::model::Status::Failed
        && job.capture.is_some()
        && eligible(job)
        && job.total == Some(size)
        && automatic_key(&job.url).is_some_and(|key| Some(key) == automatic_key(url))
}

fn samples(job: &Job, plan: &Plan) -> Result<Vec<(u64, Vec<u8>)>> {
    let path = job.temp().join("download.part");
    ensure!(
        work::regular(&path)?
            && plan
                .identity
                .is_some_and(|id| { id[1..] != [0, 0] && work::file_id(&path).ok() == Some(id) }),
        "The partial file is missing or has been replaced"
    );
    let mut file = open_regular(&path)?;
    #[cfg(unix)]
    ensure!(
        plan.identity == Some(work::opened_file_id(&file)?),
        "The partial file was replaced while checking the new link"
    );
    ensure!(
        file.metadata()?.len() == plan.total,
        "Partial file size changed"
    );
    let saved = plan.saved.iter().sum::<u64>();
    ensure!(
        saved > 0 && saved < plan.total,
        "No incomplete download to resume"
    );
    // Take windows near the beginning, middle and end of the *written*
    // intervals. Unwritten gaps in a preallocated file are never sampled.
    let mut samples = Vec::new();
    for offset in [0, saved / 2, saved - 1] {
        let mut rem = offset;
        for (span, &written) in plan.spans.iter().zip(&plan.saved) {
            if rem >= written {
                rem -= written;
                continue;
            }
            let length = written.min(4096);
            let start = span.start + rem.min(written - length);
            if !samples.iter().any(|(n, _)| *n == start) {
                let mut bytes = vec![0; length as usize];
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut bytes)?;
                samples.push((start, bytes));
            }
            break;
        }
    }
    Ok(samples)
}

pub(crate) async fn verify(
    pool: &Pool,
    job: &Job,
    url: &str,
    ticket: Option<Uuid>,
) -> Result<Renewal> {
    ensure!(eligible(job), "Choose a paused or failed partial file");
    ensure!(
        !job.mirrors.iter().any(|m| m == url) && !crate::quality::supported(url),
        "Choose a new direct download link"
    );
    ensure!(
        !job.url.starts_with("https:") || url.starts_with("https:"),
        "Choose an HTTPS link"
    );
    let limit = if ticket.is_some() {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(15)
    };
    tokio::time::timeout(limit, async {
        let meta = probe::probe(&pool.client, url).await?;
        let tag = meta
            .validator
            .filter(|tag| tag.starts_with('"'))
            .context("A strong ETag is required to reuse a partial file")?;
        let total = meta
            .total
            .filter(|&n| meta.ranges && Some(n) == job.total)
            .context("The new link must support ranges and have the same file size")?;
        job.capture
            .unwrap_or(crate::model::Capture { size: Some(total) })
            .check(meta.mime.as_deref(), Some(total))?;
        let side = job.temp().join("ranges.json");
        ensure!(
            work::regular(&side)?,
            "No saved resume points for this file"
        );
        let plan = Plan::load(&side).context("Could not read the saved resume points")?;
        let direct = endpoint(&job.url) == endpoint(&meta.final_url)
            && plan.matches(&tag, total, &resource_key(&job.url, &job.url, &tag));
        let previous = resource_key(&job.url, &meta.final_url, &tag);
        let still_bound = job.renewal.as_ref().is_some_and(|proof| {
            proof.matches_previous(&plan, &previous, &tag, total)
                || (endpoint(&job.url) == endpoint(&meta.final_url)
                    && proof.matches_previous(&plan, &fingerprint(&job.url), &tag, total))
        });
        ensure!(
            direct || plan.matches(&tag, total, &previous) || still_bound,
            "The file path or version has changed. Your saved progress was kept."
        );
        let new_key = resource_key(url, &meta.final_url, &tag);
        for (start, bytes) in samples(job, &plan)? {
            let end = start + bytes.len() as u64 - 1;
            let mut response = pool
                .client
                .get(&meta.final_url)
                .header(RANGE, format!("bytes={start}-{end}"))
                .header(IF_RANGE, &tag)
                .send()
                .await
                .map_err(reqwest::Error::without_url)?;
            probe::check_range(&response, start, end, total, Some(&tag))?;
            ensure!(
                response.url().as_str() == meta.final_url,
                "The new link changed during validation"
            );
            let mut pos = 0;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(reqwest::Error::without_url)?
            {
                ensure!(
                    bytes.get(pos..pos + chunk.len()) == Some(chunk.as_ref()),
                    "The new file differs from the saved bytes. Your progress was kept."
                );
                pool.limiter.acquire(chunk.len()).await;
                pos += chunk.len();
            }
            ensure!(
                pos == bytes.len(),
                "Incomplete response while checking the new link"
            );
        }
        Ok(Renewal {
            from: plan.resource,
            to: binding(&new_key, &tag, total),
            delivery: ticket.or_else(|| job.renewal.as_ref().and_then(|r| r.delivery)),
        })
    })
    .await
    .context("Checking the new link timed out. Your saved progress was kept.")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_match_retains_identity_parameters() {
        let old = automatic_key("https://example.org/a?id=10&X-Amz-Signature=previous&Expires=123");
        assert_eq!(
            old,
            automatic_key("https://example.org/a?id=10&X-Amz-Signature=next&Expires=321")
        );
        for different in [
            "https://example.org/a?id=11",
            "http://example.org/a?id=10",
            "https://example.org/b?id=10",
            "https://other.org/a?id=10",
            "https://example.org/a?id=10&v=2",
        ] {
            assert_ne!(old, automatic_key(different));
        }
    }
}
