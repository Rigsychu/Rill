use super::*;
use crate::{
    model::{Add, Settings},
    work,
};
use std::fs;

const BLOCK: usize = 1024 * 1024;

fn fixture() -> Vec<u8> {
    [vec![1; BLOCK], vec![2; BLOCK], vec![1; BLOCK], vec![3; 47]].concat()
}

#[test]
fn map_has_whole_and_individual_hashes_and_cannot_replace_an_existing_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("original.bin");
    let index = dir.path().join("example.rillmap");
    let bytes = fixture();
    fs::write(&file, &bytes)?;
    let summary = create_map(&file, &index)?;
    assert_eq!(summary.size, bytes.len() as u64);
    assert_eq!(summary.blocks, 4);
    assert_eq!(summary.sha256, format!("{:x}", Sha256::digest(&bytes)));
    let original = fs::read(&index)?;
    assert!(create_map(&file, &index).is_err());
    assert_eq!(fs::read(&index)?, original);
    let loaded = Map::load(&index)?;
    for (i, chunk) in bytes.chunks(BLOCK).enumerate() {
        assert_eq!(loaded.hashes[i], <[u8; 32]>::from(Sha256::digest(chunk)));
    }
    Ok(())
}

#[test]
fn malformed_and_address_bearing_maps_are_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("example.rillmap");
    let digest = "1".repeat(64);
    let doc = serde_json::json!({
        "version":1, "size":5, "block_size":BLOCK,
        "sha256":digest, "blocks":[digest],
    });
    for (key, value) in [
        ("url", serde_json::json!("https://example.org/")),
        ("version", 0.into()),
        ("block_size", 0.into()),
        ("block_size", 65537.into()),
        ("size", 0.into()),
        ("size", u64::MAX.into()),
        ("blocks", serde_json::json!(["xyz"])),
        ("sha256", "xyz".into()),
    ] {
        let mut invalid = doc.clone();
        invalid[key] = value;
        fs::write(&path, serde_json::to_vec(&invalid)?)?;
        assert!(Map::load(&path).is_err(), "{key}");
    }
    Ok(())
}

#[tokio::test]
async fn reordered_repeated_and_tail_blocks_rebuild_without_network_or_modifying_input()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("publisher.bin");
    let old = dir.path().join("example.bin");
    let map = dir.path().join("example.rillmap");
    let bytes = fixture();
    fs::write(&source, &bytes)?;
    create_map(&source, &map)?;
    let previous = [vec![2; BLOCK], vec![1; BLOCK], vec![3; 80]].concat();
    fs::write(&old, &previous)?;
    let job = Add {
        urls: "http://127.0.0.1:1/example.bin".into(),
        folder: Some(dir.path().to_path_buf()),
        fusion: Some(Plan {
            map,
            reuse: Some(old.clone()),
            ..Default::default()
        }),
        ..Default::default()
    }
    .prepare(&Settings::default())?
    .remove(0);
    let view = Live::new(job.clone());
    let pool = Pool::new(crate::client::build()?, 0, 4);
    work::prepare(&job)?;
    let (output, _) = download(&pool, &job, &view, &CancellationToken::new()).await?;
    assert_eq!(fs::read(output)?, bytes);
    assert_eq!(fs::read(old)?, previous);
    assert_eq!(view.get().fusion.unwrap().reused, bytes.len() as u64);
    // Reopening the verified partial should preserve the source breakdown.
    download(&pool, &job, &view, &CancellationToken::new()).await?;
    assert_eq!(view.get().fusion.unwrap().reused, bytes.len() as u64);
    Ok(())
}

#[tokio::test]
async fn changed_map_is_rejected_before_reading_or_writing_staged_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("publisher.bin");
    let map = dir.path().join("example.rillmap");
    fs::write(&source, b"abcd")?;
    create_map(&source, &map)?;
    let job = Add {
        urls: "http://127.0.0.1:1/example.bin".into(),
        folder: Some(dir.path().to_path_buf()),
        fusion: Some(Plan {
            map: map.clone(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .prepare(&Settings::default())?
    .remove(0);
    let mut changed: serde_json::Value = serde_json::from_slice(&fs::read(&map)?)?;
    changed["sha256"] = "0".repeat(64).into();
    fs::write(map, serde_json::to_vec(&changed)?)?;
    let stage = work::prepare(&job)?;
    let view = Live::new(job.clone());
    let pool = Pool::new(crate::client::build()?, 0, 4);
    assert!(
        download(&pool, &job, &view, &CancellationToken::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("map changed")
    );
    assert!(!stage.join("fusion.part").exists());
    Ok(())
}
