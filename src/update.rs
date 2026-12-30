//! Manual, public GitHub updates. The renderer can confirm an offer, but it
//! cannot choose a repository, a URL, an install directory or a launch command.
#[cfg_attr(unix, path = "update/unix.rs")]
mod install;
pub use install::{Staged, finish};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use url::Url;

pub const CHANGELOG: &str = include_str!("../CHANGELOG.md");
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/Rigsychu/Rill/releases/latest";
const REPO: &str = "https://github.com/Rigsychu/Rill";
#[cfg(windows)]
const CORE: &str = "Rill-Core-Windows-x64.zip";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const CORE: &str = "Rill-Core-Linux-x64.zip";
#[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
const CORE: &str = "Rill-Core-Linux-other.zip";
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const CORE: &str = "Rill-Core-macOS-arm64.zip";
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
const CORE: &str = "Rill-Core-macOS-x64.zip";
const SUMS: &str = "SHA256SUMS.txt";
const INVALID: &str = "GitHub returned an unexpected Rill release. Check again later.";
const INCOMPLETE: &str =
    "This release has no verified package for this platform. Check again later.";
const MISMATCH: &str =
    "The update did not match the published SHA-256 checksums. No files were installed.";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

fn version(raw: &str) -> Result<[u32; 3]> {
    let mut parts = raw.split('.');
    let mut number = [0; 3];
    for out in &mut number {
        let part = parts.next().context(INVALID)?;
        *out = part.parse().ok().context(INVALID)?;
        ensure!(out.to_string() == part, INVALID);
    }
    ensure!(parts.next().is_none(), INVALID);
    Ok(number)
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Release {
    fn number(&self) -> Result<&str> {
        ensure!(!self.draft && !self.prerelease, INVALID);
        let raw = self.tag_name.strip_prefix('v').context(INVALID)?;
        version(raw)?;
        ensure!(
            self.html_url == format!("{REPO}/releases/tag/v{raw}"),
            INVALID
        );
        Ok(raw)
    }

    fn asset(&self, name: &str, limit: u64) -> Result<&Asset> {
        let mut found = self.assets.iter().filter(|a| a.name == name);
        let file = found.next().context(INCOMPLETE)?;
        let expected = format!("{REPO}/releases/download/{}/{name}", self.tag_name);
        ensure!(
            found.next().is_none()
                && file.state == "uploaded"
                && file.browser_download_url == expected
                && (1..=limit).contains(&file.size),
            INCOMPLETE
        );
        file.hash()?;
        Ok(file)
    }

    fn package(&self) -> Result<(&Asset, &Asset)> {
        Ok((
            self.asset(CORE, 64 * 1024 * 1024)?,
            self.asset(SUMS, 16 * 1024)?,
        ))
    }

    fn offer(&self, current: &str) -> Result<Value> {
        let latest = self.number()?;
        if version(latest)? <= version(current)? {
            return Ok(json!({"latest": latest, "available": false}));
        }
        let (core, sums) = self.package()?;
        // Bind the confirmation to the bytes AND the release notes the user saw.
        let notes = self.body.as_deref().unwrap_or_default();
        let token =
            sha256(format!("{latest}\n{}\n{}\n{notes}", core.hash()?, sums.hash()?).as_bytes());
        Ok(
            json!({"latest":latest, "available":true, "size":core.size, "token":token,
            "notes":notes.chars().take(24_000).collect::<String>()}),
        )
    }
}

impl Asset {
    fn hash(&self) -> Result<&str> {
        let digest = self
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .context(INCOMPLETE)?;
        ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            INCOMPLETE
        );
        Ok(digest)
    }

    fn verify(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() as u64 == self.size && sha256(bytes).eq_ignore_ascii_case(self.hash()?),
            MISMATCH
        );
        Ok(())
    }
}

fn check_sums(sums: &[u8], expected: &str) -> Result<()> {
    let mut matches = std::str::from_utf8(sums)
        .ok()
        .context(MISMATCH)?
        .lines()
        .filter_map(|line| line.split_once("  "))
        .filter(|(_, name)| *name == CORE);
    let (digest, _) = matches.next().context(MISMATCH)?;
    ensure!(
        matches.next().is_none() && digest.eq_ignore_ascii_case(expected),
        MISMATCH
    );
    Ok(())
}

fn allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
}

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .user_agent(concat!("Rill/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() == 1
                && attempt.previous()[0].host_str() == Some("github.com")
                && allowed_redirect(attempt.url())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .context("Could not start the update checker")
}

// Do not surface a signed CDN redirect URL in errors or logs.
async fn get(
    client: &Client,
    url: &str,
    max: u64,
    deadline: Option<Duration>,
    mut progress: impl FnMut(u64),
) -> Result<Vec<u8>> {
    let mut request = client.get(url).header("Cache-Control", "no-cache");
    if let Some(limit) = deadline {
        request = request.timeout(limit);
    }
    let mut reply = request.send().await.map_err(|_| {
        anyhow::anyhow!("Could not reach GitHub. Check your connection and try again.")
    })?;
    match reply.status() {
        StatusCode::OK => (),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            bail!("GitHub limited update requests. Try again later.")
        }
        StatusCode::NOT_FOUND => bail!("The release is unavailable. Check again later."),
        code => bail!(
            "GitHub could not serve the update (HTTP {}). Try again later.",
            code.as_u16()
        ),
    }
    ensure!(reply.content_length().is_none_or(|n| n <= max), INVALID);
    let mut data = Vec::with_capacity(reply.content_length().unwrap_or(0) as usize);
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("The update download was interrupted. Try again."))?
    {
        ensure!(data.len() as u64 + chunk.len() as u64 <= max, INVALID);
        data.extend_from_slice(&chunk);
        progress(data.len() as u64);
    }
    Ok(data)
}

async fn latest(client: &Client) -> Result<Release> {
    let metadata = get(
        client,
        LATEST,
        512 * 1024,
        Some(Duration::from_secs(18)),
        |_| {},
    )
    .await?;
    serde_json::from_slice(&metadata).ok().context(INVALID)
}

pub async fn check() -> Result<Value> {
    let release = latest(&client()?).await?;
    let offer = release.offer(CURRENT)?;
    #[cfg(target_os = "linux")]
    if offer["available"] == true && system_install()? {
        let mut managed = offer;
        let deb = release.asset("Rill-Linux-x64.deb", 64 * 1024 * 1024)?;
        managed["size"] = json!(deb.size);
        managed["managed"] = json!(true);
        managed.as_object_mut().unwrap().remove("token");
        return Ok(managed);
    }
    Ok(offer)
}

#[cfg(target_os = "linux")]
pub fn system_install() -> Result<bool> {
    Ok(std::env::current_exe()? == std::path::Path::new("/opt/rill/Rill"))
}

async fn download(
    client: &Client,
    release: &Release,
    mut progress: impl FnMut(u64, u64),
) -> Result<Vec<u8>> {
    let (core, sums) = release.package()?;
    let list = get(
        client,
        &sums.browser_download_url,
        sums.size,
        Some(Duration::from_secs(20)),
        |_| {},
    )
    .await?;
    sums.verify(&list)?;
    check_sums(&list, core.hash()?)?;
    // The client's read timeout still bounds a stall. Do not abandon a
    // large update on a slow connection while the body keeps arriving.
    let bytes = get(
        client,
        &core.browser_download_url,
        core.size,
        None,
        |done| progress(done, core.size),
    )
    .await?;
    core.verify(&bytes)?;
    Ok(bytes)
}

pub async fn prepare(token: &str, mut progress: impl FnMut(u64, u64)) -> Result<Box<Staged>> {
    let client = client()?;
    let release = latest(&client).await?;
    ensure!(
        release.offer(CURRENT)?["token"].as_str() == Some(token),
        "The release has changed. Check for updates again before installing."
    );
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    ensure!(
        exe.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("Rill.exe")),
        "Start Rill.exe from its installed folder to update."
    );
    #[cfg(windows)]
    let root = exe
        .parent()
        .context("Missing installation folder")?
        .to_owned();
    #[cfg(unix)]
    let root = install::root(&exe)?;
    let bytes = download(&client, &release, &mut progress).await?;
    let expected = release.package()?.0.hash()?.to_owned();
    let version = release.number()?.to_owned();
    tokio::task::spawn_blocking(move || {
        Staged::new(&root, &bytes, &expected, &version).map(Box::new)
    })
    .await?
}

#[cfg(test)]
mod tests;
