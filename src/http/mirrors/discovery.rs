//! Discover copies advertised by the source, never by a third-party search.
//! Automatic requests use a client that cannot follow redirects. In particular,
//! an Archive item ID is the only part sent to the metadata API.
use super::{SegmentSession, Turn};
use crate::client;
use reqwest::Url;
use serde::Deserialize;

const MAX_REPLY: usize = 8 * 1024;
const MAX_MIRRORS: usize = 4;

pub(super) fn available(session: &SegmentSession<'_>) -> bool {
    if !session.pool.auto_mirrors
        || session.job.primary_only
        || !session.job.mirrors.is_empty()
        || !session.job.url.starts_with("https://")
        || !session.tag.starts_with('"') && session.job.expected.is_none()
    {
        return false;
    }
    !publisher_links(session).is_empty()
        || (session.meta.final_url.contains(".archive.org/")
            && Archive::from_urls(&session.job.url, &session.meta.final_url).is_some())
}

fn publisher_links<'a>(session: &'a SegmentSession<'_>) -> &'a [String] {
    session
        .meta
        .duplicates
        .as_ref()
        .filter(|h| {
            session.job.expected.as_deref() == Some(h.sha256.as_str())
                && session.job.url == session.meta.final_url
        })
        .map_or(&[], |h| h.urls.as_slice())
}

pub(super) async fn candidates(session: &SegmentSession<'_>, slots: usize) -> Vec<String> {
    if !available(session) {
        return Vec::new();
    }
    let advertised = publisher_links(session);
    if !advertised.is_empty() {
        return advertised.to_vec();
    }
    let Some(file) = Archive::from_urls(&session.job.url, &session.meta.final_url) else {
        return Vec::new();
    };
    let lookup = async |field: &str| {
        let url = file.lookup_url(field)?;
        let mut turn = Turn::new(session.pool);
        let _permit = turn.enter(&url.origin()).await;
        let mut response = client::direct_client()?.get(url).send().await.ok()?;
        if response.status() != reqwest::StatusCode::OK
            || response
                .content_length()
                .is_some_and(|n| n > MAX_REPLY as u64)
        {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > MAX_REPLY - body.len() {
                return None;
            }
            session.pool.acquire(chunk.len()).await;
            body.extend_from_slice(&chunk);
        }
        Some(body)
    };
    // A download node can serve /0/items/... even though both mirrors
    // store the item in /26/items/... . Read both small fields separately
    // instead of requesting the (potentially enormous) file listing.
    let discover = async {
        let (hosts, directory) = if slots >= 2 {
            tokio::join!(lookup("workable_servers"), lookup("dir"))
        } else {
            (lookup("workable_servers").await, lookup("dir").await)
        };
        file.alternates(&hosts?, &directory?)
    };
    discover.await.unwrap_or_default()
}

struct Archive {
    primary: Url,
    identifier: String,
}

// Public data nodes, e.g. ia800308.us.archive.org or dn721805.ca.archive.org.
// Never accept an arbitrary subdomain, IP address, port or URL from metadata.
fn data_node(host: &str) -> bool {
    let Some((machine, region)) = host
        .strip_suffix(".archive.org")
        .and_then(|s| s.split_once('.'))
    else {
        return false;
    };
    let Some(number) = machine
        .strip_prefix("ia")
        .or_else(|| machine.strip_prefix("dn"))
    else {
        return false;
    };
    (5..=8).contains(&number.len())
        && number.bytes().all(|b| b.is_ascii_digit())
        && region.len() == 2
        && region.bytes().all(|b| b.is_ascii_lowercase())
}

fn public_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.query(), None | Some("download=1"))
        && url.fragment().is_none())
    .then_some(url)
}

// Require the numeric storage volume and the complete /items/{id}/{file}
// shape. Preserve the server's exact escaped path, including subdirectories.
fn item_path(url: &Url) -> Option<&str> {
    let host = url.host_str()?;
    if host == "archive.org" || host == "www.archive.org" {
        return url.path().strip_prefix("/download/");
    }
    let (volume, item) = url.path().strip_prefix('/')?.split_once("/items/")?;
    (data_node(host)
        && (1..=3).contains(&volume.len())
        && volume.bytes().all(|b| b.is_ascii_digit()))
    .then_some(item)
}

impl Archive {
    fn from_urls(original: &str, resolved: &str) -> Option<Self> {
        let primary = public_url(resolved)?;
        if !data_node(primary.host_str()?) {
            return None;
        }
        let original = public_url(original)?;
        let path = item_path(&primary)?;
        if item_path(&original)? != path {
            return None;
        }
        let (id, file) = path.split_once('/')?;
        if file.is_empty()
            || file.ends_with('/')
            || !(1..=100).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || matches!(id, "." | "..")
        {
            return None;
        }
        let identifier = id.to_owned();
        Some(Self {
            primary,
            identifier,
        })
    }

    fn lookup_url(&self, field: &str) -> Option<Url> {
        Url::parse(&format!(
            "https://archive.org/metadata/{}/{field}",
            self.identifier
        ))
        .ok()
    }

    fn alternates(&self, bytes: &[u8], directory: &[u8]) -> Option<Vec<String>> {
        #[derive(Deserialize)]
        struct Reply<T> {
            result: T,
        }
        let reply: Reply<Vec<String>> = serde_json::from_slice(bytes).ok()?;
        let dir: Reply<String> = serde_json::from_slice(directory).ok()?;
        let (volume, id) = dir.result.strip_prefix('/')?.split_once("/items/")?;
        if id != self.identifier
            || !(1..=3).contains(&volume.len())
            || !volume.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let path = format!("/{volume}/items/{}", item_path(&self.primary)?);
        let mut out = Vec::new();
        for host in reply.result {
            if !data_node(&host) || self.primary.host_str() == Some(host.as_str()) {
                continue;
            }
            let mut target = self.primary.clone();
            target.set_host(Some(&host)).ok()?;
            target.set_path(&path);
            target.set_query(None);
            let link = target.to_string();
            if !out.contains(&link) {
                out.push(link);
            }
            if out.len() == MAX_MIRRORS {
                break;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Pool, Sources};
    use super::*;
    use crate::model::{Add, Live, Settings};
    use futures_util::StreamExt;

    /// Optional compatibility check against the Archive documentation's
    /// example item. Only one-byte probes and 4 KiB samples, no saved file.
    #[tokio::test]
    #[ignore = "requires public Internet Archive access"]
    async fn public_archive_range_samples() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let job = Add {
            urls: "https://archive.org/download/xfetch/xfetch.epub".into(),
            folder: Some(dir.path().to_owned()),
            ..Default::default()
        }
        .prepare(&Settings::default())?
        .remove(0);
        let pool = Pool::new(crate::client::build()?, 0, 8);
        let meta = crate::probe::probe(&pool.client, &job.url).await?;
        let live = Live::new(job.clone());
        let session = SegmentSession {
            meta: &meta,
            live: &live,
            pool: &pool,
            path: dir.path(),
            tag: meta.validator.as_deref().unwrap(),
            total: meta.total.unwrap(),
            capture: None,
            job: &job,
            origin: Url::parse(&meta.final_url)?.origin(),
        };
        assert!(Sources::automatic(&session, 8));
        let before = std::time::Instant::now();
        let matches = Sources::checks(&session, 2)
            .filter_map(std::future::ready)
            .count()
            .await;
        eprintln!(
            "Verified {} alternate(s) in {:?}",
            matches,
            before.elapsed()
        );
        assert!(matches > 0);
        Ok(())
    }

    const NORMAL: &str = "https://archive.org/download/demo_2/folder/some%20file.zip?download=1";
    const NODE: &str = "https://dn721805.ca.archive.org/0/items/demo_2/folder/some%20file.zip";
    const DIR: &[u8] = br#"{"result":"/26/items/demo_2"}"#;

    #[test]
    fn archive_uses_only_the_item_id_for_metadata_and_preserves_file_path() {
        let file = Archive::from_urls(NORMAL, NODE).unwrap();
        assert_eq!(
            file.lookup_url("workable_servers").unwrap().as_str(),
            "https://archive.org/metadata/demo_2/workable_servers"
        );
        let servers = br#"{"result":["dn721805.ca.archive.org","ia800308.us.archive.org","ia800308.us.archive.org","ia600308.us.archive.org"]}"#;
        assert_eq!(
            file.alternates(servers, DIR).unwrap(),
            [
                "https://ia800308.us.archive.org/26/items/demo_2/folder/some%20file.zip",
                "https://ia600308.us.archive.org/26/items/demo_2/folder/some%20file.zip",
            ]
        );
        assert!(Archive::from_urls(NODE, NODE).is_some());
        for invalid in [
            "/26/items/other",
            "/../items/demo_2",
            "//evil.test/items/demo_2",
            "/26/items/demo_2?token=secret",
        ] {
            let raw = serde_json::to_vec(&serde_json::json!({"result":invalid})).unwrap();
            assert!(file.alternates(servers, &raw).is_none());
        }
    }

    #[test]
    fn archive_skips_private_signed_redirected_or_ambiguous_locations() {
        for invalid in [
            NODE.replace("https:", "http:"),
            NODE.replace("archive.org", "archive.org.example.org"),
            NODE.replace("archive.org", "archive.org:8443"),
            NODE.replace("dn721805", "untrusted"),
            NODE.replace("demo_2", "item%2Fhidden"),
            NODE.replace("demo_2", "private?secret"),
            NODE.replace("0/items", "account/items"),
            format!("{NODE}?token=private"),
            format!("{NODE}#fragment"),
            NODE.replace("https://", "https://user@"),
        ] {
            assert!(Archive::from_urls(&invalid, &invalid).is_none());
            assert!(Archive::from_urls(&invalid, NODE).is_none());
        }
        assert!(Archive::from_urls(&NORMAL.replace("demo_2", "other"), NODE).is_none());
        assert!(Archive::from_urls(&NORMAL.replace("file.zip", "other.zip"), NODE).is_none());
        assert!(Archive::from_urls(&NORMAL.replace("download=1", "signed=1"), NODE).is_none());
    }

    #[test]
    fn archive_metadata_is_bounded_and_provides_hosts_only() {
        let file = Archive::from_urls(NODE, NODE).unwrap();
        let bad = br#"{"result":["127.0.0.1","localhost","arbitrary.archive.org","ia800308.us.archive.org:443","ia800308.us.archive.org/a","ia800308.us.archive.org.evil.test","ia800308.us.archive.org@host","ia800308.us.archive.org?x=y"]}"#;
        assert!(file.alternates(bad, DIR).unwrap().is_empty());
        assert!(file.alternates(b"{}", DIR).is_none());
        assert!(file.alternates(br#"{"result":null}"#, DIR).is_none());
        let many = (0..12)
            .map(|n| format!("ia60030{n}.us.archive.org"))
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&serde_json::json!({"result":many})).unwrap();
        assert_eq!(file.alternates(&bytes, DIR).unwrap().len(), MAX_MIRRORS);
    }
}
