use super::*;
use crate::{
    model::{Add, Settings},
    work,
};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
};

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

fn repeat_stage(
    dir: &tempfile::TempDir,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<(Shared, PathBuf, Live)> {
    let file = dir.path().join("source.bin");
    let index = dir.path().join("example.rillmap");
    fs::write(&file, bytes)?;
    create_map(&file, &index)?;
    let plan = Plan {
        map: index.clone(),
        ..Default::default()
    };
    let job = Add {
        urls: "http://127.0.0.1:1/example.bin".into(),
        folder: Some(dir.path().to_path_buf()),
        fusion: Some(plan.clone()),
        ..Default::default()
    }
    .prepare(&Settings::default())?
    .remove(0);
    let map = Arc::new(Map::load(&index)?);
    let path = dir.path().join("fusion.part");
    let live = Live::new(job);
    let shared = Staging::prepare(map, &plan, &path, cancel, &live)?;
    Ok((shared, path, live))
}

#[test]
fn verified_peer_repeat_defers_copies_to_the_owner_and_respects_pause() -> Result<()> {
    let bytes = fixture();
    for pause in [false, true] {
        let dir = tempfile::tempdir()?;
        let cancel = CancellationToken::new();
        let (shared, path, _) = repeat_stage(&dir, &bytes, &cancel)?;
        let mut stage = shared.lock();
        assert_eq!(stage.requests(), [0, 1, 3]);
        let mut buf = vec![0; BLOCK];
        let offset = SeekFrom::Start((2 * BLOCK) as u64);
        stage.file()?.seek(offset)?;
        stage.file()?.write_all(&bytes[BLOCK..2 * BLOCK])?;
        assert!(!stage.accept_peer_block(2, &mut buf)?);
        assert_eq!((stage.done, stage.reused, stage.peers), (0, 0, 0));
        stage.file()?.seek(offset)?;
        stage.file()?.write_all(&bytes[..BLOCK])?;
        assert!(stage.accept_peer_block(2, &mut buf)?);
        assert_eq!(stage.requests(), [1, 3]);
        assert!(!stage.needs(0));
        assert!(!stage.valid_on_disk(0, &mut buf)?);
        assert_eq!(
            (stage.done, stage.reused, stage.peers),
            (BLOCK as u64, 0, BLOCK as u64)
        );
        stage.store(1, &bytes[BLOCK..2 * BLOCK])?;
        stage.store(3, &bytes[3 * BLOCK..])?;
        assert!(stage.ready());
        drop(stage);
        if pause {
            cancel.cancel();
        }
        shared.fill_repeats(&mut buf)?;
        let mut stage = shared.lock();
        assert_eq!(stage.peers, BLOCK as u64);
        assert_eq!(stage.reused, if pause { 0 } else { BLOCK as u64 });
        assert_eq!(stage.done, stage.reused + stage.peers + BLOCK as u64 + 47);
        assert_eq!(stage.valid_on_disk(0, &mut buf)?, !pause);
        stage.close(&path, true)?;
    }
    Ok(())
}

#[test]
fn owner_surfaces_copy_errors_and_keeps_unwritten_destinations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = vec![5; 4 * BLOCK];
    let (shared, path, _) = repeat_stage(&dir, &bytes, &CancellationToken::new())?;
    let mut buf = vec![0; BLOCK];
    let mut stage = shared.lock();
    stage.file()?.write_all(&bytes[..BLOCK])?;
    assert!(stage.accept_peer_block(0, &mut buf)?);
    assert!(stage.ready());
    let writer = stage.file.replace(fs::File::open(&path)?).unwrap();
    drop(stage);
    let error = shared.fill_repeats(&mut buf).unwrap_err();
    assert!(error.is::<std::io::Error>());
    let mut stage = shared.lock();
    assert_eq!((stage.done, stage.reused), (BLOCK as u64, 0));
    stage.file = Some(writer);
    stage.file()?.seek(SeekFrom::Start(0))?;
    stage.file()?.write_all(&vec![9; BLOCK])?;
    drop(stage);
    assert!(shared.fill_repeats(&mut buf).is_err());
    let mut stage = shared.lock();
    stage.file()?.seek(SeekFrom::Start(0))?;
    stage.file()?.write_all(&bytes[..BLOCK])?;
    drop(stage);
    shared.fill_repeats(&mut buf)?;
    let mut stage = shared.lock();
    assert_eq!(
        (stage.done, stage.reused),
        (bytes.len() as u64, (3 * BLOCK) as u64)
    );
    stage.close(&path, true)?;
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[test]
fn local_copy_progress_spans_distinct_pairs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = (0..20)
        .flat_map(|i| std::iter::repeat_n(i % 10, BLOCK))
        .collect::<Vec<_>>();
    let (shared, path, live) = repeat_stage(&dir, &bytes, &CancellationToken::new())?;
    for (index, block) in bytes.chunks(BLOCK).take(10).enumerate() {
        shared.lock().store(index, block)?;
    }
    assert!(shared.lock().ready());
    assert_eq!(shared.lock().reused, 0);
    shared.fill_repeats(&mut Vec::new())?;
    let snapshot = live.get();
    assert!(snapshot.done > (10 * BLOCK) as u64 && snapshot.done < bytes.len() as u64);
    assert_eq!(
        snapshot.fusion.unwrap().reused,
        snapshot.done - (10 * BLOCK) as u64
    );
    shared.lock().close(&path, true)?;
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[test]
fn saved_representative_can_finish_after_the_old_input_disappears() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = vec![7; 4 * BLOCK];
    let cancel = CancellationToken::new();
    let (shared, path, live) = repeat_stage(&dir, &bytes, &cancel)?;
    let map = shared.lock().map.clone();
    shared.lock().store(0, &bytes[..BLOCK])?;
    shared.lock().close(&path, false)?;
    let plan = Plan {
        reuse: Some(dir.path().join("removed.bin")),
        ..Default::default()
    };
    let restored = Staging::prepare(map, &plan, &path, &cancel, &live)?;
    assert!(restored.lock().ready());
    assert_eq!(restored.lock().reused, (3 * BLOCK) as u64);
    restored.lock().close(&path, true)?;
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}
