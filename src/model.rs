use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

use crate::{checksum, destination, links, names, quality};

const MAX_CONCURRENT: usize = 12;

// Match the editor in extension/themes.js. Persist plain RGB values only. Switching
// back to a preset leaves the user's last custom palette available.
pub(crate) const PALETTE_KEYS: [&str; 14] = [
    "base",
    "surface",
    "text",
    "accent",
    "panel",
    "hover",
    "hairline",
    "border",
    "muted",
    "subtle",
    "accentText",
    "success",
    "caution",
    "error",
];

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// The native window and tray also exist when there's no WebView.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeColors {
    pub base: [u8; 3],
    pub accent: [u8; 3],
    pub ink: [u8; 3],
}

impl ThemeColors {
    fn new(base: u32, accent: u32, ink: u32) -> Self {
        let rgb = |n: u32| [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        Self {
            base: rgb(base),
            accent: rgb(accent),
            ink: rgb(ink),
        }
    }

    pub fn from_hex(base: &str, accent: &str, ink: &str) -> Option<Self> {
        fn parse(s: &str) -> Option<u32> {
            let hex = s.strip_prefix('#')?;
            if hex.len() != 6 || !hex.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()
        }
        Some(Self::new(parse(base)?, parse(accent)?, parse(ink)?))
    }

    pub fn background(self) -> (u8, u8, u8, u8) {
        let [r, g, b] = self.base;
        (r, g, b, 255)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileIcons {
    #[default]
    Outline,
    Matte,
    Violet,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Labs {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub smart_ranges: bool,
    pub memory: bool,
    pub predictive: bool,
    pub endgame: bool,
    pub disk: bool,
    pub shadow: bool,
    pub protocols: bool,
    pub interfaces: Vec<String>,
    pub secondary_mib: u32,
    /// Target additional round trip delay. Zero disables latency control.
    pub gaming_ms: u32,
}

impl Labs {
    fn valid(&self) -> bool {
        (self.gaming_ms == 0 || (5..=250).contains(&self.gaming_ms))
            && (self.interfaces.is_empty()
                || (self.interfaces.len() == 2
                    && self.secondary_mib > 0
                    && self.interfaces[0] != self.interfaces[1]
                    && self.interfaces.iter().all(|s| {
                        s.parse::<std::net::IpAddr>().is_ok_and(|ip| {
                            !ip.is_unspecified()
                                && !ip.is_loopback()
                                && !ip.is_multicast()
                                && ip.to_string() == *s
                        })
                    })))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub labs: Labs,
    pub folder: PathBuf,
    pub rules: Vec<crate::routing::Rule>,
    pub concurrent: usize,
    pub connections: usize,
    /// Check public sites for alternate copies when starting a direct transfer.
    pub auto_mirrors: bool,
    pub retries: u32,
    /// Bytes per second for the shared HTTP pool. Zero is unlimited.
    pub limit: u64,
    pub auto_resume: bool,
    pub tray: bool,
    pub notifications: bool,
    pub keep_awake: bool,
    pub torrent_upload: bool,
    pub torrent_limit: u64,
    pub theme: String,
    pub file_icons: FileIcons,
    pub palette: BTreeMap<String, String>,
}
impl Default for Settings {
    fn default() -> Self {
        let mut folder = destination::default_folder();
        let mut labs = Labs::default();
        if cfg!(rill_labs_preview) {
            folder.push(crate::APP_NAME);
            labs.smart_ranges = true;
            labs.predictive = true;
            labs.disk = true;
            labs.shadow = true;
        }
        Self {
            folder,
            labs,
            rules: Vec::new(),
            concurrent: 3,
            connections: 8,
            auto_mirrors: true,
            retries: 3,
            limit: 0,
            auto_resume: true,
            tray: !cfg!(rill_labs_preview),
            notifications: true,
            keep_awake: false,
            torrent_upload: false,
            torrent_limit: 256 * 1024,
            theme: "obsidian".into(),
            file_icons: FileIcons::default(),
            palette: BTreeMap::new(),
        }
    }
}
impl Settings {
    pub(crate) fn valid_palette(&self) -> bool {
        self.palette.is_empty()
            || (self.palette.len() == PALETTE_KEYS.len()
                && PALETTE_KEYS.iter().all(|&key| {
                    self.palette.get(key).is_some_and(|hex| {
                        hex.len() == 7
                            && hex.starts_with('#')
                            && hex.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
                    })
                }))
    }

    /// Base, accent and accent text from extension/themes.js, including tray-only startup.
    pub fn theme_colors(&self, system_light: bool) -> Option<ThemeColors> {
        let theme = match self.theme.as_str() {
            "system" if system_light => "light",
            "system" => "dark",
            name => name,
        };
        Some(match theme {
            "dark" => ThemeColors::new(0x090d15, 0x4bd6ff, 0x04141e),
            "light" => ThemeColors::new(0xffffff, 0x0b5bd8, 0xffffff),
            "blurple" => ThemeColors::new(0x1e1f26, 0x5762ec, 0xffffff),
            "harbor" => ThemeColors::new(0x131a24, 0x62b8ee, 0x06182a),
            "vice" => ThemeColors::new(0x0c0814, 0xff4f93, 0x24020f),
            "inlet" => ThemeColors::new(0x081512, 0xf0ab3f, 0x1f1302),
            "ember" => ThemeColors::new(0x100e0c, 0xff7a1f, 0x1f0d00),
            "paper" => ThemeColors::new(0xfaf6ee, 0x9c4221, 0xfffaf2),
            "obsidian" => ThemeColors::new(0x0b0b0c, 0xe6e6ea, 0x111113),
            "ocean" => ThemeColors::new(0x06131c, 0x1fe0cc, 0x02201d),
            "custom" => ThemeColors::from_hex(
                self.palette.get("base")?,
                self.palette.get("accent")?,
                self.palette.get("accentText")?,
            )?,
            _ => return None,
        })
    }

    /// Use only when opening a saved queue. New settings remain strictly validated.
    pub(crate) fn restore(value: serde_json::Value) -> (Self, bool) {
        // Queues from before theme settings existed used the original dark palette.
        let mut settings = Self {
            theme: "dark".into(),
            ..Self::default()
        };
        let mut adjusted = !value.is_object();
        macro_rules! read {
            ($field:ident) => {
                if let Some(raw) = value.get(stringify!($field)) {
                    match serde_json::from_value(raw.clone()) {
                        Ok(v) => settings.$field = v,
                        Err(_) => adjusted = true,
                    }
                }
            };
        }
        read!(folder);
        read!(labs);
        if !settings.labs.valid() {
            settings.labs = Labs::default();
            adjusted = true;
        }
        if let Some(raw) = value.get("rules") {
            let (rules, repaired) = crate::routing::restore(raw);
            settings.rules = rules;
            adjusted |= repaired;
        }
        read!(concurrent);
        read!(connections);
        read!(auto_mirrors);
        read!(retries);
        read!(limit);
        read!(auto_resume);
        read!(tray);
        read!(notifications);
        read!(keep_awake);
        read!(torrent_upload);
        read!(torrent_limit);
        read!(theme);
        read!(file_icons);
        read!(palette);
        if destination::check_syntax(&settings.folder).is_err() {
            settings.folder = Self::default().folder;
            adjusted = true;
        }
        if settings.validate_limits().is_err() {
            settings.concurrent = settings.concurrent.clamp(1, MAX_CONCURRENT);
            settings.connections = settings.connections.clamp(1, 16);
            settings.retries = settings.retries.min(10);
            if settings.torrent_limit != 0
                && !(16_384..=1_073_741_824).contains(&settings.torrent_limit)
            {
                settings.torrent_upload = false;
                settings.torrent_limit = 256 * 1024;
            }
            if settings.limit > 0 {
                settings.limit = settings.limit.clamp(1024, 10_737_418_240);
            }
            if !settings.valid_palette() {
                settings.palette.clear();
            }
            if settings.theme_colors(false).is_none() {
                settings.theme = "dark".into();
            }
            adjusted = true;
        }
        (settings, adjusted)
    }
    pub fn validate(&self) -> Result<()> {
        self.validate_limits()?;
        crate::routing::validate(&self.rules)?;
        destination::validate(&self.folder)
    }
    pub fn validate_limits(&self) -> Result<()> {
        ensure!(
            self.labs.valid(),
            "Check your latency target, network interfaces and data budget"
        );
        crate::routing::check_syntax(&self.rules)?;
        ensure!(
            (1..=MAX_CONCURRENT).contains(&self.concurrent),
            "Choose 1–{MAX_CONCURRENT} simultaneous downloads"
        );
        ensure!(
            (1..=16).contains(&self.connections),
            "Choose 1–16 connections per download"
        );
        ensure!(self.retries <= 10, "Choose at most 10 retries");
        ensure!(
            self.torrent_limit == 0 || (16_384..=1_073_741_824).contains(&self.torrent_limit),
            "Choose at least 16 KB/s and at most 1 GB/s for torrent uploads, or zero for unlimited"
        );
        ensure!(
            self.limit == 0 || (1024..=10_737_418_240).contains(&self.limit),
            "Use a speed limit between 1 KB/s and 10 GB/s"
        );
        ensure!(
            self.valid_palette(),
            "Choose all fourteen palette colors as #RRGGBB"
        );
        ensure!(
            self.theme_colors(false).is_some(),
            "Choose a theme or complete the custom palette"
        );
        Ok(())
    }
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Scheduled,
    Connecting,
    Downloading,
    Retrying,
    Verifying,
    Pausing,
    Paused,
    Failed,
    Completed,
}
impl Status {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Downloading | Self::Retrying | Self::Verifying | Self::Pausing
        )
    }
}

#[derive(Default, Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Add {
    pub fusion: Option<crate::fusion::Plan>,
    pub deadline: Option<u64>,
    pub urls: String,
    pub batch_limit: Option<usize>,
    pub filenames: BTreeMap<String, String>,
    pub speed_limit: u64,
    pub mirrors: Vec<String>,
    pub media: Option<crate::media::Options>,
    pub zip: Option<crate::zip_select::Selection>,
    pub torrent_files: Option<Vec<usize>>,
    pub torrent_ticket: Option<Uuid>,
    pub torrent_upload: Option<bool>,
    pub folder: Option<PathBuf>,
    pub filename: Option<String>,
    pub sha256: Option<String>,
    pub scheduled: Option<u64>,
    pub paused: bool,
    pub quality: Option<String>,
    #[serde(skip)]
    pub capture: Option<Capture>,
    #[serde(skip)]
    pub source_page: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Capture {
    pub size: Option<u64>,
}
impl Capture {
    pub fn check(&self, mime: Option<&str>, total: Option<u64>) -> Result<()> {
        ensure!(
            !mime.is_some_and(|s| s.eq_ignore_ascii_case("text/html")
                || s.eq_ignore_ascii_case("application/xhtml+xml")),
            "This download returned a web page. Try the original link in your browser."
        );
        ensure!(
            self.size.zip(total).is_none_or(|(a, b)| a == b),
            "The file size no longer matches the browser download"
        );
        Ok(())
    }
}

/// Every multi-file submission has a stable group for completion notices.
/// A zero limit follows the current queue setting, including through restarts.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Batch {
    pub id: Uuid,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fusion: Option<crate::fusion::Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extract_zip: bool,
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<Batch>,
    #[serde(default, skip_serializing_if = "is_unlimited")]
    pub speed_limit: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_page: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<crate::media::Options>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zip: Option<crate::zip_select::Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torrent: Option<crate::torrent::Info>,
    pub url: String,
    pub folder: PathBuf,
    pub name: String,
    pub custom_name: bool,
    pub category: String,
    pub status: Status,
    pub created: u64,
    pub scheduled: Option<u64>,
    pub finished: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub eta: Option<u64>,
    pub error: Option<String>,
    pub note: Option<String>,
    pub quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<Capture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_height: Option<u32>,
    pub expected: Option<String>,
    pub sha256: Option<String>,
    pub connections: usize,
    #[serde(default)]
    pub assists: usize,
    #[serde(default)]
    pub matched_mirrors: usize,
    /// A failed mixed-file checksum forces this job to stay on the original
    /// source, even across a pause or a deferred retry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary_only: bool,
    #[serde(default)]
    pub expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewal: Option<crate::http::renewal::Renewal>,
    pub resumable: bool,
    #[serde(default)]
    pub parts: Vec<f32>,
}
fn is_unlimited(rate: &u64) -> bool {
    *rate == 0
}

pub(crate) fn validate_speed_limit(rate: u64, torrent: bool) -> Result<()> {
    ensure!(
        rate == 0 || (1024..=10_737_418_240).contains(&rate),
        "Use a speed limit between 1 KB/s and 10 GB/s, or zero for unlimited"
    );
    ensure!(
        !torrent || rate == 0 || (16_384..=u64::from(u32::MAX)).contains(&rate),
        "Use 16 KB/s to 4,194,303 KB/s for a torrent, or zero for unlimited"
    );
    Ok(())
}

impl Job {
    pub(crate) fn validate_saved(&mut self) -> Result<()> {
        if let Some(batch) = self.batch {
            ensure!(batch.limit <= MAX_CONCURRENT, "Invalid saved batch limit");
        }
        validate_speed_limit(self.speed_limit, self.torrent.is_some())?;
        self.source_page = self
            .source_page
            .take()
            .filter(|_| self.capture.is_some() && self.status != Status::Completed)
            .and_then(|page| links::source_page(&page, &self.url));
        if let Some(media) = &self.media {
            media.validate(self.quality.as_deref())?;
        }
        if let Some(entry) = &self.zip {
            ensure!(
                self.torrent.is_none()
                    && self.quality.is_none()
                    && self.expected.is_none()
                    && self.capture.is_none()
                    && !self.custom_name,
                "Invalid saved ZIP selection"
            );
            entry.validate()?;
        }
        if !self.mirrors.is_empty() {
            ensure!(
                self.torrent.is_none() && self.quality.is_none() && self.zip.is_none(),
                "Invalid saved mirrors"
            );
            self.mirrors = normalize_mirrors(&self.url, &self.mirrors)?;
        }
        if let Some(info) = &mut self.torrent {
            let (url, hash, _) = crate::torrent::magnet(&self.url)?;
            ensure!(
                hash == info.hash
                    && self.expected.is_none()
                    && self.capture.is_none()
                    && self.quality.is_none()
                    && !self.custom_name,
                "Invalid saved torrent"
            );
            self.url = url;
            info.up_speed = 0;
        } else {
            self.url = links::normalize(&self.url)?;
        }
        destination::check_syntax(&self.folder)?;
        ensure!(
            !self.id.is_nil() && names::sanitize(&self.name) == self.name,
            "Invalid stored file name or ID"
        );
        if let Some(q) = &self.quality {
            ensure!(quality::supported(&self.url), "Invalid saved video page");
            quality::parse_quality(q)?;
        }
        if let Some(hash) = &self.expected {
            self.expected = Some(checksum::normalize(hash)?);
        }
        Ok(())
    }
    pub fn path(&self) -> PathBuf {
        self.folder.join(names::sanitize(&self.name))
    }
    pub fn temp(&self) -> PathBuf {
        crate::work::staging_path(&self.folder, self.id)
    }
    pub fn set_name(&mut self, name: String) {
        self.category = names::category(&name).into();
        self.name = name;
    }
    pub fn stop(&mut self, status: Status) {
        self.status = status;
        if status != Status::Queued {
            self.retry_at = None;
        }
        if let Some(info) = &mut self.torrent {
            info.up_speed = 0;
        }
        self.eta = None;
        self.speed = 0;
        self.connections = 0;
        self.note = None;
    }
}
fn normalize_mirrors(url: &str, mirrors: &[String]) -> Result<Vec<String>> {
    ensure!(
        mirrors.len() <= 4,
        "Use at most four alternate download links"
    );
    let mut result = Vec::new();
    for mirror in mirrors {
        let link = links::normalize(mirror)?;
        ensure!(
            !quality::supported(&link) && link != url && !result.contains(&link),
            "Provide a different direct link for each mirror"
        );
        ensure!(
            !url.starts_with("https:") || link.starts_with("https:"),
            "Use HTTPS mirrors for an HTTPS download"
        );
        result.push(link);
    }
    Ok(result)
}

impl Add {
    pub fn prepare(mut self, settings: &Settings) -> Result<Vec<Job>> {
        let torrent = crate::torrent::draft(&self.urls, self.torrent_ticket, self.torrent_files)?;
        let urls = if let Some(item) = &torrent {
            ensure!(
                self.quality.is_none()
                    && self.capture.is_none()
                    && self.sha256.as_ref().is_none_or(|s| s.trim().is_empty())
                    && self.filename.as_ref().is_none_or(|s| s.trim().is_empty()),
                "Torrents use names and piece checksums from their metadata"
            );
            vec![item.url.clone()]
        } else {
            ensure!(
                self.torrent_upload.is_none(),
                "Only a torrent can change upload permission"
            );
            links::parse_batch(&self.urls)?
        };
        ensure!(!urls.is_empty(), "Enter a download link");
        validate_speed_limit(self.speed_limit, torrent.is_some())?;
        if let Some(limit) = self.batch_limit {
            ensure!(
                (1..=MAX_CONCURRENT).contains(&limit),
                "Choose 1 to {MAX_CONCURRENT} downloads at once"
            );
        }
        let mut filenames = BTreeMap::new();
        if !self.filenames.is_empty() {
            ensure!(
                torrent.is_none() && self.zip.is_none() && self.filenames.len() <= urls.len(),
                "Choose names only for the selected direct links"
            );
            let members: std::collections::HashSet<_> = urls.iter().collect();
            for (raw, name) in self.filenames {
                let url = links::normalize(&raw)?;
                ensure!(
                    members.contains(&url) && !quality::supported(&url),
                    "Choose names only for the selected direct links"
                );
                ensure!(
                    !name.is_empty() && name == names::sanitize(&name),
                    "Choose a valid Windows file name without a path"
                );
                ensure!(
                    filenames.insert(url, name).is_none(),
                    "Choose one name per download"
                );
            }
        }
        let mut checked = std::collections::HashSet::new();
        let custom = self
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(name) = custom {
            ensure!(
                name == names::sanitize(name),
                "Choose a valid Windows file name without a path"
            );
        }
        let mut expected = self
            .sha256
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(checksum::normalize)
            .transpose()?;
        ensure!(
            urls.len() == 1 || (expected.is_none() && custom.is_none()),
            "Custom names and checksums need a single link"
        );
        let mirrors = normalize_mirrors(&urls[0], &self.mirrors)?;
        let direct = urls.len() == 1
            && torrent.is_none()
            && self.quality.is_none()
            && !quality::supported(&urls[0])
            && self.media.is_none();
        let mut mapped_size = None;
        if let Some(plan) = &mut self.fusion {
            ensure!(
                direct && self.zip.is_none() && self.capture.is_none(),
                "Fusion needs a single direct file link"
            );
            let summary = plan.pin()?;
            ensure!(
                expected.as_ref().is_none_or(|h| h == &summary.sha256),
                "The checksum doesn't match the block map"
            );
            expected = Some(summary.sha256);
            mapped_size = Some(summary.size);
        }
        if let Some(deadline) = self.deadline {
            ensure!(
                deadline > self.scheduled.unwrap_or_default().max(now())
                    && deadline <= 253_402_300_799_000,
                "Choose a deadline after the start time"
            );
            ensure!(
                direct && self.zip.is_none(),
                "Choose a single direct download for deadline mode"
            );
        }
        ensure!(
            mirrors.is_empty() || direct,
            "Mirrors require one direct file link"
        );
        let items = if let Some(selection) = &self.zip {
            ensure!(
                direct
                    && mirrors.is_empty()
                    && expected.is_none()
                    && custom.is_none()
                    && self.capture.is_none(),
                "Choose a single ZIP link without a custom name, checksum or mirrors"
            );
            let entries = crate::zip_select::selected(&urls[0], selection)?;
            ensure!(!entries.is_empty(), "Choose a file in the ZIP");
            entries
                .into_iter()
                .map(|entry| (urls[0].clone(), Some(entry)))
                .collect::<Vec<_>>()
        } else {
            urls.into_iter().map(|url| (url, None)).collect()
        };
        // Group the actual outputs, including chosen ZIP members and playlists.
        let batch = (items.len() > 1).then(|| Batch {
            id: Uuid::new_v4(),
            limit: self.batch_limit.unwrap_or(0).min(items.len()),
        });
        let created = now();
        let scheduled = self.scheduled.filter(|&time| time > created);
        let status = if self.paused {
            Status::Paused
        } else if scheduled.is_some() {
            Status::Scheduled
        } else {
            Status::Queued
        };
        let route = crate::routing::resolver(settings);
        // One selection applies to all video pages in a mixed list. Direct
        // files in that list still go through the regular HTTP engine.
        let video_batch = self.quality.is_some()
            && items.len() > 1
            && items.iter().any(|(url, _)| quality::supported(url));
        items
            .into_iter()
            .map(|(url, zip)| {
                let custom = custom.or_else(|| filenames.get(&url).map(String::as_str));
                let source_page = self
                    .source_page
                    .as_deref()
                    .filter(|_| self.capture.is_some())
                    .and_then(|page| links::source_page(page, &url));
                ensure!(
                    quality::playlist_url(&url).is_none() || quality::supported(&url),
                    "Choose the videos from the playlist first"
                );
                let quality = match (quality::supported(&url), self.quality.as_deref()) {
                    (true, q) => {
                        let q = q.unwrap_or("best");
                        quality::parse_quality(q)?;
                        ensure!(
                            expected.is_none(),
                            "SHA-256 comparison is available for direct downloads"
                        );
                        Some(q.to_owned())
                    }
                    (false, Some(_)) if !video_batch => {
                        anyhow::bail!("A video quality needs a YouTube or X post URL")
                    }
                    (false, _) => None,
                };
                if let Some(media) = &self.media {
                    media.validate(quality.as_deref())?;
                }
                let name = torrent
                    .as_ref()
                    .map(|t| t.name.clone())
                    .or_else(|| zip.as_ref().map(|e| e.name.clone()))
                    .or_else(|| custom.map(String::from))
                    .unwrap_or_else(|| {
                        if let Some(q) = &quality {
                            let ext = match q.as_str() {
                                "gif" => "gif",
                                "audio" => "m4a",
                                _ => "mp4",
                            };
                            let source = if url::Url::parse(&url)
                                .ok()
                                .and_then(|v| v.host_str().map(|h| h.contains("youtu")))
                                .unwrap_or(false)
                            {
                                "YouTube"
                            } else {
                                "X"
                            };
                            format!("{source} clip.{ext}")
                        } else {
                            names::from_url(&url)
                        }
                    });
                let category = names::category(&name);
                let folder = self
                    .folder
                    .clone()
                    .or_else(|| route(&url, category))
                    .unwrap_or_else(|| settings.folder.clone());
                if checked.insert(folder.clone()) {
                    destination::validate(&folder)?;
                }
                let total = zip
                    .as_ref()
                    .map(|z| z.compressed)
                    .or_else(|| torrent.as_ref().and_then(|t| t.size));
                Ok(Job {
                    fusion: self.fusion.clone(),
                    deadline: self.deadline,
                    recipe_root: None,
                    extract_zip: false,
                    id: Uuid::new_v4(),
                    batch,
                    speed_limit: self.speed_limit,
                    source_page,
                    mirrors: mirrors.clone(),
                    media: self.media.clone(),
                    zip,
                    torrent: torrent.as_ref().map(|item| item.info.clone()),
                    url,
                    folder,
                    category: category.into(),
                    name,
                    custom_name: custom.is_some(),
                    created,
                    scheduled,
                    status,
                    finished: None,
                    retry_at: None,
                    done: 0,
                    total: mapped_size.or(total),
                    speed: 0,
                    eta: None,
                    error: None,
                    note: None,
                    quality,
                    capture: self.capture,
                    media_height: None,
                    expected: expected.clone(),
                    sha256: None,
                    connections: 0,
                    assists: 0,
                    matched_mirrors: 0,
                    primary_only: false,
                    expired: false,
                    renewal: None,
                    resumable: false,
                    parts: vec![],
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Queue {
    pub settings: Settings,
    #[serde(serialize_with = "crate::privacy::jobs::serialize")]
    pub jobs: Vec<Job>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "crate::privacy::jobs::serialize"
    )]
    pub(crate) cleanup: Vec<crate::work::Cleanup>,
    #[serde(skip)]
    pub(crate) recovery: Recovery,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Recovery {
    pub legacy: bool,
    pub adjusted: bool,
    pub skipped: usize,
    pub cleanup_invalid: bool,
}

/// The transfer task owns updates. The queue actor takes brief snapshots and
/// never holds this lock during disk or network I/O.
#[derive(Clone)]
pub struct Live {
    job: Arc<Mutex<Job>>,
    pub(crate) connections: crate::http::Connections,
}
impl Live {
    pub fn new(job: Job) -> Self {
        Self {
            job: Arc::new(Mutex::new(job)),
            connections: Default::default(),
        }
    }
    pub fn get(&self) -> Job {
        self.job.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn update(&self, f: impl FnOnce(&mut Job)) {
        f(&mut self.job.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_queues_use_the_builds_folder_tray_and_transfer_defaults() {
        let settings = Queue::default().settings;
        let preview = cfg!(rill_labs_preview);
        let mut folder = destination::default_folder();
        if preview {
            folder.push("Rill Labs");
        }
        assert_eq!(settings.folder, folder);
        assert_eq!(settings.tray, !preview);
        assert_eq!(
            settings.labs,
            Labs {
                smart_ranges: preview,
                predictive: preview,
                disk: preview,
                shadow: preview,
                ..Labs::default()
            }
        );
    }

    #[test]
    fn invalid_folder_restores_the_build_default_without_changing_saved_preferences() {
        let (settings, repaired) = Settings::restore(serde_json::json!({
            "folder": "relative/path", "tray": true, "labs": {}
        }));
        assert!(repaired);
        assert_eq!(settings.folder, Settings::default().folder);
        assert!(settings.tray);
        assert_eq!(settings.labs, Labs::default());
    }

    #[test]
    fn mirror_discovery_is_backward_compatible_and_restores_explicit_opt_out() {
        let (old, repaired) = Settings::restore(serde_json::json!({"connections":16}));
        assert!(old.auto_mirrors && !repaired);
        assert_eq!(old.connections, 16);
        let (custom, repaired) = Settings::restore(serde_json::json!({"auto_mirrors":false}));
        assert!(!custom.auto_mirrors && !repaired);
        let saved = serde_json::to_value(custom).unwrap();
        assert!(!Settings::restore(saved).0.auto_mirrors);
    }

    #[test]
    fn file_icons_preserve_existing_themes_and_default_to_outline() {
        let fresh = Settings::default();
        assert_eq!(fresh.theme, "obsidian");
        assert_eq!(fresh.file_icons, FileIcons::Outline);
        assert_eq!(Settings::restore(serde_json::json!({})).0.theme, "dark");
        let (older, adjusted) = Settings::restore(serde_json::json!({"theme":"obsidian"}));
        assert!(!adjusted);
        assert_eq!(older.file_icons, FileIcons::Outline);
        for style in [FileIcons::Outline, FileIcons::Matte, FileIcons::Violet] {
            let mut saved = serde_json::to_value(&older).unwrap();
            saved["file_icons"] = serde_json::to_value(style).unwrap();
            let (settings, adjusted) = Settings::restore(saved);
            assert!(!adjusted);
            assert_eq!(settings.theme, "obsidian");
            assert_eq!(settings.file_icons, style);
        }
        let (repaired, adjusted) = Settings::restore(serde_json::json!({"file_icons":"unknown"}));
        assert!(adjusted);
        assert_eq!(repaired.file_icons, FileIcons::Outline);
    }

    #[test]
    fn themes_preserve_saved_colors_and_existing_download_preferences() {
        for id in [
            "dark", "light", "system", "blurple", "harbor", "vice", "inlet", "ember", "paper",
            "obsidian", "ocean",
        ] {
            let (settings, repaired) =
                Settings::restore(serde_json::json!({"theme": id, "connections":16}));
            assert!(!repaired);
            assert_eq!(settings.theme, id);
            assert!(settings.palette.is_empty());
            settings.validate_limits().unwrap();
        }
        let mut settings = Settings {
            theme: "custom".into(),
            connections: 16,
            torrent_limit: 512 * 1024,
            palette: PALETTE_KEYS
                .into_iter()
                .map(|key| (key.to_string(), "#00aAfF".into()))
                .collect(),
            ..Default::default()
        };
        for id in ["custom", "paper", "system", "custom"] {
            settings.theme = id.to_owned();
            let (restored, repaired) = Settings::restore(serde_json::to_value(&settings).unwrap());
            assert!(!repaired);
            assert_eq!(restored.theme, id);
            assert_eq!(restored.palette, settings.palette);
            assert_eq!(
                (restored.connections, restored.torrent_limit),
                (16, 512 * 1024)
            );
        }
    }

    #[test]
    fn malformed_appearance_is_repaired_only_on_restore() {
        let mut settings = Settings {
            theme: "custom".into(),
            connections: 13,
            ..Default::default()
        };
        assert!(settings.validate_limits().is_err());
        let colors = PALETTE_KEYS
            .into_iter()
            .map(|k| (k.to_owned(), "#122334".to_owned()))
            .collect::<BTreeMap<_, _>>();
        for value in [
            "",
            "#fff",
            "#00ff88ff",
            "000000",
            "#abcXYZ",
            " #122334",
            "#123456\n",
            "var(--bg)",
        ] {
            settings.palette = colors.clone();
            settings.palette.insert("base".into(), value.into());
            assert!(settings.validate_limits().is_err());
            let (fixed, repaired) = Settings::restore(serde_json::to_value(&settings).unwrap());
            assert!(repaired && fixed.palette.is_empty());
            assert_eq!(fixed.theme, "dark");
            assert_eq!(fixed.connections, 13);
            fixed.validate_limits().unwrap();
        }
        settings.palette = colors;
        settings.palette.remove("accent");
        assert!(settings.validate_limits().is_err());
        settings.palette.insert("unknown".into(), "#ffffff".into());
        settings.theme = "blurple".into();
        assert!(settings.validate_limits().is_err());
        let (fixed, repaired) = Settings::restore(serde_json::to_value(&settings).unwrap());
        assert!(repaired && fixed.palette.is_empty());
        assert_eq!(fixed.theme, "blurple");
        let (fixed, repaired) =
            Settings::restore(serde_json::json!({"theme":"unrecognized", "palette":[]}));
        assert!(repaired && fixed.palette.is_empty());
        assert_eq!(fixed.theme, "dark");
    }
    fn args(s: &str) -> Add {
        Add {
            urls: s.into(),
            ..Default::default()
        }
    }
    #[test]
    fn explicit_names_are_leaf_names_only() {
        let mut a = args("https://example.org/old");
        let settings = Settings::default();
        for s in ["../escape", r"C:\file", "AUX", "test:stream"] {
            a.filename = Some(s.into());
            assert!(a.clone().prepare(&settings).is_err());
        }
        a.filename = Some("new.zip".into());
        assert_eq!(a.prepare(&settings).unwrap()[0].category, "archives");
    }
    #[test]
    fn batch_can_mix_media_and_regular_links() {
        let a = args(
            "https://example.org/p.bin\nhttps://youtu.be/abcdefghijk\nhttps://example.org/p.bin",
        );
        let jobs = a.prepare(&Settings::default()).unwrap();
        assert_eq!(jobs.len(), 2);
        assert!(jobs[0].quality.is_none());
        assert_eq!(jobs[1].quality.as_deref(), Some("best"));
    }
    #[test]
    fn filenames_follow_normalized_members_and_batches_can_follow_default_slots() {
        let settings = Settings::default();
        let mut a = args("https://files.test/1#download\nhttps://files.test/2");
        a.filenames
            .insert("https://FILES.test:443/1".into(), "First.pdf".into());
        let jobs = a.clone().prepare(&settings).unwrap();
        assert_eq!(jobs[0].name, "First.pdf");
        assert!(jobs[0].custom_name && !jobs[1].custom_name);
        assert_eq!(jobs[0].batch.unwrap().id, jobs[1].batch.unwrap().id);
        assert_eq!(jobs[1].batch.unwrap().limit, 0);
        for (link, name) in [
            ("https://files.test/3", "extra.zip"),
            ("https://files.test/2", "../unsafe.bin"),
            ("https://files.test/1#again", "conflict.png"),
        ] {
            let mut bad = a.clone();
            bad.filenames.insert(link.into(), name.into());
            assert!(bad.prepare(&settings).is_err());
        }
    }
    #[test]
    fn batch_quality_only_applies_to_video_pages() {
        let mut a = args(
            "https://example.org/p.bin\nhttps://youtu.be/abcdefghijk\nhttps://x.com/user/status/12345",
        );
        a.quality = Some("height:720".into());
        a.batch_limit = Some(2);
        let settings = Settings::default();
        let jobs = a.clone().prepare(&settings).unwrap();
        assert_eq!(jobs[0].quality, None);
        let group = jobs[0].batch.unwrap();
        assert_eq!(group.limit, 2);
        for video in &jobs[1..] {
            assert_eq!(video.quality.as_deref(), Some("height:720"));
            assert_eq!(video.batch.unwrap().id, group.id);
        }
        a.urls = "https://example.org/a\nhttps://example.org/b".into();
        assert!(a.prepare(&settings).is_err());
    }
}
