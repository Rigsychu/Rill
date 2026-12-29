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
    let mut notices = service.completions();
    for line in std::io::stdin().lock().lines() {
        let input = line?;
        let request = serde_json::from_str::<Value>(&input).unwrap_or_default();
        let mut shutdown = false;
        let result: Result<Value> = async {
            match request["cmd"].as_str() {
                Some("notifications") => {
                    let mut counts = Vec::new();
                    while let Ok(notice) = notices.try_recv() {
                        counts
                            .push(json!({"completed": notice.completed, "failed": notice.failed}));
                    }
                    Ok(Value::Array(counts))
                }
                // Like the desktop picker, these keep the original metadata in
                // this process until the queue consumes a confirmation ticket.
                Some("browser_capture") => {
                    let urls =
                        rill::links::normalize(request["url"].as_str().context("Missing URL")?)?;
                    let input = rill::model::Add {
                        urls,
                        source_page: request["source_page"].as_str().map(str::to_owned),
                        capture: Some(rill::model::Capture {
                            size: request["size"].as_u64(),
                        }),
                        ..Default::default()
                    };
                    service
                        .call(Command::Add {
                            input: Box::new(input),
                            ticket: Some(serde_json::from_value(request["ticket"].clone())?),
                        })
                        .await
                }
                Some("browser_receipt") => {
                    service
                        .call(Command::Receipt {
                            id: serde_json::from_value(request["ticket"].clone())?,
                        })
                        .await
                }
                Some("preview_torrent") => {
                    let path = request["path"].as_str().context("Missing torrent path")?;
                    rill::torrent::preview(std::path::Path::new(path))
                }
                Some("preview_magnet") => {
                    let url = request["url"].as_str().context("Missing magnet link")?;
                    rill::torrent::preview_magnet(url).await
                }
                Some("renew_link") => {
                    service
                        .renew_link(
                            serde_json::from_value(request["id"].clone())?,
                            request["url"]
                                .as_str()
                                .context("Missing replacement link")?,
                        )
                        .await
                }
                Some("check_files") => {
                    rill::preflight::check_files(serde_json::from_value(request["urls"].clone())?)
                        .await
                }
                Some("inspect_zip") => {
                    let url = request["url"].as_str().context("Missing ZIP link")?;
                    Ok(serde_json::to_value(service.inspect_zip(url).await?)?)
                }
                _ => {
                    let cmd = serde_json::from_str::<Command>(&input)?;
                    shutdown = matches!(cmd, Command::Shutdown);
                    service.call(cmd).await
                }
            }
        }
        .await;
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
