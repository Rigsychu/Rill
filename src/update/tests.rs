use super::*;

fn release(tag: &str) -> Release {
    let asset = |name: &str| Asset {
        name: name.to_owned(),
        browser_download_url: format!("{REPO}/releases/download/{tag}/{name}"),
        state: "uploaded".into(),
        size: 4,
        digest: Some(format!("sha256:{}", sha256(b"Rill"))),
    };
    Release {
        tag_name: tag.into(),
        html_url: format!("{REPO}/releases/tag/{tag}"),
        draft: false,
        prerelease: false,
        body: Some("## Changes\n- Faster queue".into()),
        assets: vec![asset(CORE), asset(SUMS)],
    }
}

#[test]
fn only_newer_stable_releases_in_the_configured_repo() -> Result<()> {
    for bad in [
        "v1.0",
        "0.6.1",
        "v1.0.0-dev",
        "v1.0.0+7",
        "v0.06.1",
        "v1.2.3/..",
        "v1.2.3.4",
        "v1.2.+3",
    ] {
        assert!(release(bad).offer("0.6.0").is_err(), "{bad}");
    }
    let mut r = release("v1.10.0");
    assert_eq!(r.offer("1.9.99")?["available"], true);
    assert_eq!(r.offer("0.99.99")?["available"], true);
    for current in ["1.10.0", "1.10.1", "2.0.0"] {
        let info = r.offer(current)?;
        assert_eq!(info["available"], false);
        assert!(info.get("token").is_none());
    }
    r.draft = true;
    assert!(r.offer("1.0.0").is_err());
    r.draft = false;
    r.prerelease = true;
    assert!(r.offer("1.0.0").is_err());
    r.prerelease = false;
    r.html_url = "https://github.com/example/Rill/releases/tag/v1.10.0".into();
    assert!(r.offer("1.0.0").is_err());
    Ok(())
}

#[test]
fn review_is_bound_to_package_and_notes() -> Result<()> {
    let mut r = release("v0.6.1");
    let first = r.offer("0.6.0")?;
    assert_eq!(first["token"].as_str().unwrap().len(), 64);
    r.body = None;
    let second = r.offer("0.6.0")?;
    assert_ne!(first["token"], second["token"]);
    r.assets[0].digest = Some(format!("sha256:{}", sha256(b"new")));
    assert_ne!(second["token"], r.offer("0.6.0")?["token"]);
    Ok(())
}

#[test]
fn incomplete_assets_are_not_installable() {
    let mut r = release("v0.6.1");
    r.assets.clear();
    assert!(r.package().is_err());
    let mut r = release("v0.6.1");
    r.assets.append(&mut release("v0.6.1").assets);
    assert!(r.package().is_err());
    for index in [0, 1] {
        let mut r = release("v0.6.1");
        r.assets[index].size = u64::MAX;
        assert!(r.package().is_err());
        let mut r = release("v0.6.1");
        r.assets[index].digest = None;
        assert!(r.package().is_err());
        let mut r = release("v0.6.1");
        r.assets[index].browser_download_url.push_str("?extra");
        assert!(r.package().is_err());
        let mut r = release("v0.6.1");
        r.assets[index].state = "open".into();
        assert!(r.package().is_err());
    }
}

#[test]
fn both_checksums_and_exact_sizes_are_required() -> Result<()> {
    let r = release("v1.0.0");
    let (file, _) = r.package()?;
    file.verify(b"Rill")?;
    assert!(file.verify(b"Will").is_err());
    assert!(file.verify(b"Rill-extra").is_err());
    let hash = file.hash()?;
    let list = format!("{hash}  {CORE}\r\n");
    check_sums(list.as_bytes(), hash)?;
    for invalid in [
        list.repeat(2),
        format!("{hash}  {CORE}.old\n"),
        format!("{}  {CORE}\n", "a".repeat(64)),
    ] {
        assert!(check_sums(invalid.as_bytes(), hash).is_err());
    }
    Ok(())
}

#[test]
fn only_asset_cdn_redirects_are_followed() -> Result<()> {
    assert!(allowed_redirect(&Url::parse(
        "https://release-assets.githubusercontent.com/path"
    )?));
    for invalid in [
        "http://release-assets.githubusercontent.com",
        "https://example.org",
        "https://user@objects.githubusercontent.com",
        "https://objects.githubusercontent.com:9443",
        "https://objects.githubusercontent.com.example.org",
        "file:///C:/temp",
    ] {
        assert!(!allowed_redirect(&Url::parse(invalid)?));
    }
    Ok(())
}

#[test]
fn installed_version_is_in_the_offline_changelog() {
    assert!(
        CHANGELOG
            .lines()
            // The preview can show a separate development section. The
            // first published release must still be the installed version.
            .find(|line| line.starts_with("## ") && *line != "## Unreleased")
            .unwrap()
            .starts_with(&format!("## [{CURRENT}]"))
    );
}

#[tokio::test]
#[ignore = "downloads the latest public GitHub release to a disposable folder"]
async fn github_release_matches_checksum_and_package_layout() -> Result<()> {
    let client = client()?;
    let r = latest(&client).await?;
    let number = r.number()?;
    let offer = r.offer("0.0.0")?;
    ensure!(offer["available"] == true && offer["latest"] == number);
    let bytes = download(&client, &r, |_, _| {}).await?;
    install::exercise_package(&bytes, number)?;
    println!(
        "Verified public Rill {number}, {} bytes, SHA-256 {}",
        bytes.len(),
        sha256(&bytes)
    );
    Ok(())
}

#[test]
#[ignore = "requires the built Core ZIP via RILL_TEST_CORE"]
fn local_release_matches_updater() -> Result<()> {
    let path =
        std::env::var_os("RILL_TEST_CORE").context("Set RILL_TEST_CORE to the packaged ZIP")?;
    let bytes = std::fs::read(path)?;
    install::exercise_package(&bytes, CURRENT)
}
