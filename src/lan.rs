//! Desktop-only, in-memory pairing. No listener or outbound request exists
//! until the user explicitly shares a native selection or submits an invite.
mod receive;
mod send;
mod transport;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{net::Ipv4Addr, path::PathBuf, sync::Mutex, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::timeout,
};
use transport::{Invite, interfaces, neighbor};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(30 * 60);
const CONNECT: Duration = Duration::from_secs(8);
const STALL: Duration = Duration::from_secs(20);
const MAX_SIZE: u64 = 8 * 1024 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    // Random only for this pairing. Never a device, account or network ID.
    ticket: Uuid,
    offset: Option<u64>,
}

enum Action {
    Share(if_addrs::Ifv4Addr),
    Receive(PathBuf),
    Pause,
    Resume,
}
type Updates = watch::Sender<Value>;
type Actions = mpsc::Receiver<Action>;

struct Session {
    key: Uuid,
    state: watch::Receiver<Value>,
    actions: mpsc::Sender<Action>,
    worker: JoinHandle<()>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn active() -> Result<std::sync::MutexGuard<'static, Option<Session>>> {
    SESSION
        .lock()
        .map_err(|_| anyhow::anyhow!("Reopen Rill to reset LAN sharing"))
}

fn status() -> Result<Value> {
    let session = active()?;
    let Some(session) = session.as_ref() else {
        return Ok(json!({"phase":"idle"}));
    };
    let mut view = session.state.borrow().clone();
    view["session"] = json!(session.key);
    Ok(view)
}

fn start<F, T>(initial: Value, run: F) -> Result<Value>
where
    F: FnOnce(Updates, Actions) -> T + Send + 'static,
    T: Future<Output = Result<Value>> + Send + 'static,
{
    let mut slot = active()?;
    ensure!(slot.is_none(), "Finish the current LAN session first");
    let (actions, rx) = mpsc::channel(1);
    let (updates, state) = watch::channel(initial);
    let worker = tokio::runtime::Handle::try_current()?.spawn(async move {
        let result = match run(updates.clone(), rx).await {
            Ok(view) => view,
            Err(error) => json!({"phase":"failed","message":error.to_string()}),
        };
        updates.send_replace(result);
    });
    *slot = Some(Session {
        key: Uuid::new_v4(),
        actions,
        state,
        worker,
    });
    drop(slot);
    status()
}

/// Only the desktop's native picker's result may enter here. IPC has no
/// command to turn a path string into an outgoing file.
pub fn select_file(path: PathBuf) -> Result<Value> {
    crate::destination::validate(path.parent().context("Choose a local file")?)?;
    let file = crate::work::for_verification(&path)
        .context("Choose a regular, local file that is not being edited")?;
    let size = file.metadata()?.len();
    ensure!(size <= MAX_SIZE, "Choose a file of at most 8 TiB");
    let name = crate::names::sanitize(
        path.file_name()
            .and_then(|n| n.to_str())
            .context("Invalid file name")?,
    );
    let addresses: Vec<_> = interfaces()?.into_iter().map(|local| local.ip).collect();
    ensure!(
        !addresses.is_empty(),
        "Connect to a private IPv4 network first"
    );
    start(
        json!({"phase":"selected","name":name,"size":size,"addresses":addresses}),
        move |updates, mut actions| async move {
            let Some(Action::Share(local)) = timeout(Duration::from_secs(300), actions.recv())
                .await
                .context("File selection expired")?
            else {
                bail!("Select a file again")
            };
            send::share(file, name, size, local, updates).await
        },
    )
}

fn dispatch(arg: &Value, action: Action, valid: &[&str]) -> Result<Value> {
    let slot = active()?;
    let session = slot.as_ref().context("LAN session ended")?;
    ensure!(arg["session"] == json!(session.key), "LAN session changed");
    ensure!(
        valid
            .iter()
            .any(|phase| session.state.borrow()["phase"] == *phase),
        "LAN status changed. Try again."
    );
    session
        .actions
        .try_send(action)
        .map_err(|_| anyhow::anyhow!("LAN is busy. Try again."))?;
    Ok(Value::Null)
}

/// RPC payloads use {cmd:"lan", action, session, ...}. The session nonce
/// prevents a stale dialog from changing a different transfer.
pub async fn command(arg: Value) -> Result<Value> {
    let field = |name: &str| arg[name].as_str().context("Missing LAN parameter");
    match field("action")? {
        "status" => status(),
        "share" => {
            let ip: Ipv4Addr = field("address")?.parse()?;
            let local = interfaces()?
                .into_iter()
                .find(|a| a.ip == ip)
                .context("Select an available private address")?;
            dispatch(&arg, Action::Share(local), &["selected"])
        }
        "pair" => {
            let invite = Invite::parse(field("invite")?)?;
            let addresses = interfaces()?;
            let peer = *invite.address.ip();
            ensure!(
                !addresses.iter().any(|a| a.ip == peer),
                "Use an invitation from another device"
            );
            let local = addresses
                .iter()
                .filter(|a| neighbor(a, peer))
                .max_by_key(|a| a.prefixlen)
                .context("Connect both devices to the same private IPv4 network")?
                .ip;
            start(
                json!({"phase":"pairing"}),
                move |updates, actions| async move {
                    timeout(LIFETIME, receive::pair(invite, local, updates, actions))
                        .await
                        .context("LAN session expired")?
                },
            )
        }
        "receive" => dispatch(
            &arg,
            Action::Receive(PathBuf::from(field("folder")?)),
            &["paired"],
        ),
        "pause" => dispatch(&arg, Action::Pause, &["receiving"]),
        "resume" => dispatch(&arg, Action::Resume, &["paused"]),
        "stop" => {
            let session = {
                let mut slot = active()?;
                let current = slot.as_ref().context("LAN session ended")?;
                ensure!(arg["session"] == json!(current.key), "LAN session changed");
                slot.take().unwrap()
            };
            session.worker.abort();
            let _ = session.worker.await;
            status()
        }
        _ => bail!("Unknown LAN action"),
    }
}

#[cfg(test)]
mod tests;
