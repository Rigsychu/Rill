//! Discover the selected HTTP representation and validate responses before writing bytes.

mod duplicates;
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{
        ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE,
        CONTENT_TYPE, DATE, ETAG, HeaderMap, HeaderName, LAST_MODIFIED, RANGE,
    },
};

#[derive(Debug, Clone)]
pub struct Probe {
    pub final_url: String,
    pub total: Option<u64>,
    /// The server honored the range request and supplied the complete size.
    /// Reusing bytes across requests also needs a stable validator.
    pub ranges: bool,
    pub validator: Option<String>,
    pub suggested: Option<String>,
    pub attachment: bool,
    pub mime: Option<String>,
    pub(crate) duplicates: Option<duplicates::Copies>,
}

/// Probe with a one-byte GET. HEAD and Accept-Ranges alone cannot establish
/// that the origin actually honors ranges. Never buffer an ignored range.
pub async fn probe(client: &Client, url: &str) -> Result<Probe> {
    Ok(open(client, url).await?.0)
}

/// Reuse a server's full response when it ignores Range. Issuing a second
/// GET here wastes bandwidth and breaks single-use download links.
pub async fn open(client: &Client, url: &str) -> Result<(Probe, Option<Response>)> {
    let mut target = Url::parse(url).map_err(|_| anyhow!("Invalid download URL"))?;
    check_url(&target)?;
    target.set_fragment(None);
    let mut response = request(client, &target, true).await?;

    let (total, ranges) = match response.status() {
        StatusCode::PARTIAL_CONTENT => {
            let total = partial(response.headers(), response.url().path(), 0, 0)?;
            (total, total.is_some())
        }
        StatusCode::RANGE_NOT_SATISFIABLE if matches!(byte_spec(response.headers()), Ok("*/0")) => {
            // The enclosing response can describe an HTML error page.
            return Ok((
                Probe {
                    final_url: response.url().to_string(),
                    total: Some(0),
                    ranges: false,
                    validator: None,
                    suggested: None,
                    attachment: false,
                    mime: None,
                    duplicates: None,
                },
                None,
            ));
        }
        StatusCode::BAD_REQUEST | StatusCode::RANGE_NOT_SATISFIABLE
            if !response
                .headers()
                .contains_key(reqwest::header::RETRY_AFTER) =>
        {
            // Some servers reject any Range header. A normal GET may still work.
            drop(response);
            response = request(client, &target, false).await?;
            (check_full(&response)?, false)
        }
        _ => (check_full(&response)?, false),
    };
    let headers = response.headers();
    let disposition = field(headers, CONTENT_DISPOSITION).ok().flatten();
    let meta = Probe {
        final_url: response.url().to_string(),
        total,
        ranges,
        validator: validator(headers),
        suggested: disposition.and_then(crate::names::from_disposition),
        attachment: disposition.is_some_and(|d| {
            d.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("attachment")
        }),
        mime: media_type(headers)?.map(str::to_ascii_lowercase),
        duplicates: duplicates::read(response.url(), headers),
    };
    let full = (response.status() != StatusCode::PARTIAL_CONTENT).then_some(response);
    Ok((meta, full))
}

fn check_url(url: &Url) -> Result<()> {
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host().is_some(),
        "Only HTTP and HTTPS downloads are supported"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Remove embedded credentials from the download URL"
    );
    Ok(())
}

async fn request(client: &Client, url: &Url, ranged: bool) -> Result<Response> {
    let mut request = client.get(url.clone()).header(ACCEPT_ENCODING, "identity");
    if ranged {
        request = request.header(RANGE, "bytes=0-0");
    }
    let response = request.send().await.map_err(|err| {
        let message = if err.is_timeout() {
            "Timed out while checking the download"
        } else if err.is_redirect() {
            "The server returned an invalid or excessive series of redirects"
        } else if err.is_connect() {
            "Could not connect to the server. Check the network and TLS certificate"
        } else {
            "Could not read the server's response"
        };
        // Keep the typed error in the chain for retry classification.
        anyhow::Error::new(err.without_url()).context(message)
    })?;
    check_url(response.url())?;
    ensure!(
        url.scheme() != "https" || response.url().scheme() == "https",
        "The download redirected to an insecure HTTP address"
    );
    Ok(response)
}

fn checked_status(response: &Response) -> Result<StatusCode> {
    let status = response.status();
    let check = response
        .error_for_status_ref()
        .map_err(reqwest::Error::without_url)
        .with_context(|| format!("The server returned HTTP {status}"));
    if let Err(error) = check {
        if let Some(wait) = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|s| s.to_str().ok())
            .and_then(|s| crate::retry::retry_after(s, std::time::SystemTime::now()))
        {
            return Err(error.context(Wait(wait, status)));
        }
        return Err(error);
    }
    Ok(status)
}

#[derive(Debug)]
pub struct Wait(pub std::time::Duration, StatusCode);
impl std::fmt::Display for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The server returned HTTP {}", self.1)
    }
}

/// Validate an ordinary, unsegmented GET. The stream reader must also check
/// the actual byte count against the reported size, when known.
pub fn check_full(response: &Response) -> Result<Option<u64>> {
    let status = checked_status(response)?;
    ensure!(
        matches!(status, StatusCode::OK | StatusCode::NO_CONTENT),
        "Expected a complete file, received HTTP {status}"
    );
    let headers = response.headers();
    ensure!(
        !headers.contains_key(CONTENT_RANGE),
        "Unexpected partial file in a full download"
    );
    let length = wire_length(headers, response.url().path())?;
    if status == StatusCode::NO_CONTENT {
        ensure!(
            length.unwrap_or(0) == 0,
            "Invalid length for an empty response"
        );
        return Ok(Some(0));
    }
    Ok(length)
}

/// Validate a single segment. Both offsets are inclusive. The caller sends
/// the validator in If-Range and checks the actual byte count while streaming.
pub fn check_range(
    response: &Response,
    start: u64,
    end: u64,
    total: u64,
    validator: Option<&str>,
) -> Result<()> {
    let status = checked_status(response)?;
    if status == StatusCode::OK {
        bail!("The file changed or the server ignored the requested range");
    }
    ensure!(
        status == StatusCode::PARTIAL_CONTENT,
        "Expected a byte range, received HTTP {status}"
    );
    let headers = response.headers();
    ensure!(
        partial(headers, response.url().path(), start, end)? == Some(total),
        "The file size changed during download"
    );
    if let Some(expected) = validator {
        check_validator(headers, expected)?;
    }
    Ok(())
}

// Reject ambiguous or non-text values for fields that must appear only once.
fn field(headers: &HeaderMap, key: HeaderName) -> Result<Option<&str>> {
    let mut values = headers.get_all(&key).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    ensure!(
        values.next().is_none(),
        "Duplicate {key} in server response"
    );
    // A filename in Content-Disposition may contain literal UTF-8.
    let text = std::str::from_utf8(value.as_bytes())
        .map_err(|_| anyhow!("Invalid {key} in server response"))?;
    Ok(Some(text.trim_ascii()))
}

pub(crate) fn media_type(headers: &HeaderMap) -> Result<Option<&str>> {
    // Some mirrors repeat Content-Type, and a proxy can join those lines.
    // Compare the whole field including parameters before extracting the MIME.
    let mut seen = None;
    for value in headers.get_all(CONTENT_TYPE) {
        let text = std::str::from_utf8(value.as_bytes()).context("Invalid Content-Type")?;
        let mut quoted = false;
        let mut escaped = false;
        for entry in text.split(|c| {
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            } else if !quoted && c == ',' {
                return true;
            }
            false
        }) {
            let entry = entry.trim_ascii();
            ensure!(
                *seen.get_or_insert(entry) == entry,
                "Conflicting Content-Type values in server response"
            );
        }
        ensure!(!quoted, "Invalid quoted Content-Type parameter");
    }
    Ok(seen
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        .filter(|s| !s.is_empty()))
}

fn decimal(s: &str) -> Result<u64> {
    ensure!(
        s.bytes().all(|c| c.is_ascii_digit()),
        "Invalid file size or byte position"
    );
    s.parse().context("Invalid file size or byte position")
}

fn gzip_archive(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or_default();
    let decoded = percent_encoding::percent_decode_str(leaf).decode_utf8_lossy();
    decoded
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gz") || ext.eq_ignore_ascii_case("tgz"))
}

fn wire_length(headers: &HeaderMap, path: &str) -> Result<Option<u64>> {
    let mime = media_type(headers)?;
    ensure!(
        !mime.is_some_and(|m| m.eq_ignore_ascii_case("multipart/byteranges")),
        "Unexpected multipart byte range"
    );
    if let Some(encoding) = field(headers, CONTENT_ENCODING)? {
        // Some origins label an existing .tar.gz as gzip-encoded tar even
        // for identity requests. client::build disables all auto-decoding,
        // so wire lengths and range offsets still refer to the archive bytes.
        let archive = (encoding.eq_ignore_ascii_case("gzip")
            || encoding.eq_ignore_ascii_case("x-gzip"))
            && gzip_archive(path)
            && !mime.is_some_and(|m| {
                m.eq_ignore_ascii_case("text/html")
                    || m.eq_ignore_ascii_case("application/xhtml+xml")
            });
        ensure!(
            encoding.eq_ignore_ascii_case("identity") || archive,
            "The server encoded the file despite an identity request"
        );
    }
    field(headers, CONTENT_LENGTH)?.map(decimal).transpose()
}

fn byte_spec(headers: &HeaderMap) -> Result<&str> {
    let (unit, spec) = field(headers, CONTENT_RANGE)?
        .and_then(|s| s.split_once(' '))
        .context("Missing or invalid Content-Range")?;
    ensure!(unit.eq_ignore_ascii_case("bytes"), "Unsupported range unit");
    Ok(spec)
}

fn partial(headers: &HeaderMap, path: &str, start: u64, end: u64) -> Result<Option<u64>> {
    let (bounds, size) = byte_spec(headers)?
        .split_once('/')
        .context("Invalid Content-Range")?;
    let (first, last) = bounds.split_once('-').context("Invalid range boundaries")?;
    ensure!(
        start <= end && decimal(first)? == start && decimal(last)? == end,
        "The server sent different bytes than requested"
    );
    let total = (size != "*").then(|| decimal(size)).transpose()?;
    ensure!(
        total.is_none_or(|n| end < n),
        "Byte range exceeds the file size"
    );
    if let Some(length) = wire_length(headers, path)? {
        ensure!(
            (end - start).checked_add(1) == Some(length),
            "The range length differs from the requested size"
        );
    }
    Ok(total)
}

fn strong_tag(tag: &str) -> bool {
    tag.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .is_some_and(|s| s.bytes().all(|c| c.is_ascii_graphic() && c != b'"'))
}

pub(crate) fn validator(headers: &HeaderMap) -> Option<String> {
    // RFC 9110 sections 8.8.2.2 and 13.1.5. Never substitute a date for a weak
    // tag. Allow a minute for clock skew before treating a date as strong.
    if let Some(tag) = field(headers, ETAG).ok()? {
        return strong_tag(tag).then(|| tag.to_owned());
    }
    let raw = field(headers, LAST_MODIFIED).ok()??;
    let modified = httpdate::parse_http_date(raw).ok()?;
    let date = httpdate::parse_http_date(field(headers, DATE).ok()??).ok()?;
    (date.duration_since(modified).ok()?.as_secs() >= 60).then(|| raw.to_owned())
}

fn check_validator(headers: &HeaderMap, expected: &str) -> Result<()> {
    let matches = if strong_tag(expected) {
        field(headers, ETAG)? == Some(expected)
    } else {
        // A 206 following If-Range may omit Last-Modified (RFC 9110 15.3.7).
        httpdate::parse_http_date(expected).is_ok()
            && field(headers, LAST_MODIFIED)?.is_none_or(|v| v == expected)
    };
    ensure!(matches, "The file version changed during download");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(spec: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(CONTENT_RANGE, spec.parse().unwrap());
        h
    }

    #[test]
    fn range_length_is_distinct_from_total_size() {
        let mut h = range("Bytes 2-4/10");
        h.insert(CONTENT_LENGTH, "3".parse().unwrap());
        assert_eq!(partial(&h, "/file", 2, 4).unwrap(), Some(10));
        assert!(partial(&h, "/file", 1, 3).is_err());
        h.insert(CONTENT_LENGTH, "10".parse().unwrap());
        assert!(partial(&h, "/file", 2, 4).is_err());
        assert_eq!(partial(&range("bytes 0-0/*"), "/file", 0, 0).unwrap(), None);
    }

    #[test]
    fn malformed_and_ambiguous_ranges_fail_closed() {
        for spec in [
            "bytes 0-0/0",
            "bytes */1",
            "items 0-0/1",
            "bytes +0-0/1",
            "bytes 0-0/1,3-5/6",
            "bytes 0-0/18446744073709551616",
        ] {
            assert!(partial(&range(spec), "/file", 0, 0).is_err(), "{spec}");
        }
        let mut h = range("bytes 0-0/1");
        h.append(CONTENT_RANGE, "bytes 0-0/1".parse().unwrap());
        assert!(partial(&h, "/file", 0, 0).is_err());
        assert!(partial(&range("bytes 5-3/9"), "/file", 5, 3).is_err());
    }

    #[test]
    fn rejects_encodings_and_multipart() {
        let mut h = range("bytes 0-0/10");
        h.insert(CONTENT_ENCODING, "gzip".parse().unwrap());
        assert!(partial(&h, "/file", 0, 0).is_err());
        h.remove(CONTENT_ENCODING);
        h.insert(
            CONTENT_TYPE,
            "MULTIPART/byteranges; boundary=b".parse().unwrap(),
        );
        assert!(partial(&h, "/file", 0, 0).is_err());
        h.append(CONTENT_TYPE, "text/plain".parse().unwrap());
        assert!(partial(&h, "/file", 0, 0).is_err());
    }

    #[test]
    fn only_identical_content_types_can_repeat() {
        let mut h = range("bytes 0-0/10");
        let value = r#"application/x-tar; name="a,b.tar""#;
        h.insert(CONTENT_TYPE, value.parse().unwrap());
        h.append(CONTENT_TYPE, format!("{value}, {value}").parse().unwrap());
        assert_eq!(media_type(&h).unwrap(), Some("application/x-tar"));
        assert_eq!(partial(&h, "/file", 0, 0).unwrap(), Some(10));
        for conflict in ["text/html", "application/x-tar; name=other"] {
            let mut conflicting = h.clone();
            conflicting.append(CONTENT_TYPE, conflict.parse().unwrap());
            assert!(media_type(&conflicting).is_err());
            assert!(wire_length(&conflicting, "/file").is_err());
            assert!(partial(&conflicting, "/file", 0, 0).is_err());
        }
        h.insert(
            CONTENT_TYPE,
            "application/x-tar, text/html".parse().unwrap(),
        );
        assert!(media_type(&h).is_err());
        h.insert(CONTENT_LENGTH, "1".parse().unwrap());
        h.append(CONTENT_LENGTH, "1".parse().unwrap());
        assert!(field(&h, CONTENT_LENGTH).is_err());
    }

    #[test]
    fn gzip_exception_is_limited_to_archive_filenames_and_single_codings() {
        let mut h = range("bytes 2-4/10");
        h.insert(CONTENT_LENGTH, "3".parse().unwrap());
        for encoding in ["gzip", "X-GZIP"] {
            h.insert(CONTENT_ENCODING, encoding.parse().unwrap());
            for path in ["/a.tar.gz", "/B.TGZ", "/file%2Egz"] {
                assert_eq!(partial(&h, path, 2, 4).unwrap(), Some(10));
                assert!(partial(&h, path, 2, 5).is_err());
            }
            for path in ["/a.gz.txt", "/a.gz/", "/a.tgz/file", "/file"] {
                assert!(partial(&h, path, 2, 4).is_err());
            }
        }
        let link = Url::parse("https://example.org/doc?file=archive.gz#archive.tgz").unwrap();
        assert!(wire_length(&h, link.path()).is_err());
        for encoding in ["br", "deflate", "gzip, gzip", "identity, gzip"] {
            h.insert(CONTENT_ENCODING, encoding.parse().unwrap());
            assert!(wire_length(&h, "/a.tar.gz").is_err());
        }
        h.insert(CONTENT_ENCODING, "gzip".parse().unwrap());
        h.insert(CONTENT_TYPE, "text/html; charset=utf-8".parse().unwrap());
        assert!(wire_length(&h, "/a.tar.gz").is_err());
    }

    #[tokio::test]
    async fn rill_client_preserves_raw_archive_bytes() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        // A gzip stream containing "Rill". The partial response starts inside it.
        const DATA: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\xff\x0b\xca\xcc\xc9\x01\x00\x42\xe1\x0a\x8a\x04\x00\x00\x00";
        let client = crate::client::build().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/file.tar.gz?key=abc",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            for (status, body) in [
                ("200 OK", DATA),
                (
                    "206 Partial Content\r\nContent-Range: bytes 8-23/24",
                    &DATA[8..],
                ),
            ] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    assert_ne!(stream.read_line(&mut request).await.unwrap(), 0);
                }
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains("accept-encoding: identity\r\n")
                );
                let headers = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/x-tar\r\nContent-Type: application/x-tar\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(body).await.unwrap();
            }
        });
        let (meta, full) = open(&client, &url).await.unwrap();
        assert_eq!(meta.total, Some(24));
        assert_eq!(full.unwrap().bytes().await.unwrap().as_ref(), DATA);
        let resp = client
            .get(url)
            .header(RANGE, "bytes=8-23")
            .send()
            .await
            .unwrap();
        check_range(&resp, 8, 23, 24, None).unwrap();
        assert_eq!(resp.bytes().await.unwrap().as_ref(), &DATA[8..]);
        server.await.unwrap();
    }

    #[test]
    fn rejects_unsupported_urls_without_disclosing_them() {
        for raw in [
            "ftp://example.org/token",
            "https://user:token@example.org/a",
        ] {
            let err = check_url(&Url::parse(raw).unwrap()).unwrap_err();
            assert!(!err.to_string().contains("token"));
        }
        assert!(check_url(&Url::parse("http://localhost:8080/file").unwrap()).is_ok());
    }

    #[test]
    fn validator_strength_and_changes() {
        let mut h = HeaderMap::new();
        let modified = "Wed, 21 Oct 2015 07:28:00 GMT";
        h.insert(LAST_MODIFIED, modified.parse().unwrap());
        assert!(validator(&h).is_none());
        h.insert(DATE, "Wed, 21 Oct 2015 07:28:01 GMT".parse().unwrap());
        assert!(validator(&h).is_none());
        h.insert(DATE, "Wed, 21 Oct 2015 07:30:00 GMT".parse().unwrap());
        assert_eq!(validator(&h).as_deref(), Some(modified));
        h.insert(ETAG, r#"W/"weak""#.parse().unwrap());
        assert!(validator(&h).is_none());
        h.insert(ETAG, r#""v1""#.parse().unwrap());
        assert_eq!(validator(&h).as_deref(), Some(r#""v1""#));
        assert!(check_validator(&h, r#""v1""#).is_ok());
        assert!(check_validator(&h, r#""v2""#).is_err());
        assert!(check_validator(&HeaderMap::new(), r#""v1""#).is_err());
        assert!(check_validator(&HeaderMap::new(), modified).is_ok());
        assert!(!strong_tag(r#""v1", "v2""#));
    }
}
