//! Metadata for the explicit "Check files" action. Even a HEAD request can
//! spend a one-time link. Share repeated links only within this invocation.

use crate::{client, links, model::Capture, names, probe, quality};
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{
        ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE,
        HeaderMap, HeaderName, RANGE,
    },
};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};
use tokio::{sync::Semaphore, time::timeout};

const MAX_FILES: usize = 50;
const CONCURRENT: usize = 4;
const CHECK_TIMEOUT: Duration = Duration::from_secs(8);
const BATCH_TIMEOUT: Duration = Duration::from_secs(20);
// Share the limit across dialogs, including a second check started while
// the first one is still in progress. Dropping the future cancels its I/O.
static SLOTS: Semaphore = Semaphore::const_new(CONCURRENT);

const TIMED_OUT: &str = "The file check timed out. Try again later.";
const INVALID_RESPONSE: &str = "The site returned incomplete or conflicting file details.";
const INDIRECT: &str =
    "Only direct files can be checked. Open video pages, playlists and torrents separately.";
const WEB_PAGE: &str = "The site returned a web page. Sign in or copy a fresh download link.";

// All messages come from this module. Never forward a request error, server
// text, redirect address or signed query to the editor.
type Check<T> = Result<T, &'static str>;

#[derive(Clone, Default, serde::Serialize)]
struct Preview {
    name: Option<String>,
    size: Option<u64>,
    resumable: Option<bool>,
    error: Option<&'static str>,
}

impl Preview {
    fn failed(message: &'static str) -> Self {
        Self {
            error: Some(message),
            ..Self::default()
        }
    }
}

/// One result per input row, including skipped links and duplicate URLs.
pub async fn check_files(urls: Vec<String>) -> Result<Value> {
    ensure!(
        urls.len() <= MAX_FILES,
        "Check up to {MAX_FILES} links at a time."
    );
    // Bound the time a whole page of stalled requests can hold the editor.
    // Keep each finished row and cancel outstanding work at the deadline.
    let mut rows = vec![Preview::failed(TIMED_OUT); urls.len()];
    let mut groups = HashMap::<Url, Vec<usize>>::new();
    for (index, raw) in urls.into_iter().enumerate() {
        match direct_url(&raw) {
            Ok(url) => groups.entry(url).or_default().push(index),
            Err(message) => rows[index] = Preview::failed(message),
        }
    }
    if !groups.is_empty() {
        let client =
            client::build().map_err(|_| anyhow::anyhow!("Could not start file checks."))?;
        let mut ordered: Vec<_> = groups.into_iter().collect();
        ordered.sort_unstable_by_key(|(_, indices)| indices[0]);
        let mut checks = stream::iter(ordered)
            .map(|(url, indices)| {
                let client = &client;
                async move {
                    let _slot = SLOTS.acquire().await.expect("preview semaphore stays open");
                    let row = timeout(CHECK_TIMEOUT, request(client, &url))
                        .await
                        .unwrap_or(Err(TIMED_OUT))
                        .unwrap_or_else(Preview::failed);
                    (indices, row)
                }
            })
            .buffer_unordered(CONCURRENT);
        let _ = timeout(BATCH_TIMEOUT, async {
            while let Some((indices, row)) = checks.next().await {
                for index in indices {
                    rows[index] = row.clone();
                }
            }
        })
        .await;
    }
    Ok(serde_json::to_value(rows)?)
}

fn direct_url(raw: &str) -> Check<Url> {
    if raw
        .trim()
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("magnet"))
    {
        return Err(INDIRECT);
    }
    let link = links::normalize(raw)
        .map_err(|_| "Use a valid HTTP or HTTPS link without embedded credentials.")?;
    let url = Url::parse(&link).map_err(|_| "Use a valid HTTP or HTTPS link.")?;
    check_target(&url)?;
    Ok(url)
}

fn check_target(url: &Url) -> Check<()> {
    if quality::supported(url.as_str())
        || quality::playlist_url(url.as_str()).is_some()
        || names::from_url(url.as_str())
            .rsplit_once('.')
            .is_some_and(|(_, ext)| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "m3u" | "m3u8" | "mpd" | "pls" | "torrent"
                )
            })
    {
        return Err(INDIRECT);
    }
    Ok(())
}

fn network_error(error: reqwest::Error) -> &'static str {
    if error.is_timeout() {
        TIMED_OUT
    } else if error.is_redirect() {
        "The site redirected this link too many times or to an unsafe address."
    } else {
        "Could not reach the file. Check your connection and try again."
    }
}

async fn request(client: &Client, original: &Url) -> Check<Preview> {
    let head = client
        .head(original.clone())
        .send()
        .await
        .map_err(network_error)?;
    check_target(head.url())?;
    if !matches!(
        head.status(),
        StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        let row = describe(original, &head, false)?;
        if row.size.is_some() || !head_allows_range(head.headers()) {
            return Ok(row);
        }
    }

    // Do not use probe::open here. A download may retry a rejected range
    // with a full GET. A preview only inspects headers, even if Range is ignored.
    let target = head.url().clone();
    drop(head);
    let response = client
        .get(target)
        .header(RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(network_error)?;
    check_target(response.url())?;
    describe(original, &response, true)
}

fn single(headers: &HeaderMap, key: HeaderName) -> Option<&str> {
    let mut fields = headers.get_all(key).iter();
    let value = fields.next()?;
    if fields.next().is_some() {
        return None;
    }
    Some(std::str::from_utf8(value.as_bytes()).ok()?.trim_ascii())
}

fn head_allows_range(headers: &HeaderMap) -> bool {
    !single(headers, ACCEPT_RANGES).is_some_and(|s| s.eq_ignore_ascii_case("none"))
}

fn partial_size(response: &Response, range: &str, mime: Option<&str>) -> Check<Option<u64>> {
    // A valid response can leave the overall length unknown. In that case
    // Content-Length is only the length of the requested byte, never the file.
    if range.eq_ignore_ascii_case("bytes 0-0/*") {
        let headers = response.headers();
        if (headers.contains_key(CONTENT_LENGTH) && single(headers, CONTENT_LENGTH) != Some("1"))
            || (headers.contains_key(CONTENT_ENCODING)
                && !single(headers, CONTENT_ENCODING)
                    .is_some_and(|s| s.eq_ignore_ascii_case("identity")))
            || mime.is_some_and(|m| m.eq_ignore_ascii_case("multipart/byteranges"))
        {
            return Err(INVALID_RESPONSE);
        }
        return Ok(None);
    }
    let total = range
        .rsplit_once('/')
        .and_then(|(_, size)| size.parse::<u64>().ok())
        .ok_or(INVALID_RESPONSE)?;
    probe::check_range(response, 0, 0, total, None).map_err(|_| INVALID_RESPONSE)?;
    Ok(Some(total))
}

fn describe(original: &Url, response: &Response, ranged: bool) -> Check<Preview> {
    let status = response.status();
    let headers = response.headers();
    let range = single(headers, CONTENT_RANGE);
    if ranged
        && status == StatusCode::RANGE_NOT_SATISFIABLE
        && range.is_some_and(|s| s.eq_ignore_ascii_case("bytes */0"))
    {
        // The accompanying error page does not describe the empty file.
        return Ok(Preview {
            name: Some(names::response_name(original, response.url(), None, None)),
            size: Some(0),
            resumable: Some(false),
            error: None,
        });
    }
    if !status.is_success() {
        return Err(match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                "Access denied. Sign in or copy a fresh download link."
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => {
                "File not found. Check the link or get a new one."
            }
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                "The site is busy. Try again later."
            }
            _ => "The site could not provide file details. Check the link.",
        });
    }
    let mime = probe::media_type(headers).map_err(|_| INVALID_RESPONSE)?;
    (Capture { size: None })
        .check(mime, None)
        .map_err(|_| WEB_PAGE)?;
    if mime.is_some_and(|m| {
        matches!(
            m.to_ascii_lowercase().as_str(),
            "application/vnd.apple.mpegurl"
                | "application/x-mpegurl"
                | "audio/mpegurl"
                | "audio/x-mpegurl"
                | "application/dash+xml"
                | "application/x-bittorrent"
        )
    }) {
        return Err(INDIRECT);
    }

    // Rill needs a stable validator as well as ranges and a positive size.
    // HEAD can only advertise this capability. The actual transfer verifies it.
    let stable = probe::validator(headers).is_some();
    let (size, resumable) = if ranged && status == StatusCode::PARTIAL_CONTENT {
        let total = partial_size(response, range.ok_or(INVALID_RESPONSE)?, mime)?;
        (total, Some(stable && total.is_some()))
    } else {
        let size = probe::check_full(response).map_err(|_| INVALID_RESPONSE)?;
        let resumable = if ranged || size == Some(0) || !head_allows_range(headers) {
            Some(false)
        } else if single(headers, ACCEPT_RANGES).is_some_and(|s| s.eq_ignore_ascii_case("bytes")) {
            Some(stable && size.is_some())
        } else {
            None
        };
        (size, resumable)
    };
    let suggested = single(headers, CONTENT_DISPOSITION).and_then(names::from_disposition);
    Ok(Preview {
        name: Some(names::response_name(
            original,
            response.url(),
            suggested.as_deref(),
            mime,
        )),
        size,
        resumable,
        error: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
    };

    async fn receive(listener: &TcpListener) -> (TcpStream, String) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut request).await.unwrap(), 0);
        }
        let headers = request.to_ascii_lowercase();
        assert!(headers.contains("\r\naccept-encoding: identity\r\n"));
        assert!(!headers.contains("\r\nreferer:"));
        if headers.starts_with("get ") {
            assert!(headers.contains("\r\nrange: bytes=0-0\r\n"));
        } else {
            assert!(headers.starts_with("head ") && !headers.contains("\r\nrange:"));
        }
        (
            reader.into_inner(),
            request.lines().next().unwrap().to_owned(),
        )
    }

    // Deliberately keep connections open without sending a single body byte.
    // Even a server that ignores Range must not keep the check waiting.
    async fn fixture(
        paths: &[&str],
        reply: fn(&str, &str) -> &'static str,
    ) -> (Value, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let urls = paths.iter().map(|path| format!("{base}{path}")).collect();
        let mut log = Vec::new();
        let server = async {
            let mut held = Vec::new();
            loop {
                let (mut socket, line) = receive(&listener).await;
                let mut parts = line.split_ascii_whitespace();
                let answer = reply(parts.next().unwrap(), parts.next().unwrap());
                log.push(line);
                let message = format!("HTTP/1.1 {answer}\r\nConnection: close\r\n\r\n");
                socket.write_all(message.as_bytes()).await.unwrap();
                held.push(socket);
            }
        };
        let rows = tokio::select! {
            _ = server => unreachable!(),
            result = timeout(Duration::from_secs(5), check_files(urls)) => result.unwrap().unwrap(),
        };
        (rows, log)
    }

    #[tokio::test]
    async fn validates_before_contacting_any_site() {
        assert_eq!(check_files(vec![]).await.unwrap(), json!([]));
        let too_many = vec!["http://127.0.0.1/one-time".to_owned(); MAX_FILES + 1];
        assert!(check_files(too_many).await.is_err());
        for raw in [
            "https://youtu.be/abcdefghijk",
            "https://x.com/user/status/123",
            "https://www.youtube.com/playlist?list=PL123",
            "MAGNET:?xt=private",
            "http://127.0.0.1/path%2EM3U8?sig=secret",
            "http://127.0.0.1/file.torrent",
        ] {
            assert_eq!(direct_url(raw), Err(INDIRECT));
        }
        let rows = check_files(vec![
            "file:///private/file".into(),
            "http://user:secret@127.0.0.1/private".into(),
            "magnet:?xt=private".into(),
        ])
        .await
        .unwrap();
        for row in rows.as_array().unwrap() {
            assert!(row["error"].is_string());
            assert!(row["name"].is_null() && row["size"].is_null() && row["resumable"].is_null());
        }
        assert!(!rows.to_string().contains("secret"));
        assert!(!rows.to_string().contains("private"));
    }

    #[tokio::test]
    async fn head_only_preserves_order_and_reuses_normalized_links() {
        let (rows, log) = fixture(
            &["/first?sig=a%2Fb+Z#one", "/second", "/first?sig=a%2Fb+Z#two", "/weak", "/unknown"],
            |method, path| {
                assert_eq!(method, "HEAD");
                match path {
                    "/first?sig=a%2Fb+Z" => "302 Found\r\nLocation: /cdn?id=secret",
                    "/cdn?id=secret" => "200 OK\r\nContent-Length: 57\r\nAccept-Ranges: Bytes\r\nETag: \"v1\"\r\nContent-Disposition: attachment; filename*=UTF-8''..%2Fcaf%C3%A9.pdf",
                    "/second" => "200 OK\r\nContent-Type: image/png\r\nContent-Length: 5",
                    "/weak" => "200 OK\r\nContent-Length: 8\r\nAccept-Ranges: bytes\r\nETag: W/\"weak\"",
                    "/unknown" => "200 OK\r\nAccept-Ranges: none",
                    _ => panic!("Unexpected request"),
                }
            },
        ).await;
        assert_eq!(log.len(), 5);
        assert_eq!(
            rows[0],
            json!({"name":"café.pdf", "size":57, "resumable":true, "error":null})
        );
        assert_eq!(
            rows[1],
            json!({"name":"second.png", "size":5, "resumable":null, "error":null})
        );
        assert_eq!(rows[2], rows[0]);
        assert_eq!(rows[3]["resumable"], false);
        assert_eq!(
            rows[4],
            json!({"name":"unknown", "size":null, "resumable":false, "error":null})
        );
    }

    #[tokio::test]
    async fn full_batch_keeps_at_most_four_requests_in_flight() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let urls = (0..MAX_FILES).map(|i| format!("{base}/{i}.zip")).collect();
        let server = async {
            let mut held = Vec::new();
            for _ in 0..4 {
                held.push(receive(&listener).await);
            }
            assert!(
                timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err()
            );
            // Keep three early responses waiting and release the rest out of order.
            for i in 0..MAX_FILES {
                let (mut socket, _) = held.pop().unwrap();
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                if i + 4 < MAX_FILES {
                    held.push(receive(&listener).await);
                }
            }
        };
        let (rows, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(check_files(urls), server)
        })
        .await
        .unwrap();
        let rows = rows.unwrap();
        assert_eq!(rows.as_array().unwrap().len(), MAX_FILES);
        for i in 0..MAX_FILES {
            assert_eq!(rows[i]["name"], format!("{i}.zip"));
        }
    }

    #[tokio::test]
    async fn one_byte_fallback_validates_totals_and_never_retries_with_a_full_get() {
        let (rows, log) = fixture(&["/partial", "/ignored", "/empty", "/bad", "/rejected"], |method, path| {
            match (method, path) {
                ("HEAD", "/partial") => "200 OK\r\nAccept-Ranges: bytes",
                ("HEAD", "/ignored") => "501 Not Implemented",
                ("HEAD", _) => "405 Method Not Allowed\r\nContent-Type: text/html",
                ("GET", "/partial") => "206 Partial Content\r\nContent-Range: bytes 0-0/999\r\nContent-Length: 1\r\nETag: \"123\"",
                ("GET", "/ignored") => "200 OK\r\nContent-Length: 1000000000\r\nAccept-Ranges: bytes\r\nETag: \"123\"",
                ("GET", "/empty") => "416 Range Not Satisfiable\r\nContent-Range: bytes */0\r\nContent-Type: text/html",
                ("GET", "/bad") => "206 Partial Content\r\nContent-Range: bytes 1-1/100",
                ("GET", "/rejected") => "400 Bad Request",
                _ => panic!("Unexpected request"),
            }
        }).await;
        assert_eq!(log.len(), 10);
        assert_eq!(
            rows[0],
            json!({"name":"partial", "size":999, "resumable":true, "error":null})
        );
        assert_eq!(rows[1]["size"], 1_000_000_000);
        assert_eq!(rows[1]["resumable"], false);
        assert_eq!(
            rows[2],
            json!({"name":"empty", "size":0, "resumable":false, "error":null})
        );
        assert_eq!(rows[3]["error"], INVALID_RESPONSE);
        assert!(rows[4]["error"].is_string());
    }

    #[tokio::test]
    async fn range_without_a_total_never_becomes_a_one_byte_file() {
        let (rows, log) = fixture(&["/unknown", "/conflict"], |method, path| {
            match (method, path) {
                ("HEAD", _) => "405 Method Not Allowed",
                ("GET", "/unknown") => "206 Partial Content\r\nContent-Range: bytes 0-0/*\r\nContent-Length: 1\r\nETag: \"stable\"",
                ("GET", "/conflict") => "206 Partial Content\r\nContent-Range: bytes 0-0/*\r\nContent-Length: 2",
                _ => panic!("Unexpected request"),
            }
        }).await;
        assert_eq!(log.len(), 4);
        assert_eq!(
            rows[0],
            json!({"name":"unknown", "size":null, "resumable":false, "error":null})
        );
        assert_eq!(rows[1]["error"], INVALID_RESPONSE);
    }

    #[tokio::test]
    async fn failures_are_private_and_do_not_hide_good_rows() {
        let (rows, log) = fixture(&["/login?key=secret", "/loop", "/denied", "/ok.zip", "/expired"], |method, path| {
            match (method, path) {
                ("HEAD", "/login?key=secret") => "200 OK\r\nContent-Type: TEXT/HTML; charset=utf-8\r\nContent-Disposition: attachment; filename=private.html",
                ("HEAD", "/loop") => "302 Found\r\nLocation: /loop#secret",
                ("HEAD", "/denied") => "403 private",
                ("HEAD", "/ok.zip") => "200 OK\r\nContent-Length: 0",
                ("HEAD", "/expired") => "405 Method Not Allowed",
                ("GET", "/expired") => "200 OK\r\nContent-Type: application/xhtml+xml",
                _ => panic!("Unexpected request"),
            }
        }).await;
        assert_eq!(log.len(), 6);
        assert_eq!(rows[0]["error"], WEB_PAGE);
        assert!(rows[1]["error"].is_string() && rows[2]["error"].is_string());
        assert_eq!(rows[3]["name"], "ok.zip");
        assert_eq!(rows[4]["error"], WEB_PAGE);
        for hidden in ["secret", "private", "127.0.0.1", "http://"] {
            assert!(!rows.to_string().contains(hidden));
        }
    }

    #[tokio::test]
    async fn batch_deadline_preserves_completed_rows_and_cancels_waiting_links() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let urls = (0..MAX_FILES).map(|i| format!("{base}/{i}")).collect();
        let check = check_files(urls);
        tokio::pin!(check);
        // A request outside the first group proves a previous result was received.
        let _held = tokio::select! {
            result = &mut check => panic!("Expected more requests, got {result:?}"),
            socket = async {
                loop {
                    let (mut socket, line) = receive(&listener).await;
                    let id = line.split_ascii_whitespace().nth(1).unwrap();
                    if id[1..].parse::<usize>().unwrap() >= CONCURRENT {
                        break socket;
                    }
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\nConnection: close\r\n\r\n")
                        .await.unwrap();
                }
            } => socket,
        };
        tokio::time::pause();
        tokio::time::advance(BATCH_TIMEOUT + Duration::from_millis(1)).await;
        let rows = timeout(Duration::from_millis(10), check)
            .await
            .unwrap()
            .unwrap();
        let rows = rows.as_array().unwrap();
        assert!(rows.iter().any(|row| row["size"] == 42));
        assert!(
            rows[CONCURRENT..]
                .iter()
                .all(|row| row["error"] == TIMED_OUT)
        );
    }

    #[tokio::test]
    async fn stalled_headers_time_out_without_waiting_in_real_time() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/slow?token=secret",
            listener.local_addr().unwrap()
        );
        let result = check_files(vec![url]);
        tokio::pin!(result);
        let (_socket, _) = tokio::select! {
            result = &mut result => panic!("Expected a request, got {result:?}"),
            incoming = receive(&listener) => incoming,
        };
        tokio::time::pause();
        tokio::time::advance(CHECK_TIMEOUT + Duration::from_millis(1)).await;
        let rows = timeout(Duration::from_millis(10), result)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rows[0]["error"], TIMED_OUT);
    }
}
