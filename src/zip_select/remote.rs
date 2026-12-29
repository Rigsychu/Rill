//! Exact, conditional byte ranges. Never fall back to an unrestricted GET,
//! even if the server ignores or rejects Range.
use crate::{http::Pool, probe};
use anyhow::{Context, Result, ensure};
use reqwest::{
    Response, StatusCode,
    header::{CONTENT_RANGE, IF_RANGE, RANGE},
};
use sha2::{Digest, Sha256};
use std::{io, ops::Range};

pub(super) struct Remote<'a> {
    pool: &'a Pool,
    url: String,
    validator: String,
    pub size: u64,
    pub version: String,
}

impl<'a> Remote<'a> {
    /// Probe with just one byte, or reuse the selected entry's header as the
    /// probe on resume. Bind each validator to this URL and redirect target.
    pub async fn open(pool: &'a Pool, url: &str, range: Range<u64>) -> Result<(Self, Vec<u8>)> {
        let response = pool
            .client
            .get(url)
            .header(RANGE, format!("bytes={}-{}", range.start, range.end - 1))
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Could not reach the ZIP server")?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            if response.status().is_server_error() || response.status().is_client_error() {
                probe::check_range(&response, range.start, range.end - 1, 0, None)?;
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
        probe::check_range(&response, range.start, range.end - 1, size, None)?;
        ensure!(
            (22..=i64::MAX as u64).contains(&size),
            "Invalid ZIP archive size"
        );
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
        let bytes = remote.collect(response, range.end - range.start).await?;
        Ok((remote, bytes))
    }

    async fn request(&self, range: &Range<u64>) -> Result<Response> {
        ensure!(
            range.start < range.end && range.end <= self.size,
            "Invalid ZIP byte range"
        );
        let response = self
            .pool
            .client
            .get(&self.url)
            .header(RANGE, format!("bytes={}-{}", range.start, range.end - 1))
            .header(IF_RANGE, &self.validator)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Could not request part of the ZIP")?;
        probe::check_range(
            &response,
            range.start,
            range.end - 1,
            self.size,
            Some(&self.validator),
        )?;
        ensure!(
            response.url().as_str() == self.url,
            "The ZIP redirected to a different file"
        );
        Ok(response)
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
        let response = self.request(&range).await?;
        self.collect(response, range.end - range.start).await
    }

    pub async fn stream(
        &self,
        range: Range<u64>,
        write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let response = self.request(&range).await?;
        self.receive(response, range.end - range.start, write).await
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
            let rate = self.pool.limiter.rate();
            let quantum = if rate == 0 {
                128 * 1024
            } else {
                (rate / 100).clamp(32, 128 * 1024) as usize
            };
            for chunk in data.chunks(quantum) {
                self.pool.limiter.acquire(chunk.len()).await;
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
