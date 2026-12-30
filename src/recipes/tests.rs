use super::*;
use crate::{model::Status, work};
use flate2::{Compression, write::DeflateEncoder};
use sha2::{Digest, Sha256};
use std::{io::Write, path::PathBuf};
use tokio_util::sync::CancellationToken;

fn recipe() -> Recipe {
    Recipe {
        id: None,
        name: " Test set ".into(),
        files: vec![
            RecipeFile {
                url: "https://example.org/files.zip".into(),
                subfolder: r"Project\Data".into(),
                sha256: Some("AB".repeat(32)),
                extract_zip: true,
            },
            RecipeFile {
                url: "https://example.org/readme.txt".into(),
                subfolder: String::new(),
                sha256: None,
                extract_zip: false,
            },
        ],
    }
}

#[test]
fn encrypted_library_and_fresh_notification_groups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let settings = Settings {
        folder: root.join("Downloads"),
        ..Default::default()
    };
    assert!(list(root)?.is_empty());
    let mut first = save(root, recipe())?.remove(0);
    assert_eq!(first.name, "Test set");
    assert_eq!(first.files[0].subfolder, "Project/Data");
    let id = first.id.unwrap();
    for path in [STORE, "recipes.json.bak"] {
        let disk = fs::read_to_string(root.join(path))?;
        assert!(!disk.contains("example.org") && !disk.contains("Test set"));
    }
    assert!(save(root, recipe()).is_err());
    first.name = "Edited".into();
    assert_eq!(save(root, first)?.len(), 1);
    assert_eq!(list(root)?[0].name, "Edited");
    let jobs = prepare(root, id, &settings)?;
    let again = prepare(root, id, &settings)?;
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].status, Status::Queued);
    assert_eq!(jobs[0].folder, settings.folder.join("Project/Data"));
    assert!(jobs[0].extract_zip);
    assert_eq!(jobs[0].expected, Some("ab".repeat(32)));
    assert_eq!(jobs[1].folder, settings.folder);
    assert!(!jobs[1].extract_zip);
    assert!(jobs[1].expected.is_none());
    assert_eq!(jobs[0].batch.unwrap().id, jobs[1].batch.unwrap().id);
    assert_ne!(again[0].batch.unwrap().id, jobs[0].batch.unwrap().id);
    assert_ne!(again[0].id, jobs[0].id);
    assert!(!settings.folder.exists());
    assert!(delete(root, id)?.is_empty());
    fs::remove_file(root.join(STORE))?;
    assert!(list(root)?.is_empty());
    assert!(prepare(root, id, &settings).is_err());
    Ok(())
}

#[test]
fn rejects_unsafe_links_actions_and_paths() {
    let mut sample = recipe();
    for url in [
        "file:///project",
        "magnet:?xt=abc",
        "https://u:p@example.org/a",
        "http://[::1]/a",
        "http://127.0.0.1/a",
        "https://localhost/a",
        "https://host.local/a",
        "https://example.org/f?signature=temporary",
        "https://youtu.be/dQw4w9WgXcQ",
        "https://example.org/a\nhttps://example.org/b",
    ] {
        sample.files[1].url = url.into();
        assert!(sample.validate().is_err(), "{url}");
    }
    for path in [
        ".",
        "../outside",
        "/abs",
        r"\\server\share",
        r"C:\dir",
        "a//b",
        "a/../b",
        "a/CON.txt",
        "a/stream:payload",
        "a. ",
        ".rill-data",
    ] {
        let mut sample = recipe();
        sample.files[0].subfolder = path.into();
        assert!(sample.validate().is_err(), "{path}");
    }
    let mut sample = recipe();
    sample.files[0].url = "https://example.org/data.7z".into();
    assert!(sample.validate().is_err());
    sample.files[0].url = "https://example.org/data.zip".into();
    sample.files[0].sha256 = None;
    assert!(sample.validate().is_err());
    sample.files[0].sha256 = Some("bad".into());
    assert!(sample.validate().is_err());
    let mut value = serde_json::to_value(recipe()).unwrap();
    value["files"][0]["command"] = "forbidden".into();
    assert!(serde_json::from_value::<Recipe>(value).is_err());
}

#[test]
fn changed_subfolder_is_rechecked_before_staging() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let settings = Settings {
        folder: root.to_owned(),
        ..Default::default()
    };
    let id = save(root, recipe())?[0].id.unwrap();
    let jobs = prepare(root, id, &settings)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(root, root.join("Project"))?;
    #[cfg(windows)]
    fs::write(root.join("Project"), b"protected")?;
    assert!(check_folder(&jobs[0]).is_err());
    assert!(prepare(root, id, &settings).is_err());
    Ok(())
}

// Small, ordinary single-volume ZIP with explicit attributes, so malformed
// metadata can be exercised without any external archiver or fixture files.
fn archive(files: &[(&str, &[u8], u32)], deflated: bool) -> Result<Vec<u8>> {
    let mut zip = Vec::new();
    let mut directory = Vec::new();
    for &(path, bytes, attrs) in files {
        let offset = zip.len() as u32;
        let mut fields = vec![20, 0, 0, 0, if deflated { 8 } else { 0 }, 0, 0, 0, 0, 0];
        let packed = if deflated {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(bytes)?;
            encoder.finish()?
        } else {
            bytes.to_vec()
        };
        fields.extend(crc32fast::hash(bytes).to_le_bytes());
        fields.extend((packed.len() as u32).to_le_bytes());
        fields.extend((bytes.len() as u32).to_le_bytes());
        fields.extend((path.len() as u16).to_le_bytes());
        fields.extend([0; 2]);
        zip.extend(b"PK\x03\x04");
        zip.extend(&fields);
        zip.extend(path.as_bytes());
        zip.extend(packed);
        directory.extend(b"PK\x01\x02\x14\x03");
        directory.extend(fields);
        directory.extend([0; 6]);
        directory.extend(attrs.to_le_bytes());
        directory.extend(offset.to_le_bytes());
        directory.extend(path.as_bytes());
    }
    let offset = zip.len() as u32;
    let size = directory.len() as u32;
    zip.extend(directory);
    zip.extend(b"PK\x05\x06\0\0\0\0");
    for _ in 0..2 {
        zip.extend((files.len() as u16).to_le_bytes());
    }
    zip.extend(size.to_le_bytes());
    zip.extend(offset.to_le_bytes());
    zip.extend([0; 2]);
    Ok(zip)
}

fn stage(root: &Path, bytes: &[u8]) -> Result<(Job, PathBuf)> {
    let settings = Settings {
        folder: root.to_owned(),
        ..Default::default()
    };
    let mut job = Add {
        urls: "https://example.org/files.zip".into(),
        sha256: Some(format!("{:x}", Sha256::digest(bytes))),
        ..Default::default()
    }
    .prepare(&settings)?
    .remove(0);
    job.recipe_root = Some(root.to_owned());
    job.extract_zip = true;
    let path = work::prepare(&job)?.join("download.part");
    fs::write(&path, bytes)?;
    Ok((job, path))
}

#[tokio::test]
async fn transfer_checks_digest_before_extraction_and_completion() -> Result<()> {
    use crate::{http::Pool, model::Live, transfer};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir()?;
    let settings = Settings {
        folder: dir.path().join("Downloads"),
        retries: 0,
        auto_mirrors: false,
        ..Default::default()
    };
    let bytes = archive(&[("data/file.txt", b"verified", 0)], true)?;
    let mut listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve("files.example.invalid", addr)
        .timeout(std::time::Duration::from_secs(5))
        .build()?;
    let mut item = recipe();
    item.files.truncate(1);
    item.files[0].url = format!("http://files.example.invalid:{}/files.zip", addr.port());
    let digest = format!("{:x}", Sha256::digest(&bytes));
    for valid in [false, true] {
        if valid {
            item.files[0].sha256 = Some(digest.clone());
        }
        item = save(dir.path(), item)?.remove(0);
        let job = prepare(dir.path(), item.id.unwrap(), &settings)?.remove(0);
        let control = transfer::Control {
            torrents: None,
            offline: tokio::sync::watch::channel(false).1,
            retry: None,
            cancel: CancellationToken::new(),
        };
        let response = bytes.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut buf = [0; 4096];
            assert_ne!(stream.read(&mut buf).await?, 0);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(&response).await?;
            Ok::<_, io::Error>(listener)
        });
        let pool = Pool::new(client.clone(), 0, 1);
        let live = Live::new(job.clone());
        let result = transfer::run(pool, &job, &live, settings.clone(), control).await;
        let extracted = job.folder.join("files/data/file.txt");
        if valid {
            let transfer::Outcome::Finished(saved) = result? else {
                anyhow::bail!("ZIP was never published");
            };
            assert_eq!(saved.hash.as_ref(), Some(&digest));
            assert_eq!(fs::read(job.path())?, bytes);
            assert_eq!(fs::read(extracted)?, b"verified");
        } else {
            assert!(matches!(result, Err(e) if e.to_string().contains("SHA-256 mismatch")));
            assert!(!job.path().exists() && !extracted.exists());
        }
        listener = server.await??;
    }
    Ok(())
}

#[test]
fn verified_zip_keeps_existing_files_and_folder_boundaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("files"))?;
    fs::write(root.join("files/keep"), b"existing")?;
    for (i, deflated) in [false, true].into_iter().enumerate() {
        let bytes = archive(
            &[("nested/", b"", 16), ("nested/a.txt", b"recipe", 0)],
            deflated,
        )?;
        let (job, path) = stage(root, &bytes)?;
        let cancel = CancellationToken::new();
        assert!(extract(&job, &path, &job.name, None, &cancel).is_err());
        let held = work::for_verification(&path)?;
        let output = extract(&job, &path, &job.name, Some(&held), &cancel)?;
        assert_eq!(output, format!("files ({})", i + 1));
        assert_eq!(fs::read(root.join(output).join("nested/a.txt"))?, b"recipe");
        assert_eq!(fs::read(root.join("files/keep"))?, b"existing");
    }
    Ok(())
}

#[test]
fn refuses_traversal_links_bombs_and_corruption_without_publishing() -> Result<()> {
    let mut corrupt = archive(&[("first", b"ok", 0), ("last", b"bad", 0)], false)?;
    corrupt[30 + 5 + 2 + 30 + 4] ^= 1;
    let mut encrypted = archive(&[("member", b"x", 0)], false)?;
    encrypted[30 + 6 + 1 + 8] = 1;
    for bytes in [
        b"not a ZIP".to_vec(),
        archive(&[("../outside", b"x", 0)], false)?,
        archive(&[("child", b"outside", 0xa1ff0000)], false)?,
        archive(&[("file:stream", b"x", 0)], false)?,
        archive(&[("x", b"one", 0), ("X", b"two", 0)], false)?,
        archive(&[("bomb", &vec![0; 1_048_576], 0)], true)?,
        corrupt,
        encrypted,
    ] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (job, path) = stage(root, &bytes)?;
        let held = work::for_verification(&path)?;
        assert!(
            extract(
                &job,
                &path,
                &job.name,
                Some(&held),
                &CancellationToken::new()
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(root)?.count(), 1);
        assert_eq!(fs::read(&path)?, bytes);
    }
    Ok(())
}
