//! Exact, conditional byte ranges. Never fall back to an unrestricted GET,
//! even if the server ignores or rejects Range.
use super::{Entry, inputs};
use crate::{http::Pool, probe};
use anyhow::{Context, Result, ensure};
use reqwest::{
    Response, StatusCode,
    header::{CONTENT_RANGE, IF_RANGE, RANGE, RETRY_AFTER},
};
use sha2::{Digest, Sha256};
use std::{io, ops::Range};

pub(super) struct Remote<'a> {
    pub pool: &'a Pool,
    pub url: String,
    validator: String,
    pub size: u64,
    pub version: String,
}

impl<'a> Remote<'a> {
    async fn initial(pool: &Pool, url: &str, range: String) -> Result<Response> {
        pool.client
            .get(url)
            .header(RANGE, range)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Could not reach the ZIP server")
    }

    /// Discover size and validator while reading the end record (preview) or
    /// an exact local header (transfer). Some servers only support offsets.
    pub async fn open(
        pool: &'a Pool,
        url: &str,
        header: Option<Range<u64>>,
    ) -> Result<(Self, Vec<u8>)> {
        let spec = match &header {
            Some(r) => format!("bytes={}-{}", r.start, r.end - 1),
            None => "bytes=-22".into(),
        };
        let mut response = Self::initial(pool, url, spec).await?;
        let fallback = header.is_none()
            && !response.headers().contains_key(RETRY_AFTER)
            && matches!(
                response.status(),
                StatusCode::BAD_REQUEST | StatusCode::RANGE_NOT_SATISFIABLE | StatusCode::OK
            );
        if fallback {
            drop(response);
            response = Self::initial(pool, url, "bytes=0-0".into()).await?;
        }
        if response.status() != StatusCode::PARTIAL_CONTENT {
            if response.status().is_server_error() || response.status().is_client_error() {
                probe::check_range(&response, 0, 0, 0, None)?;
            }
            anyhow::bail!("The server must support byte ranges to select files inside a ZIP");
        }
        let size = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.rsplit_once('/'))
            .and_then(|(_, n)| n.trim().parse::<u64>().ok())
            .context("The ZIP server did not return a complete archive size")?;
        ensure!(
            (22..=i64::MAX as u64).contains(&size),
            "Invalid ZIP archive size"
        );
        let range = if fallback {
            0..1
        } else {
            header.unwrap_or(size - 22..size)
        };
        probe::check_range(&response, range.start, range.end - 1, size, None)?;
        let validator = probe::validator(response.headers()).context(
            "The ZIP server needs a strong ETag or a stable Last-Modified date to download individual files"
        )?;
        let target = response.url().as_str();
        // A signed redirect may rotate its query while retaining the same
        // origin, path and strong ETag. Keep the original query in all cases.
        let endpoint = if target != url && validator.starts_with('"') {
            target.split_once('?').map_or(target, |(base, _)| base)
        } else {
            target
        };
        let version = format!(
            "{:x}",
            Sha256::digest(format!("{url}\n{endpoint}\n{validator}\n{size}"))
        );
        let remote = Self {
            pool,
            url: target.to_string(),
            validator,
            size,
            version,
        };
        let mut bytes = remote.collect(response, range.end - range.start).await?;
        if fallback {
            bytes.clear(); // The one-byte probe isn't part of the tail.
        }
        Ok((remote, bytes))
    }

    pub fn direct_tag(self, url: &str) -> Option<String> {
        (self.url == url && self.validator.starts_with('"') && self.validator.len() <= 1024)
            .then_some(self.validator)
    }

    /// An exact match binds this validator to the same URL, archive version
    /// and local record. A missing or expired preview simply needs a new probe.
    pub fn from_preview(pool: &'a Pool, url: &str, entry: &Entry) -> Option<Self> {
        let validator = inputs()
            .iter()
            .find(|i| i.url == url && i.entries.get(entry.index) == Some(entry))?
            .tag
            .clone()?;
        Some(Self {
            pool,
            url: url.into(),
            validator,
            size: entry.archive,
            version: entry.version.clone(),
        })
    }

    async fn send(&self, range: &Range<u64>) -> Result<Response> {
        ensure!(
            range.start < range.end && range.end <= self.size,
            "Invalid ZIP byte range"
        );
        self.pool
            .client
            .get(&self.url)
            .header(RANGE, format!("bytes={}-{}", range.start, range.end - 1))
            .header(IF_RANGE, &self.validator)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Could not request part of the ZIP")
    }

    fn check(&self, response: &Response, range: &Range<u64>) -> Result<()> {
        probe::check_range(
            response,
            range.start,
            range.end - 1,
            self.size,
            Some(&self.validator),
        )?;
        ensure!(
            response.url().as_str() == self.url,
            "The ZIP redirected to a different file"
        );
        Ok(())
    }

    async fn collect(&self, response: Response, len: u64) -> Result<Vec<u8>> {
        ensure!(len <= super::MAX_DIRECTORY, "ZIP metadata exceeds 8 MiB");
        let mut data = Vec::with_capacity(len as usize);
        self.receive(response, len, |bytes| {
            data.extend_from_slice(bytes);
            Ok(())
        })
        .await?;
        Ok(data)
    }

    pub async fn bytes(&self, range: Range<u64>) -> Result<Vec<u8>> {
        let response = self.send(&range).await?;
        self.check(&response, &range)?;
        self.collect(response, range.end - range.start).await
    }

    pub async fn stream(
        &self,
        range: Range<u64>,
        write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let response = self.send(&range).await?;
        self.check(&response, &range)?;
        self.receive(response, range.end - range.start, write).await
    }

    /// A header can push an otherwise acceptable payload over a server's
    /// range limit. Split only on a direct rejection, before reading a byte.
    /// Never retry a malformed 206, ignored range, redirect or stream error.
    pub async fn try_combined(
        &self,
        range: Range<u64>,
        write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<bool> {
        let response = self.send(&range).await?;
        if response.url().as_str() == self.url
            && !response.headers().contains_key(RETRY_AFTER)
            && matches!(
                response.status(),
                StatusCode::BAD_REQUEST
                    | StatusCode::PAYLOAD_TOO_LARGE
                    | StatusCode::RANGE_NOT_SATISFIABLE
            )
        {
            return Ok(false);
        }
        self.check(&response, &range)?;
        self.receive(response, range.end - range.start, write)
            .await?;
        Ok(true)
    }

    async fn receive(
        &self,
        mut response: Response,
        mut remaining: u64,
        mut write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        while let Some(data) = response
            .chunk()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::UnexpectedEof, e.without_url()))
            .context("The ZIP connection closed unexpectedly")?
        {
            remaining = remaining
                .checked_sub(data.len() as u64)
                .context("The server sent more ZIP bytes than requested")?;
            let rate = self.pool.effective_rate();
            let quantum = if rate == 0 {
                128 * 1024
            } else {
                (rate / 100).clamp(32, 128 * 1024) as usize
            };
            for chunk in data.chunks(quantum) {
                self.pool.acquire(chunk.len()).await;
                write(chunk)?;
            }
        }
        if remaining != 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "The ZIP range was incomplete",
            )
            .into());
        }
        Ok(())
    }
}
