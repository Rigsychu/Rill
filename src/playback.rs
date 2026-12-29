//! Stream a completed queue item to the desktop's own media element. The URL
//! contains only a job ID, never a local path. No player process or HTTP port.
use anyhow::{Result, ensure};
use rill::{
    engine::{Command, Service},
    model::{Job, Status},
    shell,
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};
use tokio::{runtime::Handle, sync::Semaphore};
use uuid::Uuid;
use wry::{
    RequestAsyncResponder,
    http::{Method, Request, Response, StatusCode},
};

const CHUNK: u64 = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct Player {
    runtime: Handle,
    service: Service,
    reads: Arc<Semaphore>,
}

impl Player {
    pub fn new(runtime: Handle, service: Service) -> Self {
        Self {
            runtime,
            service,
            reads: Arc::new(Semaphore::new(2)),
        }
    }

    pub fn serve(&self, req: Request<Vec<u8>>, responder: RequestAsyncResponder) {
        let Some(id) = item(&req) else {
            responder.respond(missing());
            return;
        };
        let service = self.service.clone();
        let reads = self.reads.clone();
        self.runtime.spawn(async move {
            let result = async {
                let _slot = reads.acquire().await?;
                let job: Job = serde_json::from_value(service.call(Command::Target { id }).await?)?;
                ensure!(job.status == Status::Completed, "Unfinished file");
                tokio::task::spawn_blocking(move || {
                    let path = job.path();
                    let file = shell::local_file(&path)?;
                    // Windows canonicalization can adjust case or resolve
                    // junctions in the folder. The file itself must be local
                    // and regular and keep the same supported media type.
                    ensure!(mime(&file) == mime(&path), "Media type changed");
                    serve_file(&file, job.done, &req)
                })
                .await?
            }
            .await;
            responder.respond(result.unwrap_or_else(|_| missing()));
        });
    }
}

fn missing() -> Response<Vec<u8>> {
    Response::builder()
        .status(404)
        .header("Cache-Control", "no-store")
        .body(Vec::new())
        .unwrap()
}

fn item(req: &Request<Vec<u8>>) -> Option<Uuid> {
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        || req.uri().host() != Some("localhost")
        || req.uri().query().is_some()
        || req
            .headers()
            .get("sec-fetch-dest")
            .is_some_and(|dest| dest != "video" && dest != "audio")
    {
        return None;
    }
    let value = req.uri().path().strip_prefix("/play/")?;
    let id = Uuid::parse_str(value).ok()?;
    (value == id.to_string()).then_some(id)
}

fn mime(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "m4a" => "audio/mp4",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" | "opus" => "audio/ogg",
            _ => return None,
        },
    )
}

fn range(value: &str, len: u64) -> Option<(u64, u64)> {
    let (a, b) = value.strip_prefix("bytes=")?.split_once('-')?;
    let number = |s: &str| {
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let start = if a.is_empty() {
        len.saturating_sub(number(b)?)
    } else {
        number(a)?
    };
    let end = if a.is_empty() || b.is_empty() {
        len.checked_sub(1)?
    } else {
        number(b)?.min(len.checked_sub(1)?)
    };
    (start <= end).then(|| (start, end.min(start.saturating_add(CHUNK - 1))))
}

fn serve_file(path: &Path, expected: u64, req: &Request<Vec<u8>>) -> Result<Response<Vec<u8>>> {
    let Some(kind) = mime(path) else {
        return Ok(missing());
    };
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(len > 0 && len == expected, "Media length changed");
    let mut reply = Response::builder()
        .header("Content-Type", kind)
        .header("Accept-Ranges", "bytes")
        .header("X-Content-Type-Options", "nosniff")
        .header("Cross-Origin-Resource-Policy", "same-origin")
        .header("Cache-Control", "no-store");
    if req.method() == Method::HEAD {
        return Ok(reply.header("Content-Length", len).body(Vec::new())?);
    }
    let header = req.headers().get("range");
    let bounds = match header {
        Some(h) => h.to_str().ok().and_then(|r| range(r, len)),
        None => Some((0, len.min(CHUNK) - 1)),
    };
    let Some((start, end)) = bounds else {
        return Ok(reply
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header("Content-Range", format!("bytes */{len}"))
            .body(Vec::new())?);
    };
    if header.is_some() || end + 1 < len {
        reply = reply
            .status(StatusCode::PARTIAL_CONTENT)
            .header("Content-Range", format!("bytes {start}-{end}/{len}"));
    }
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (end - start + 1) as usize];
    file.read_exact(&mut bytes)?;
    Ok(reply.header("Content-Length", bytes.len()).body(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_handle_seeks_suffixes_and_large_files() {
        assert_eq!(range("bytes=3-7", 10), Some((3, 7)));
        assert_eq!(range("bytes=6-", 10), Some((6, 9)));
        assert_eq!(range("bytes=1-999", 10), Some((1, 9)));
        assert_eq!(range("bytes=-2", 10), Some((8, 9)));
        assert_eq!(range("bytes=1-", u64::MAX), Some((1, CHUNK)));
        for invalid in [
            "items=1-2",
            "bytes=1-0",
            "bytes=10-",
            "bytes=-0",
            "bytes=-",
            "bytes=0-1,7-9",
            "bytes=+3-",
        ] {
            assert_eq!(range(invalid, 10), None);
        }
    }

    #[test]
    fn accepts_only_local_media_requests_by_id() {
        let id = Uuid::new_v4();
        let uri = format!("rill://localhost/play/{id}");
        let get = |url: &str| Request::get(url).body(Vec::new()).unwrap();
        assert_eq!(item(&get(&uri)), Some(id));
        for url in [
            &format!("{uri}/file"),
            &format!("{uri}?x"),
            &uri.replace("localhost", "other"),
            "rill://localhost/play/not-a-job",
        ] {
            assert!(item(&get(url)).is_none());
        }
        assert!(item(&Request::post(&uri).body(Vec::new()).unwrap()).is_none());
        assert!(
            item(
                &Request::get(&uri)
                    .header("sec-fetch-dest", "script")
                    .body(Vec::new())
                    .unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn seek_returns_only_the_requested_content_and_fails_closed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("clip.MP4");
        std::fs::write(&path, b"abcdefghij")?;
        let req = Request::get("/")
            .header("range", "bytes=4-6")
            .body(vec![])?;
        let res = serve_file(&path, 10, &req)?;
        assert_eq!(res.status(), 206);
        assert_eq!(res.headers()["content-type"], "video/mp4");
        assert_eq!(res.headers()["content-range"], "bytes 4-6/10");
        assert_eq!(res.body(), b"efg");
        assert!(serve_file(&path, 9, &req).is_err());
        assert_eq!(
            serve_file(&path.with_extension("exe"), 10, &req)?.status(),
            404
        );
        let req = Request::get("/")
            .header("range", "bytes=100-")
            .body(vec![])?;
        assert_eq!(serve_file(&path, 10, &req)?.status(), 416);
        Ok(())
    }
}
