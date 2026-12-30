//! Opt-in native startup test. Never open the real profile or depend on a
//! debugging port. The same check runs in WebKit and WebView2.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(super) fn enabled() -> bool {
    std::env::var("RILL_TEST_DESKTOP").as_deref() == Ok("1")
}

pub(crate) fn check_test_dir() -> Result<()> {
    if enabled() {
        ensure!(
            std::env::args_os().len() == 1 && std::env::var_os("RILL_DATA_DIR").is_some(),
            "Desktop tests require no arguments and a private RILL_DATA_DIR"
        );
        let root = rill::app_dir()?;
        ensure!(
            !root.try_exists()? || fs::read_dir(root)?.next().is_none(),
            "Desktop tests require an empty RILL_DATA_DIR"
        );
    }
    Ok(())
}

pub(super) fn record(root: &Path, request: &Value) -> Result<()> {
    ensure!(
        request["queueRendered"] == true
            && request["toolbarVisible"] == true
            && request["ipc"] == true
            && request["platform"] == std::env::consts::OS
            && request["jobs"] == 0,
        "Desktop startup test failed: {request}"
    );
    let result = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "queueRendered": true,
        "toolbarVisible": true,
        "jobs": 0,
        "ipc": true,
    });
    fs::write(root.join("desktop-ready"), serde_json::to_vec(&result)?)?;
    Ok(())
}
