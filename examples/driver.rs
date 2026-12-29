//! JSON-lines test driver for the same queue service used by the desktop app.
//! Each invocation must use its own explicit, isolated state directory.
use anyhow::{Context, Result};
use rill::engine::{Command, Service};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

#[tokio::main(worker_threads = 4)]
async fn main() -> Result<()> {
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("Pass an isolated test directory")?,
    );
    let _instance = rill::instance::claim(&dir, None)?.context("Folder already in use")?;
    let service = Service::start(dir)?;
    for line in std::io::stdin().lock().lines() {
        let input = line?;
        let cmd = serde_json::from_str::<Command>(&input);
        let shutdown = matches!(cmd, Ok(Command::Shutdown));
        let result: Result<Value> = match cmd {
            Ok(c) => service.call(c).await,
            Err(e) => Err(e.into()),
        };
        let reply = match result {
            Ok(value) => json!({"ok":true,"value":value}),
            Err(e) => json!({"ok":false,"error":format!("{e:#}")}),
        };
        println!("{reply}");
        std::io::stdout().flush()?;
        if shutdown {
            return Ok(());
        }
    }
    service.call(Command::Shutdown).await?;
    Ok(())
}
