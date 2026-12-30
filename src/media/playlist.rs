use super::{Tools, capture};
use crate::quality;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tokio::time::timeout;

const LIMIT: usize = 500;

#[derive(Debug, Serialize)]
pub struct Playlist {
    pub title: String,
    pub entries: Vec<Entry>,
    pub skipped: usize,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub index: usize,
    pub title: String,
    pub url: String,
    pub duration: Option<f64>,
}

impl Tools {
    /// This invocation can only list entries. Selected videos later take the
    /// same queue, scheduling, retry and cancellation paths as single videos.
    pub async fn playlist(&self, url: &str) -> Result<Playlist> {
        let url = quality::playlist_url(url).context("Choose a public YouTube playlist")?;
        self.discover(&url).await
    }

    async fn discover(&self, url: &str) -> Result<Playlist> {
        self.verify().await?;
        let mut cmd = self.base_extractor();
        let _jar = Self::sign_in(&mut cmd, url);
        cmd.args([
            "--yes-playlist",
            "--flat-playlist",
            "--lazy-playlist",
            "--playlist-items",
            &format!("1:{}", LIMIT + 1),
            "--dump-single-json",
            "--simulate",
            "--skip-download",
            "--retries",
            "1",
            "--extractor-retries",
            "1",
            "--",
            url,
        ]);
        let data = timeout(Duration::from_secs(60), capture(&mut cmd))
            .await
            .context("The site took too long to list videos")??;
        parse(&data)
    }
}

fn parse(data: &[u8]) -> Result<Playlist> {
    let root: Value = serde_json::from_slice(data).context("Unreadable playlist")?;
    let items = root["entries"]
        .as_array()
        .context("No YouTube playlist was returned")?;
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for (offset, item) in items.iter().take(LIMIT).enumerate() {
        let Some(id) = item["id"].as_str().filter(|id| quality::youtube_id(id)) else {
            continue;
        };
        let title = quality::label(item["title"].as_str().unwrap_or_default(), 300);
        if !matches!(item["ie_key"].as_str(), None | Some("Youtube"))
            || !matches!(
                item["availability"].as_str(),
                None | Some("public" | "unlisted")
            )
            || !matches!(item["has_drm"], Value::Null | Value::Bool(false))
            || item["is_live"] == true
            || matches!(
                item["live_status"].as_str(),
                Some("is_live" | "is_upcoming" | "post_live")
            )
            || matches!(title.as_str(), "[Deleted video]" | "[Private video]")
            || !seen.insert(id)
        {
            continue;
        }
        // Flat results may contain arbitrary helper URLs, thumbnails and
        // descriptions. Return only the public watch URL rebuilt from the ID.
        entries.push(Entry {
            index: offset + 1,
            title: if title.is_empty() {
                id.to_owned()
            } else {
                title
            },
            url: format!("https://www.youtube.com/watch?v={id}"),
            duration: item["duration"]
                .as_f64()
                .filter(|d| d.is_finite() && *d > 0.0),
        });
    }
    ensure!(
        !entries.is_empty(),
        "No accessible videos were found in this playlist"
    );
    let title = quality::label(root["title"].as_str().unwrap_or_default(), 300);
    Ok(Playlist {
        title: if title.is_empty() {
            "YouTube playlist".into()
        } else {
            title
        },
        skipped: items.len().min(LIMIT) - entries.len(),
        truncated: items.len() > LIMIT
            || root["playlist_count"]
                .as_u64()
                .is_some_and(|n| n > LIMIT as u64),
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    #[ignore = "Run via tests/media.py against a local synthetic HTML playlist"]
    async fn local_media_fixture_playlist() -> Result<()> {
        let base = std::env::var("RILL_FIXTURE_MEDIA_URL")?;
        ensure!(
            base.starts_with("http://127.0.0.1:"),
            "Expected local fixture"
        );
        let url = base.replace("variants.m3u8", "rilltests.html");
        let tools = Tools::required()?;
        assert!(tools.playlist(&url).await.is_err());
        let list = tools.discover(&url).await?;
        assert_eq!(list.title, "Fixture list");
        assert_eq!(list.entries.len(), 3);
        assert_eq!(
            list.entries[1].url,
            "https://www.youtube.com/watch?v=rilltests-2"
        );
        assert_eq!(list.skipped, 0);
        assert!(!list.truncated);
        Ok(())
    }

    #[test]
    fn playlist_results_rebuild_watch_links_and_skip_unavailable_or_duplicate_entries() -> Result<()>
    {
        let items = json!({
            "title":" Test list ",
            "entries":[
                null,
                {"id":"abCD12_34-x","ie_key":"Youtube","url":"https://outside.test/?token=secret",
                 "title":"Sample","duration":12.5},
                {"id":"abCD12_34-x"},
                {"id":"abCD12_34-y","availability":"private"},
                {"id":"abCD12_34-z","live_status":"is_live"},
                {"id":"abCD12_34-u","live_status":"is_upcoming"},
                {"id":"abCD12_34-v","ie_key":"Generic"},
                {"id":"invalid/id?"},
                {"id":"abCD12_34-w","title":"[Deleted video]"},
                {"id":"abCD12_34-n","availability":"unlisted","duration":-1},
                {"id":"abCD12_34-r","has_drm":true}
            ]
        });
        let list = parse(&serde_json::to_vec(&items)?)?;
        assert_eq!(list.title, "Test list");
        assert_eq!(list.skipped, 9);
        assert!(!list.truncated);
        assert_eq!(list.entries.len(), 2);
        assert_eq!(list.entries[0].index, 2);
        assert_eq!(
            list.entries[0].url,
            "https://www.youtube.com/watch?v=abCD12_34-x"
        );
        assert_eq!(list.entries[0].duration, Some(12.5));
        assert_eq!(list.entries[1].index, 10);
        assert_eq!(list.entries[1].duration, None);
        assert!(!serde_json::to_string(&list)?.contains("secret"));
        Ok(())
    }

    #[test]
    fn playlist_is_bounded_and_can_be_queued_as_independent_jobs() -> Result<()> {
        let items = (0..=LIMIT)
            .map(|i| json!({"id":format!("abc{i:08}")}))
            .collect::<Vec<_>>();
        let list = parse(&serde_json::to_vec(&json!({"entries":items}))?)?;
        assert!(list.truncated);
        assert_eq!(list.entries.len(), LIMIT);
        assert_eq!(list.skipped, 0);
        let jobs = crate::model::Add {
            urls: [1, 5, 6].map(|n| list.entries[n].url.as_str()).join("\n"),
            quality: Some("height:720".into()),
            paused: true,
            ..Default::default()
        }
        .prepare(&crate::model::Settings::default())?;
        assert_eq!(jobs.len(), 3);
        assert!(
            jobs.iter()
                .all(|j| j.quality.as_deref() == Some("height:720")
                    && j.status == crate::model::Status::Paused)
        );
        assert_eq!(jobs[1].url, list.entries[5].url);
        assert_ne!(jobs[0].id, jobs[1].id);
        assert_ne!(jobs[1].temp(), jobs[2].temp());
        for bad in [r#"{}"#, r#"{"entries":[]}"#, r#"{"entries":[null]}"#] {
            assert!(parse(bad.as_bytes()).is_err());
        }
        Ok(())
    }
}
