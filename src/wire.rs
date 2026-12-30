//! One Chrome Native Messaging frame per call. Lengths count UTF-8 payload bytes.

use crate::{
    links,
    media::session::{self, Cookie},
};
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{self, Read, Write},
};
use uuid::Uuid;

const MAX_REQUEST: usize = 128 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Image,
    Video,
}

/// Single-job operations available to the toolbar. The queue owner checks
/// the live state before applying one, including when a popup is out of date.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Pause,
    Resume,
    Retry,
}

impl Control {
    // Serde's enum representation also permits objects such as {"pause":null}.
    // Keep the browser protocol to a single literal operation string.
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let operation = String::deserialize(d)?;
        Self::deserialize(serde::de::value::StrDeserializer::new(&operation))
    }

    pub(crate) fn allows(self, status: crate::model::Status) -> bool {
        use crate::model::Status::*;
        match self {
            Self::Pause => matches!(
                status,
                Queued | Connecting | Downloading | Retrying | Verifying
            ),
            Self::Resume => status == Paused,
            Self::Retry => status == Failed,
        }
    }
}

pub(crate) fn valid_job_id(id: Uuid) -> bool {
    id.get_version() == Some(uuid::Version::Random) && id.get_variant() == uuid::Variant::RFC4122
}

// Accept exactly the format returned in a queue row. Apply this to both the
// native frame and the desktop inbox, even if a caller skips frame parsing.
pub(crate) fn job_id<'de, D: Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
    let raw = String::deserialize(d)?;
    Uuid::parse_str(&raw)
        .ok()
        .filter(|id| valid_job_id(*id) && id.to_string() == raw)
        .ok_or_else(|| serde::de::Error::custom("Invalid download ID"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    #[serde(deserialize_with = "empty_fields")]
    Ping,
    #[serde(deserialize_with = "empty_fields")]
    Show,
    #[serde(deserialize_with = "empty_fields")]
    Overview,
    #[serde(deserialize_with = "empty_fields")]
    Queue,
    Control {
        #[serde(deserialize_with = "job_id")]
        id: Uuid,
        #[serde(deserialize_with = "Control::read")]
        operation: Control,
    },
    /// An opaque ID generated in the extension. The only answer is a boolean.
    Receipt {
        delivery: Uuid,
    },
    Add {
        url: String,
    },
    #[serde(rename = "review_links")]
    ReviewLinks {
        urls: Vec<String>,
        #[serde(default, skip_serializing_if = "is_zero")]
        duplicates: usize,
        #[serde(default, skip_serializing_if = "is_zero")]
        unsupported: usize,
    },
    Asset {
        url: String,
        kind: AssetKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Uuid>,
    },
    Capture {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_page: Option<String>,
        name: Option<String>,
        size: Option<u64>,
    },
    Media {
        url: String,
        quality: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Uuid>,
        /// Opt-in YouTube cookies. The native host saves them protected and
        /// never forwards them to the desktop inbox.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<Vec<Cookie>>,
    },
    Inspect {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<Vec<Cookie>>,
    },
    /// Delete the saved browser sign-in when the user turns it off.
    #[serde(deserialize_with = "empty_fields")]
    Forget,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl Request {
    /// Apply the same checks to a native frame and to a decrypted inbox item.
    /// A second pass over an already normalized selection keeps its counts.
    pub(crate) fn checked(mut self) -> Result<Self> {
        match &mut self {
            Self::ReviewLinks {
                urls,
                duplicates,
                unsupported,
            } => {
                let count = urls.len();
                ensure!(
                    (1..=links::MAX_LINKS).contains(&count),
                    "Invalid selection size"
                );
                // The editor receives these counts as JavaScript numbers.
                let total = duplicates
                    .checked_add(*unsupported)
                    .and_then(|n| n.checked_add(count));
                ensure!(
                    total.is_some_and(|n| (n as u64) < (1 << 53)),
                    "Invalid selection counts"
                );
                for url in urls.iter_mut() {
                    // Never interpret one array entry as multiple lines, comments or a magnet.
                    ensure!(
                        url.len() <= links::MAX_LINK_BYTES
                            && !url.chars().any(char::is_control)
                            && !url.contains(['\u{2028}', '\u{2029}']),
                        "Invalid link in selection"
                    );
                    *url =
                        links::normalize(url).map_err(|_| anyhow!("Invalid link in selection"))?;
                }
                let mut seen = HashSet::with_capacity(count);
                urls.retain(|url| seen.insert(url.clone()));
                *duplicates += count - urls.len();
            }
            Self::Capture {
                url,
                original,
                source_page,
                ..
            } => {
                // A bad optional referrer must not disrupt an ordinary capture.
                *source_page = source_page.take().and_then(|raw| {
                    let page = links::source_page(&raw, url)?;
                    match original {
                        Some(original) => links::source_page(&page, original),
                        None => Some(page),
                    }
                });
            }
            Self::Inspect { url, session } => session::clean(url.trim(), session),
            Self::Media {
                url,
                session,
                delivery,
                ..
            } => {
                session::clean(url.trim(), session);
                if let Some(id) = delivery {
                    ensure!(valid_job_id(*id), "Invalid delivery ID");
                }
            }
            Self::Asset {
                delivery: Some(id), ..
            }
            | Self::Receipt { delivery: id } => ensure!(valid_job_id(*id), "Invalid delivery ID"),
            _ => {}
        }
        Ok(self)
    }

    pub fn store_excluded(&self) -> bool {
        let excluded = |url: &str| crate::registration::store_excluded(url.trim());
        match self {
            Self::Add { url }
            | Self::Asset { url, .. }
            | Self::Media { url, .. }
            | Self::Inspect { url, .. } => excluded(url),
            Self::ReviewLinks { urls, .. } => urls.iter().any(|url| excluded(url)),
            Self::Capture {
                url,
                original,
                source_page,
                ..
            } => {
                excluded(url)
                    || original.as_deref().is_some_and(excluded)
                    || source_page.as_deref().is_some_and(excluded)
            }
            _ => false,
        }
    }
}

// Serde otherwise ignores extra fields on internally tagged unit variants.
pub(crate) fn empty_fields<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}

    Empty::deserialize(deserializer).map(|_| ())
}

pub fn check_origin(origin: &str, extension_id: &str) -> Result<()> {
    ensure!(
        extension_id.len() == 32
            && extension_id.bytes().all(|b| (b'a'..=b'p').contains(&b))
            && origin == format!("chrome-extension://{extension_id}/"),
        "Unexpected native messaging origin"
    );
    Ok(())
}

pub fn read(mut reader: impl Read) -> Result<Request> {
    let mut header = [0; 4];
    reader
        .read_exact(&mut header)
        .map_err(|_| anyhow!("Failed to read native request length"))?;
    let len = u32::from_le_bytes(header) as usize;
    ensure!(
        (1..=MAX_REQUEST).contains(&len),
        "Invalid native request length"
    );

    let mut body = vec![0; len];
    reader
        .read_exact(&mut body)
        .map_err(|_| anyhow!("Failed to read native request body"))?;
    // Internally tagged enums can also accept a sequence. Only allow JSON objects.
    ensure!(
        body.trim_ascii_start().starts_with(b"{"),
        "Invalid native request"
    );
    // Serde diagnostics can contain values from the request, including signed URLs.
    serde_json::from_slice::<Request>(&body)
        .map_err(|_| anyhow!("Invalid native request"))?
        .checked()
}

// Limit the encoded buffer during serialization, before sending any header.
#[derive(Default)]
struct Response(Vec<u8>);

impl Write for Response {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RESPONSE - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn write(mut writer: impl Write, value: &Value) -> Result<()> {
    let mut response = Response::default();
    serde_json::to_writer(&mut response, value)
        .map_err(|_| anyhow!("Invalid or oversized native response"))?;
    let body = response.0;
    writer
        .write_all(&(body.len() as u32).to_le_bytes())
        .and_then(|()| writer.write_all(&body))
        .and_then(|()| writer.flush())
        .map_err(|_| anyhow!("Failed to send native response"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn accepts_each_action_and_leaves_the_next_frame_unread() {
        let messages = [
            json!({"action": "ping"}),
            json!({"action": "show"}),
            json!({"action": "overview"}),
            json!({"action": "queue"}),
            json!({"action": "control", "operation": "pause", "id": Uuid::new_v4()}),
            json!({"action": "control", "operation": "resume", "id": Uuid::new_v4()}),
            json!({"action": "control", "operation": "retry", "id": Uuid::new_v4()}),
            json!({"action": "add", "url": "https://example.org/a"}),
            json!({"action": "review_links", "urls": ["https://example.org/a"]}),
            json!({"action": "review_links", "urls": ["https://example.org/b"], "duplicates": 1, "unsupported": 2}),
            json!({"action": "asset", "url": "https://example.org/1", "kind": "image"}),
            json!({"action": "asset", "url": "https://example.org/2", "kind": "video"}),
            json!({"action": "capture", "url": "u", "name": "café", "size": u64::MAX}),
            json!({"action": "capture", "url": "u", "name": "a.zip", "size": 100, "original": "source"}),
            json!({"action": "capture", "url": "https://example.org/a.zip", "source_page": "https://example.org/page", "name": "a.zip", "size": 100}),
            json!({"action": "media", "url": "u", "quality": "720p"}),
            json!({"action": "inspect", "url": "u"}),
        ];
        let mut stream = Vec::new();
        for message in &messages {
            stream.extend(frame(&serde_json::to_vec(message).unwrap()));
        }
        let mut input = stream.as_slice();
        for message in messages {
            assert_eq!(
                serde_json::to_value(read(&mut input).unwrap()).unwrap(),
                message
            );
        }
        assert!(input.is_empty());
        let capture = frame(br#"{"url":"u","action":"capture"}"#);
        assert!(matches!(
            read(&capture[..]).unwrap(),
            Request::Capture {
                name: None,
                size: None,
                source_page: None,
                ..
            }
        ));
    }

    fn read_value(value: Value) -> Result<Request> {
        read(&frame(&serde_json::to_vec(&value).unwrap())[..])
    }

    #[test]
    fn browser_sign_in_is_accepted_only_for_youtube_media_and_is_never_printed() -> Result<()> {
        let cookie = |domain: &str| json!({"domain":domain,"name":"SID","value":"private-token","path":"/","secure":true});
        let video = "https://www.youtube.com/watch?v=abCD12_34-x";
        let kept = |request: Value| -> Result<usize> {
            let request = read_value(request)?;
            assert!(!format!("{request:?}").contains("private-token"));
            Ok(match request {
                Request::Media { session, .. } | Request::Inspect { session, .. } => {
                    session.map_or(0, |cookies| cookies.len())
                }
                _ => panic!(),
            })
        };
        let session = json!([
            cookie(".youtube.com"),
            cookie(".google.com"),
            cookie("www.youtube.com")
        ]);
        assert_eq!(
            kept(json!({"action":"media","url":video,"quality":"best","session":session}))?,
            2
        );
        assert_eq!(
            kept(json!({"action":"inspect","url":video,"session":session}))?,
            2
        );
        assert_eq!(
            kept(json!({"action":"inspect","url":"https://x.com/a/status/1","session":session}))?,
            0
        );
        assert_eq!(
            kept(json!({"action":"inspect","url":video,"session":[]}))?,
            0
        );
        assert!(matches!(
            read_value(json!({"action":"forget"}))?,
            Request::Forget
        ));
        for bad in [
            json!({"action":"forget","url":video}),
            json!({"action":"add","url":video,"session":session}),
            json!({"action":"capture","url":video,"session":session}),
            json!({"action":"inspect","url":video,"session":[{"domain":".youtube.com","name":"SID","value":"private-token","path":"/","secure":true,"extra":1}]}),
            json!({"action":"inspect","url":video,"session":"private-token"}),
        ] {
            let error = read_value(bad).unwrap_err();
            assert!(!format!("{error:#}").contains("private-token"));
        }
        Ok(())
    }

    #[test]
    fn review_preserves_link_order_and_counts_normalized_duplicates() -> Result<()> {
        let request = read_value(json!({
            "action":"review_links", "duplicates":3, "unsupported":2,
            "urls":[
                "HTTPS://B.test:443/file?b=%2B&a=1+2#first",
                "http://a.test",
                "https://b.test/file?b=%2B&a=1+2#second",
                "https://b.test/file?a=1+2&b=%2B"
            ]
        }))?;
        let value = serde_json::to_value(request)?;
        assert_eq!(
            value,
            json!({
                "action":"review_links", "duplicates":4, "unsupported":2,
                "urls":["https://b.test/file?b=%2B&a=1+2","http://a.test/","https://b.test/file?a=1+2&b=%2B"]
            })
        );
        assert_eq!(serde_json::to_value(read_value(value.clone())?)?, value);
        Ok(())
    }

    #[test]
    fn review_rejects_unexpected_fields_and_non_web_links_without_echoing_them() {
        let url = "https://example.org/private-token";
        for bad in [
            json!({"action":"reviewlinks","urls":[url]}),
            json!({"action":"reviewLinks","urls":[url]}),
            json!({"action":"review_links","url":url}),
            json!({"action":"review_links","urls":url}),
            json!({"action":"review_links","urls":[]}),
            json!({"action":"review_links","urls":[url,null]}),
            json!({"action":"review_links","urls":[url],"delivery":Uuid::new_v4()}),
            json!({"action":"review_links","urls":[url],"source_page":url}),
            json!({"action":"review_links","urls":[url],"duplicates":-1}),
            json!({"action":"review_links","urls":[url],"unsupported":1.5}),
            json!({"action":"review_links","urls":[url],"unsupported":"2"}),
            json!({"action":"review_links","urls":[url],"duplicates":u64::MAX}),
            json!({"action":"review_links","urls":[url],"unsupported":9007199254740991_u64}),
            json!({"action":"add","url":url,"source_page":url}),
        ] {
            let error = read_value(bad).unwrap_err();
            assert!(!format!("{error:#}").contains("private-token"));
        }
        for entry in [
            "",
            "  ",
            "# comment",
            "file:///private-token",
            "mailto:private-token",
            "magnet:?xt=urn:btih:abcdefabcdefabcdefabcdefabcdefabcdefabcd",
            "https://user:private-token@example.org/file",
            "https://a.test/\nhttps://b.test/",
            "\rhttps://a.test/",
            "https://a.test/\n",
            "https://a.test/\u{2028}https://b.test/",
        ] {
            let error =
                read_value(json!({"action":"review_links","urls":[url,entry]})).unwrap_err();
            assert!(!format!("{error:#}").contains("private-token"));
        }
    }

    #[test]
    fn review_limits_apply_before_deduplication_and_after_url_encoding() {
        let review = |urls: Vec<String>| read_value(json!({"action":"review_links","urls":urls}));
        let prefix = "https://example.org/";
        let urls = vec![prefix.to_string(); links::MAX_LINKS];
        assert!(matches!(
            review(urls),
            Ok(Request::ReviewLinks {
                duplicates: 999,
                ..
            })
        ));
        assert!(review(vec![prefix.to_string(); links::MAX_LINKS + 1]).is_err());
        let limit = format!(
            "{prefix}{}",
            "a".repeat(links::MAX_LINK_BYTES - prefix.len())
        );
        assert!(review(vec![limit.clone()]).is_ok());
        assert!(review(vec![format!("{limit} ")]).is_err());
        assert!(review(vec![format!("{prefix}{}", "é".repeat(3000))]).is_err());
        assert!(review(vec![limit; 8]).is_err());
    }

    #[test]
    fn capture_drops_unusable_source_pages_and_keeps_the_download() -> Result<()> {
        let capture = |page: &str| -> Result<Option<String>> {
            let request = read_value(json!({
                "action":"capture", "url":"https://files.test/file?token=1",
                "original":"https://origin.test/get?token=2", "source_page":page
            }))?;
            let Request::Capture { source_page, .. } = request else {
                panic!()
            };
            Ok(source_page)
        };
        assert_eq!(
            capture("HTTPS://Origin.test:443/items")?.as_deref(),
            Some("https://origin.test/items")
        );
        for page in [
            "https://files.test/file",
            "https://ORIGIN.test:443/get",
            "https://origin.test/items?",
            "https://origin.test/items#private",
            "https://user@origin.test/items",
            "file:///private",
        ] {
            assert!(capture(page)?.is_none());
        }
        let prefix = "https://origin.test/";
        let limit = format!("{prefix}{}", "p".repeat(8192 - prefix.len()));
        assert!(capture(&limit)?.is_some());
        assert!(capture(&format!("{limit}p"))?.is_none());
        assert!(capture(&format!("{prefix}{}", "é".repeat(1400)))?.is_none());
        Ok(())
    }

    #[test]
    fn store_checks_cover_all_review_and_capture_urls() -> Result<()> {
        let ordinary = "https://example.org/file";
        let blocked = "HTTPS://Part.GoogleVideo.com.:443/private";
        for request in [
            json!({"action":"review_links","urls":[ordinary,blocked]}),
            json!({"action":"capture","url":blocked}),
            json!({"action":"capture","url":ordinary,"original":blocked}),
            json!({"action":"capture","url":ordinary,"source_page":blocked}),
        ] {
            assert!(read_value(request)?.store_excluded());
        }
        assert!(!read_value(json!({"action":"review_links","urls":[ordinary]}))?.store_excluded());
        Ok(())
    }

    #[test]
    fn queue_requests_are_strictly_scoped_to_one_valid_job() {
        let id = Uuid::new_v4();
        for bad in [
            json!({"action":"queue","history":true}),
            json!({"action":"queue","id":id}),
            json!({"action":"control","operation":"pause"}),
            json!({"action":"control","operation":"pause","ids":[id]}),
            json!({"action":"control","operation":"pause","id":id,"url":"private-token"}),
            json!({"action":"control","operation":"pause_all","id":id}),
            json!({"action":"control","operation":"remove","id":id}),
            json!({"action":"control","operation":"open","id":id}),
            json!({"action":"control","operation":{"pause":null},"id":id}),
            json!({"action":"control","operation":0,"id":id}),
            json!({"action":"control","operation":"resume","id":id.simple().to_string()}),
            json!({"action":"control","operation":"resume","id":"private-token"}),
            json!({"action":"control","operation":"resume","id":Uuid::nil()}),
            json!({"action":"control","operation":"resume","id":"99999999-9999-4999-0999-999999999999"}),
            json!({"action":"control","operation":"retry","id":"99999999-9999-5999-8999-999999999999"}),
        ] {
            let err = read_value(bad).unwrap_err();
            assert!(!format!("{err:#}").contains("private-token"));
        }
    }

    #[test]
    fn toolbar_controls_require_the_expected_current_state() {
        use crate::model::Status::*;
        for state in [Queued, Connecting, Downloading, Retrying, Verifying] {
            assert!(Control::Pause.allows(state));
            assert!(!Control::Resume.allows(state) && !Control::Retry.allows(state));
        }
        assert!(Control::Resume.allows(Paused));
        assert!(Control::Retry.allows(Failed));
        assert!(!Control::Resume.allows(Failed) && !Control::Retry.allows(Paused));
        assert!(!Control::Pause.allows(Paused) && !Control::Pause.allows(Failed));
        for state in [Scheduled, Pausing, Completed] {
            assert!(
                ![Control::Pause, Control::Resume, Control::Retry]
                    .into_iter()
                    .any(|op| op.allows(state))
            );
        }
    }

    #[test]
    fn page_buttons_cannot_supply_a_filename_or_arbitrary_kind() {
        for bad in [
            json!({"action":"asset","kind":"image","url":"u","name":"file.exe"}),
            json!({"action":"asset","kind":"video","url":"u","original":"other"}),
            json!({"action":"asset","kind":"file","url":"u"}),
            json!({"action":"asset","url":"u"}),
        ] {
            assert!(read(&frame(&serde_json::to_vec(&bad).unwrap())[..]).is_err());
        }
    }

    #[test]
    fn rejects_short_headers_and_bodies() {
        let bytes = frame(br#"{"action":"ping"}"#);
        for end in 0..bytes.len() {
            assert!(read(&bytes[..end]).is_err());
        }
    }

    #[test]
    fn checks_request_length_before_reading_body() {
        for len in [0, MAX_REQUEST as u32 + 1, u32::MAX] {
            let mut bytes = len.to_le_bytes().to_vec();
            bytes.push(42);
            let mut input = bytes.as_slice();
            assert!(read(&mut input).is_err());
            assert_eq!(input, &[42]);
        }
        let mut body = br#" {"action":"ping"}"#.to_vec();
        body.resize(MAX_REQUEST, b' ');
        assert!(matches!(read(&frame(&body)[..]), Ok(Request::Ping)));
    }

    #[test]
    fn rejects_malformed_or_unexpected_input_without_echoing_it() {
        for body in [
            r#"{"action":"ping""#,
            r#"{"action":"ping"}{}"#,
            r#"["ping"]"#,
            r#"{"action":"private-token"}"#,
            r#"{"action":"ping","private-token":true}"#,
            r#"{"action":"show","url":"https://example.org"}"#,
            r#"{"action":"overview","id":1}"#,
            r#"{"action":"add","url":"u","private-token":null}"#,
            r#"{"action":"add","url":"u","url":"v"}"#,
            r#"{"action":"ping","action":"ping"}"#,
            r#"{"action":"media","url":"u"}"#,
            r#"{"action":"capture","url":"u","size":-1}"#,
            r#"{"action":"capture","url":"u","size":"private-token"}"#,
        ] {
            let err = read(&frame(body.as_bytes())[..]).unwrap_err();
            assert!(!format!("{err:#}").contains("private-token"));
        }
        assert!(read(&frame(b"{\xff}")[..]).is_err());
    }

    #[test]
    fn writes_little_endian_byte_length_and_flushes() {
        #[derive(Default)]
        struct Sink {
            bytes: Vec<u8>,
            flushed: bool,
        }
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                let n = data.len().min(2);
                self.bytes.extend_from_slice(&data[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushed = true;
                Ok(())
            }
        }
        let mut sink = Sink::default();
        write(&mut sink, &json!("é")).unwrap();
        assert_eq!(sink.bytes, b"\x04\0\0\0\"\xc3\xa9\"");
        assert!(sink.flushed);
    }

    #[test]
    fn enforces_encoded_response_limit_before_writing() {
        let mut output = Vec::new();
        let value = Value::String("a".repeat(MAX_RESPONSE - 2));
        write(&mut output, &value).unwrap();
        assert_eq!(output.len(), MAX_RESPONSE + 4);
        output.clear();
        let oversized = Value::String("\n".repeat(MAX_RESPONSE / 2));
        assert!(write(&mut output, &oversized).is_err());
        assert!(output.is_empty());
    }

    #[test]
    fn requires_the_exact_extension_origin() {
        let id = "abcdefghijklmnopabcdefghijklmnop";
        let origin = format!("chrome-extension://{id}/");
        check_origin(&origin, id).unwrap();
        for invalid in [
            format!("https://{id}/"),
            format!("chrome-extension://{id}"),
            format!("chrome-extension://{id}.example/"),
            format!("{origin}private-token"),
            format!("{origin}?private-token"),
            origin.to_uppercase(),
        ] {
            let err = check_origin(&invalid, id).unwrap_err();
            assert!(!format!("{err:#}").contains("private-token"));
        }
        assert!(check_origin(&origin, &"b".repeat(32)).is_err());
        assert!(check_origin("chrome-extension:///", "").is_err());
    }
}
