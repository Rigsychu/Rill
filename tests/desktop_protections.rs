//! Functional regression checks for the desktop's intended protections, through
//! the public library API only. Every fixture is synthetic and lives in a
//! discarded temporary folder. Nothing is opened, launched, fetched or registered.
#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use rill::{
    destination,
    model::{Add, Queue},
    names, registration, shell, storage,
    wire::{self, AssetKind, Request},
};
use serde_json::{Value, json};
use tempfile::tempdir;

const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

fn frame(message: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(message).unwrap();
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(&body);
    bytes
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

fn zone_stream(file: &Path) -> PathBuf {
    let mut stream = file.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    stream.into()
}

#[test]
fn wire_accepts_only_the_installed_extension_identity() {
    let id = registration::EXTENSION_ID;
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|b| (b'a'..=b'p').contains(&b)));

    let origin = format!("chrome-extension://{id}/");
    wire::check_origin(&origin, id).unwrap();

    // A well-formed ID that is not the installed one, in either position.
    let other = if id == "a".repeat(32) { "b" } else { "a" }.repeat(32);
    assert!(wire::check_origin(&format!("chrome-extension://{other}/"), id).is_err());
    assert!(wire::check_origin(&origin, &other).is_err());
    for near in [
        format!("chrome-extension://{id}"),
        format!("chrome-extension://{id}/page.html"),
        format!("https://{id}/"),
        origin.to_uppercase(),
        String::new(),
    ] {
        assert!(wire::check_origin(&near, id).is_err(), "{near:?}");
    }
}

#[test]
fn wire_asset_action_needs_a_supported_kind_and_takes_no_filename() {
    let url = "https://example.org/media/item";
    for (text, kind) in [("image", AssetKind::Image), ("video", AssetKind::Video)] {
        let bytes = frame(&json!({"action": "asset", "url": url, "kind": text}));
        let mut input = bytes.as_slice();
        match wire::read(&mut input).unwrap() {
            Request::Asset {
                url: read,
                kind: got,
                delivery: None,
            } => {
                assert_eq!(read, url);
                assert_eq!(got, kind);
            }
            other => panic!("Expected the asset action, got {other:?}"),
        }
        assert!(input.is_empty());
    }

    for rejected in [
        json!({"action": "asset", "url": url}),
        json!({"action": "asset", "url": url, "kind": null}),
        json!({"action": "asset", "url": url, "kind": "audio"}),
        json!({"action": "asset", "url": url, "kind": "file"}),
        json!({"action": "asset", "url": url, "kind": "Image"}),
        json!({"action": "asset", "kind": "image"}),
        json!({"action": "asset", "url": url, "kind": "image", "name": "picture.png"}),
        json!({"action": "asset", "url": url, "kind": "video", "filename": "clip.mp4"}),
        json!({"action": "asset", "url": url, "kind": "video", "size": 1}),
    ] {
        assert!(wire::read(&frame(&rejected)[..]).is_err(), "{rejected}");
    }
}

#[test]
fn asset_names_come_from_an_approved_media_type_of_the_requested_kind() {
    let name = |name, mime, kind| names::asset_name(name, mime, kind);
    assert_eq!(
        name("photo", "image/png", AssetKind::Image).as_deref(),
        Some("photo.png")
    );
    assert_eq!(
        name("photo.bin", "IMAGE/JPEG", AssetKind::Image).as_deref(),
        Some("photo.jpg")
    );
    assert_eq!(
        name("clip.dat", "video/mp4", AssetKind::Video).as_deref(),
        Some("clip.mp4")
    );
    assert_eq!(
        name("clip", "video/webm", AssetKind::Video).as_deref(),
        Some("clip.webm")
    );
    // The response type decides the extension, not the proposed name.
    assert_eq!(
        name("setup.exe", "image/png", AssetKind::Image).as_deref(),
        Some("setup.png")
    );
    assert_eq!(
        name(r"..\folder/photo.gif", "image/gif", AssetKind::Image).as_deref(),
        Some("photo.gif")
    );

    for (mime, kind) in [
        ("video/mp4", AssetKind::Image),
        ("image/png", AssetKind::Video),
        ("image/svg+xml", AssetKind::Image),
        ("application/zip", AssetKind::Image),
        ("application/octet-stream", AssetKind::Video),
        ("application/vnd.apple.mpegurl", AssetKind::Video),
        ("text/html", AssetKind::Image),
        ("audio/mpeg", AssetKind::Video),
        ("", AssetKind::Image),
    ] {
        assert_eq!(name("item", mime, kind), None, "{mime:?} as {kind:?}");
    }
}

#[test]
fn destination_checks_accept_normal_local_folders_without_creating_them() {
    let base = tempdir().unwrap();
    destination::validate(base.path()).unwrap();

    let missing = base.path().join("Rill downloads").join("media");
    destination::validate(&missing).unwrap();
    assert!(destination::free_space(&missing).is_some());
    assert!(!base.path().join("Rill downloads").exists());
    assert_eq!(entries(base.path()), 0);

    let file = base.path().join("clip.mp4");
    fs::write(&file, b"synthetic").unwrap();
    assert!(destination::validate(&file).is_err());
    assert!(destination::validate(&file.join("child")).is_err());
    assert_eq!(destination::free_space(&file), None);

    for unusual in [
        base.path().join("a").join("..").join("b"),
        base.path().join("trailing."),
        base.path().join("NUL"),
        base.path().join("name:stream"),
        PathBuf::from("relative folder"),
        PathBuf::new(),
    ] {
        assert!(destination::validate(&unusual).is_err(), "{unusual:?}");
    }
    assert_eq!(fs::read(&file).unwrap(), b"synthetic");
    assert_eq!(entries(base.path()), 1);
}

#[test]
fn local_file_validation_is_read_only_for_approved_media_files() {
    let base = tempdir().unwrap();
    for (leaf, kind, mime) in [
        ("clip.mp4", AssetKind::Video, "video/mp4"),
        ("clip.webm", AssetKind::Video, "video/webm"),
        ("photo.png", AssetKind::Image, "image/png"),
        ("photo.jpg", AssetKind::Image, "image/jpeg"),
    ] {
        // The stored leaf name is one the asset path itself would produce.
        assert_eq!(names::asset_name(leaf, mime, kind).as_deref(), Some(leaf));
        assert_eq!(names::sanitize(leaf), leaf);

        let path = base.path().join(leaf);
        let content = format!("synthetic {leaf}");
        fs::write(&path, &content).unwrap();
        let before = fs::metadata(&path).unwrap();

        let checked = shell::local_file(&path).unwrap();
        assert!(checked.is_absolute());
        assert_eq!(checked.file_name(), path.file_name());
        assert_eq!(fs::read(&checked).unwrap(), content.as_bytes());

        let after = fs::metadata(&path).unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        assert_eq!(
            after.permissions().readonly(),
            before.permissions().readonly()
        );
        assert_eq!(fs::read(&path).unwrap(), content.as_bytes());
    }
    assert_eq!(entries(base.path()), 4);

    // Not a regular existing file: nothing is created by the check.
    assert!(shell::local_file(&base.path().join("absent.mp4")).is_err());
    assert!(shell::local_file(base.path()).is_err());
    assert!(shell::local_file(Path::new("clip.mp4")).is_err());
    assert_eq!(entries(base.path()), 4);
}

#[test]
fn kept_download_retains_its_content_and_the_internet_zone() {
    let base = tempdir().unwrap();
    let file = base.path().join("clip.mp4");
    let content = b"synthetic media bytes".as_slice();
    fs::write(&file, content).unwrap();

    if let Err(error) = shell::mark_download(&file) {
        let text = format!("{error:#}");
        assert!(text.contains("alternate data streams"), "{text}");
        assert_eq!(fs::read(&file).unwrap(), content);
        eprintln!("skipped zone check: this volume has no alternate data streams");
        return;
    }

    let stream = zone_stream(&file);
    assert_eq!(fs::read(&stream).unwrap(), ZONE);
    assert_eq!(fs::read(&file).unwrap(), content);

    // Validating or marking the kept file again changes neither part.
    let checked = shell::local_file(&file).unwrap();
    assert_eq!(fs::read(&checked).unwrap(), content);
    shell::mark_download(&file).unwrap();
    assert_eq!(fs::read(&stream).unwrap(), ZONE);
    assert_eq!(fs::read(&file).unwrap(), content);
    assert_eq!(fs::metadata(&file).unwrap().len(), content.len() as u64);
    assert_eq!(entries(base.path()), 1);
}

#[test]
fn synthetic_queue_is_saved_in_user_protected_form_and_reloads() {
    let base = tempdir().unwrap();
    let folder = base.path().join("downloads");
    fs::create_dir(&folder).unwrap();
    let path = base.path().join("state").join("queue.json");

    let url = "https://example.org/synthetic-clip.mp4?token=synthetic-marker-7f3a";
    let mut queue = Queue::default();
    // Keep the synthetic queue pointed at the temporary folder only.
    queue.settings.folder = folder.clone();
    queue.jobs = Add {
        urls: url.into(),
        folder: Some(folder.clone()),
        ..Default::default()
    }
    .prepare(&queue.settings)
    .unwrap();
    assert_eq!(queue.jobs.len(), 1);
    assert_eq!(queue.jobs[0].url, url);

    if let Err(error) = storage::save(&path, &queue) {
        let text = format!("{error:#}");
        assert!(
            text.contains("Windows could not access Rill data"),
            "{text}"
        );
        eprintln!("skipped protected storage check: user data protection is unavailable");
        return;
    }

    for file in [path.clone(), path.with_file_name("queue.json.bak")] {
        let raw = fs::read(&file).unwrap();
        let text = String::from_utf8(raw).unwrap();
        for private in ["synthetic-marker", "synthetic-clip", "example.org"] {
            assert!(!text.contains(private), "{private} in {file:?}");
        }
        let disk: Value = serde_json::from_str(&text).unwrap();
        let sealed = disk["jobs"].as_str().expect("jobs are stored as one blob");
        let blob = STANDARD.decode(sealed).unwrap();
        assert!(!blob.is_empty());
        // More than an encoding of the list: the decoded blob is not readable.
        let lossy = String::from_utf8_lossy(&blob);
        assert!(!lossy.contains("synthetic-marker") && !lossy.contains("example.org"));
        assert!(serde_json::from_slice::<Value>(&blob).is_err());
    }

    let loaded: Queue = storage::load(&path).unwrap();
    assert_eq!(loaded.jobs.len(), 1);
    assert_eq!(loaded.jobs[0].id, queue.jobs[0].id);
    assert_eq!(loaded.jobs[0].url, url);
    assert_eq!(loaded.jobs[0].name, queue.jobs[0].name);
    assert_eq!(loaded.settings.folder, folder);
    assert_eq!(entries(path.parent().unwrap()), 2);
    assert_eq!(entries(&folder), 0);
}
