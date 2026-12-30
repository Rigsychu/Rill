//! Ordered destination rules for new downloads. A rule selects a complete
//! user-supplied folder. No part of the link is ever appended to that path.

use crate::{destination, model::Settings};
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use url::{Host, Url};

const MAX_RULES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rule {
    /// A bare domain (including its subdomains) or an exact IP address.
    pub host: String,
    /// A category from names::category. An empty field means any type.
    pub category: String,
    pub folder: PathBuf,
    pub enabled: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            host: String::new(),
            category: String::new(),
            folder: PathBuf::new(),
            enabled: true,
        }
    }
}

fn domain(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn parse_host(raw: &str) -> Option<Host<String>> {
    // The URL parser also handles internationalized domains. Don't let it
    // repair percent escapes, abbreviated IPv4 addresses or pasted URLs.
    if raw.len() > 1024
        || raw.contains('%')
        || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    match Host::parse(raw).ok()? {
        Host::Domain(mut name) => {
            if name.ends_with('.') {
                name.pop();
            }
            domain(&name).then_some(Host::Domain(name))
        }
        Host::Ipv4(ip) if raw.strip_suffix('.').unwrap_or(raw) == ip.to_string() => {
            Some(Host::Ipv4(ip))
        }
        Host::Ipv6(ip) => Some(Host::Ipv6(ip)),
        _ => None,
    }
}

fn source_host(url: &Url) -> Option<Host<&str>> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    match url.host()? {
        Host::Domain(name) => {
            let name = name.strip_suffix('.').unwrap_or(name);
            domain(name).then_some(Host::Domain(name))
        }
        ip => Some(ip),
    }
}

fn matches_host(site: Option<&Host<&str>>, rule: Option<&Host<String>>) -> bool {
    match (site, rule) {
        (_, None) => true,
        (Some(Host::Domain(name)), Some(Host::Domain(pattern))) => name
            .strip_suffix(pattern.as_str())
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.')),
        (Some(Host::Ipv4(a)), Some(Host::Ipv4(b))) => a == b,
        (Some(Host::Ipv6(a)), Some(Host::Ipv6(b))) => a == b,
        _ => false,
    }
}

impl Rule {
    fn check_syntax(&self) -> Result<()> {
        ensure!(
            !self.host.is_empty() || !self.category.is_empty(),
            "Enter a website or select a file type"
        );
        ensure!(
            self.host.is_empty() || parse_host(&self.host).is_some(),
            "Enter just the website name, such as example.com"
        );
        ensure!(
            matches!(
                self.category.as_str(),
                "" | "video" | "audio" | "images" | "documents" | "archives" | "programs" | "other"
            ),
            "Select a valid file type"
        );
        destination::check_syntax(&self.folder)
    }
}

/// Safe for queue recovery, even when a removable drive is disconnected.
pub fn check_syntax(rules: &[Rule]) -> Result<()> {
    ensure!(
        rules.len() <= MAX_RULES,
        "Use at most {MAX_RULES} folder rules"
    );
    for (i, rule) in rules.iter().enumerate() {
        rule.check_syntax()
            .map_err(|e| anyhow!("Folder rule {}: {e}", i + 1))?;
    }
    Ok(())
}

/// Check the destinations of active rules without creating any directories.
pub fn validate(rules: &[Rule]) -> Result<()> {
    check_syntax(rules)?;
    for (i, rule) in rules.iter().enumerate() {
        if rule.enabled {
            destination::validate(&rule.folder)
                .map_err(|e| anyhow!("Folder rule {}: {e}", i + 1))?;
        }
    }
    Ok(())
}

/// Skip damaged entries individually, retaining the order of the rest.
pub fn restore(raw: &Value) -> (Vec<Rule>, bool) {
    let Some(items) = raw.as_array() else {
        return (Vec::new(), true);
    };
    let rules: Vec<_> = items
        .iter()
        .take(MAX_RULES)
        .filter_map(|item| Rule::deserialize(item).ok())
        .filter(|rule| rule.check_syntax().is_ok())
        .collect();
    let repaired = rules.len() != items.len();
    (rules, repaired)
}

/// Normalize each site just once for the whole batch, including international
/// names. Type-only rules need no URL parsing, even for a thousand links.
pub fn resolver(settings: &Settings) -> impl Fn(&str, &str) -> Option<PathBuf> + '_ {
    let rules: Vec<_> = settings
        .rules
        .iter()
        .filter(|rule| rule.enabled)
        .filter_map(|rule| {
            if rule.host.is_empty() {
                (!rule.category.is_empty()).then_some((rule, None))
            } else {
                // A malformed website must never turn into an "any site" rule.
                Some((rule, Some(parse_host(&rule.host)?)))
            }
        })
        .collect();
    let needs_site = rules.iter().any(|(_, host)| host.is_some());
    move |url, category| {
        let source = if needs_site {
            Url::parse(url).ok()
        } else {
            None
        };
        let site = source.as_ref().and_then(source_host);
        rules
            .iter()
            .find(|(rule, host)| {
                (rule.category.is_empty() || rule.category == category)
                    && matches_host(site.as_ref(), host.as_ref())
            })
            .map(|(rule, _)| rule.folder.clone())
    }
}

/// Resolve a single link at enqueue time when no explicit folder was supplied.
/// The caller validates the chosen volume before using it, just like a manual
/// destination. If a drive has gone away we must not silently switch folders.
pub fn resolve(settings: &Settings, url: &str, category: &str) -> Option<PathBuf> {
    resolver(settings)(url, category)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Add;
    use serde_json::json;
    use tempfile::tempdir;

    fn rule(host: &str, category: &str, folder: impl Into<PathBuf>) -> Rule {
        Rule {
            host: host.into(),
            category: category.into(),
            folder: folder.into(),
            ..Rule::default()
        }
    }

    #[test]
    fn old_settings_are_off_and_new_settings_round_trip_in_priority_order() {
        let temp = tempdir().unwrap();
        let (mut settings, repaired) = Settings::restore(json!({ "folder": temp.path() }));
        assert!(!repaired && settings.rules.is_empty());
        assert_eq!(resolve(&settings, "https://site.test", "audio"), None);
        settings.rules = vec![
            rule("site.test", "audio", temp.path().join("Live")),
            rule("", "audio", temp.path().join("Music")),
        ];
        settings.rules[0].enabled = false;
        settings.validate().unwrap();
        let (restored, repaired) = Settings::restore(serde_json::to_value(&settings).unwrap());
        assert!(!repaired);
        assert_eq!(restored.rules, settings.rules);
        assert_eq!(
            resolve(&restored, "https://site.test", "audio"),
            Some(temp.path().join("Music"))
        );
    }

    #[test]
    fn both_conditions_must_match_and_first_enabled_rule_wins() {
        let temp = tempdir().unwrap();
        let path = |leaf| temp.path().join(leaf);
        let mut settings = Settings {
            rules: vec![
                rule("site.test", "video", path("Clips")),
                rule("", "video", path("Videos")),
                rule("site.test", "", path("Site")),
            ],
            ..Settings::default()
        };
        let link = "https://cdn.site.test/file";
        assert_eq!(resolve(&settings, link, "video"), Some(path("Clips")));
        assert_eq!(resolve(&settings, link, "audio"), Some(path("Site")));
        assert_eq!(resolve(&settings, "https://other.test", "audio"), None);
        assert_eq!(
            resolve(&settings, "https://other.test", "video"),
            Some(path("Videos"))
        );
        settings.rules.swap(0, 2);
        assert_eq!(resolve(&settings, link, "video"), Some(path("Site")));
        settings.rules[0].enabled = false;
        assert_eq!(resolve(&settings, link, "video"), Some(path("Videos")));
    }

    #[test]
    fn websites_match_only_an_http_host_at_a_label_boundary() {
        let temp = tempdir().unwrap();
        let settings = Settings {
            rules: vec![rule("Example.TEST.", "", temp.path())],
            ..Settings::default()
        };
        for link in [
            "https://EXAMPLE.test/one",
            "http://example.test.:8000/",
            "https://a.b.example.test:443/path?from=another.test",
        ] {
            assert_eq!(
                resolve(&settings, link, "other").as_deref(),
                Some(temp.path()),
                "{link}"
            );
        }
        for link in [
            "https://notexample.test",
            "https://example.test.evil.test",
            "https://example.test@evil.test",
            "https://user@example.test",
            "https://other.test/example.test?q=example.test#example.test",
            "https://..example.test/",
            "https://example.test../",
            "file://example.test/a",
            "magnet:?dn=example.test",
            "example.test",
        ] {
            assert_eq!(resolve(&settings, link, "other"), None, "{link}");
        }
    }

    #[test]
    fn international_names_and_exact_ip_literals_use_url_normalization() {
        let temp = tempdir().unwrap();
        let mut settings = Settings::default();
        for (host, yes, no) in [
            (
                "Bücher.test",
                "https://cdn.xn--bcher-kva.test",
                "https://bucher.test",
            ),
            ("127.0.0.1", "http://127.0.0.1:6000", "http://127.0.0.11"),
            ("[::1]", "http://[0:0:0:0:0:0:0:1]/", "http://[::11]/"),
            ("localhost", "http://localhost:8000", "http://notlocalhost"),
        ] {
            settings.rules = vec![rule(host, "", temp.path())];
            check_syntax(&settings.rules).unwrap();
            assert_eq!(
                resolve(&settings, yes, "other").as_deref(),
                Some(temp.path()),
                "{host}"
            );
            assert_eq!(resolve(&settings, no, "other"), None, "{host}");
        }
    }

    #[test]
    fn rejects_empty_rules_unknown_types_ambiguous_sites_and_unsafe_paths() {
        let temp = tempdir().unwrap();
        let path = temp.path();
        for host in [
            " ",
            "a b",
            "*.test",
            "example.test:443",
            "site.test/",
            "site.test?secret",
            "https://site.test",
            "test#file",
            "-bad.test",
            "bad-.test",
            "bad..test",
            "bad.test..",
            "a@b",
            "x_y.test",
            "%65xample.test",
            "127.1",
            "0x7f000001",
            "127.000.000.001",
            "::1",
            "[::1]:8000",
            "[::1",
            &"x".repeat(64),
            &format!("{}test", "ab.".repeat(84)),
        ] {
            assert!(
                check_syntax(&[rule(host, "audio", path)]).is_err(),
                "{host}"
            );
        }
        for invalid in [
            rule("", "", path),
            rule("", "all", path),
            rule("", "zip", path),
            rule("", "video", ""),
            rule("site.test", "", "relative"),
            rule("site.test", "", path.join("nested/../escape")),
            #[cfg(windows)]
            rule("site.test", "", path.join("nul.txt")),
            #[cfg(unix)]
            rule("site.test", "", path.join("a".repeat(256))),
        ] {
            let error = check_syntax(&[rule("", "other", path), invalid]).unwrap_err();
            assert!(error.to_string().starts_with("Folder rule 2:"));
        }
        #[cfg(unix)]
        assert!(check_syntax(&[rule("site.test", "", path.join("nul.txt"))]).is_ok());
    }

    #[test]
    fn saved_rules_are_repaired_individually_without_broadening_a_bad_match() {
        let temp = tempdir().unwrap();
        let path = temp.path();
        let raw = json!([
            { "category": "images", "folder": path },
            { "host": "bad site", "category": "images", "folder": path },
            { "typo": "example.test", "category": "images", "folder": path },
            null,
            { "host": "example.test", "enabled": false, "folder": path },
            { "host": "example.test", "folder": "../relative" }
        ]);
        let (settings, repaired) = Settings::restore(json!({ "folder": path, "rules": raw }));
        assert!(repaired);
        assert_eq!(settings.rules.len(), 2);
        assert_eq!(settings.rules[0], rule("", "images", path));
        assert_eq!(settings.rules[1].host, "example.test");
        assert!(!settings.rules[1].enabled);
        assert_eq!(restore(&json!({})), (vec![], true));
        let excess = vec![rule("", "images", path); MAX_RULES + 1];
        assert!(check_syntax(&excess).is_err());
        let (bounded, repaired) = restore(&json!(excess));
        assert!(repaired);
        assert_eq!(bounded.len(), MAX_RULES);
    }

    #[test]
    fn batch_uses_each_initial_name_and_an_explicit_folder_always_wins() {
        let temp = tempdir().unwrap();
        let path = |leaf| temp.path().join(leaf);
        let settings = Settings {
            folder: path("Default"),
            rules: vec![
                rule("site.test", "documents", path("Work")),
                rule("", "archives", path("Packages")),
            ],
            ..Settings::default()
        };
        let batch = Add {
            urls: concat!(
                "https://cdn.site.test/a%2Fb%2Fnotes.PDF?dir=untrusted\n",
                "https://other.test/download.zip\n",
                "https://site.test/image.png"
            )
            .into(),
            ..Add::default()
        };
        let mut jobs = batch.clone().prepare(&settings).unwrap();
        assert_eq!(jobs[0].path(), path("Work").join("notes.PDF"));
        assert_eq!(jobs[1].folder, path("Packages"));
        assert_eq!(jobs[2].folder, settings.folder);
        jobs[0].set_name("changed.zip".into());
        assert_eq!(jobs[0].folder, path("Work"));

        for folder in [settings.folder.clone(), path("Manual")] {
            let mut manual = batch.clone();
            manual.folder = Some(folder.clone());
            assert!(
                manual
                    .prepare(&settings)
                    .unwrap()
                    .iter()
                    .all(|j| j.folder == folder)
            );
        }
        let named = Add {
            urls: "https://site.test/download".into(),
            filename: Some("Report.pdf".into()),
            ..Add::default()
        };
        assert_eq!(named.prepare(&settings).unwrap()[0].folder, path("Work"));
        assert!(!path("Work").exists());
    }

    #[test]
    fn unavailable_target_fails_closed_and_does_not_block_unrelated_links() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("file");
        std::fs::write(&file, b"unchanged").unwrap();
        let mut settings = Settings {
            folder: temp.path().to_owned(),
            rules: vec![rule("", "programs", file.join("child"))],
            ..Settings::default()
        };
        assert!(settings.validate().is_err());
        let (saved, repaired) = Settings::restore(json!(settings));
        assert!(!repaired);
        let input = |ext| Add {
            urls: format!("https://example.test/app.{ext}"),
            ..Add::default()
        };
        assert!(input("exe").prepare(&saved).is_err());
        assert_eq!(input("png").prepare(&saved).unwrap()[0].folder, temp.path());
        settings.rules[0].enabled = false;
        settings.validate().unwrap();
        assert_eq!(
            input("exe").prepare(&settings).unwrap()[0].folder,
            temp.path()
        );
        assert_eq!(std::fs::read(file).unwrap(), b"unchanged");
    }
}
