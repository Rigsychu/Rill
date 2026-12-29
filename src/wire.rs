//! One Chrome Native Messaging frame per call. Lengths count UTF-8 payload bytes.

use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::io::{self, Read, Write};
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
        name: Option<String>,
        size: Option<u64>,
    },
    Media {
        url: String,
        quality: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Uuid>,
    },
    Inspect {
        url: String,
    },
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
    let request = serde_json::from_slice(&body).map_err(|_| anyhow!("Invalid native request"))?;
    if let Request::Media {
        delivery: Some(id), ..
    }
    | Request::Asset {
        delivery: Some(id), ..
    }
    | Request::Receipt { delivery: id } = &request
    {
        ensure!(valid_job_id(*id), "Invalid delivery ID");
    }
    Ok(request)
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
            json!({"action": "asset", "url": "https://example.org/1", "kind": "image"}),
            json!({"action": "asset", "url": "https://example.org/2", "kind": "video"}),
            json!({"action": "capture", "url": "u", "name": "café", "size": u64::MAX}),
            json!({"action": "capture", "url": "u", "name": "a.zip", "size": 100, "original": "source"}),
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
                ..
            }
        ));
    }

    #[test]
    fn queue_requests_are_strictly_scoped_to_one_valid_job() {
        let id = Uuid::new_v4();
        let read_value = |v| read(&frame(&serde_json::to_vec(&v).unwrap())[..]);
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
