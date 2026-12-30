use super::{
    Action, Actions, CONNECT, Invite, MAX_SIZE, Manifest, Request, STALL, Updates,
    transport::{Channel, FRAME},
};
use crate::{checksum, destination, names, shell, work};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, SeekFrom},
    net::Ipv4Addr,
    path::Path,
};
use tempfile::TempPath;
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
    time::timeout,
};
use uuid::Uuid;

pub(super) struct Receiver {
    pub invite: Invite,
    pub local: Ipv4Addr,
    pub ticket: Uuid,
}

impl Receiver {
    pub async fn request(&self, offset: Option<u64>) -> Result<(Channel, Manifest)> {
        timeout(CONNECT, async {
            let mut channel = self.invite.connect(self.local).await?;
            let request = Request {
                ticket: self.ticket,
                offset,
            };
            channel.send(&serde_json::to_vec(&request)?).await?;
            let mut response = [0; 2048];
            let n = channel.read(&mut response).await?;
            let manifest: Manifest = serde_json::from_slice(&response[..n])?;
            ensure!(
                manifest.size <= MAX_SIZE
                    && manifest.name == names::sanitize(&manifest.name)
                    && manifest.sha256 == checksum::normalize(&manifest.sha256)?,
                "Invalid LAN file details"
            );
            Ok((channel, manifest))
        })
        .await?
    }

    // Each fresh connection starts at the first unwritten byte. Only fully
    // authenticated frames count toward progress, even across a pause.
    pub async fn download(
        &self,
        expected: &Manifest,
        file: &mut File,
        done: &mut u64,
        updates: &Updates,
    ) -> Result<()> {
        file.flush().await?;
        file.seek(SeekFrom::Start(*done)).await?;
        let (mut channel, manifest) = self.request(Some(*done)).await?;
        ensure!(&manifest == expected, "The shared file changed");
        let mut buffer = vec![0; FRAME];
        while *done < expected.size {
            let n = timeout(STALL, channel.read(&mut buffer)).await??;
            ensure!(n > 0 && n as u64 <= expected.size - *done, "Invalid length");
            file.write_all(&buffer[..n]).await?;
            *done += n as u64;
            updates.send_modify(|v| v["done"] = json!(*done));
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok(())
    }
}

pub(super) async fn pair(
    invite: Invite,
    local: Ipv4Addr,
    updates: Updates,
    mut actions: Actions,
) -> Result<Value> {
    let receiver = Receiver {
        invite,
        local,
        ticket: Uuid::new_v4(),
    };
    let (_, manifest) = receiver.request(None).await.context(
        "Could not pair. Check the invitation, network and sender. Each invitation works for one device.")?;
    updates.send_replace(json!({"phase":"paired","file":manifest}));
    let Some(Action::Receive(folder)) = actions.recv().await else {
        bail!("Choose a destination first")
    };
    destination::validate(&folder)?;
    ensure!(folder.is_dir(), "Choose an existing folder");
    ensure!(
        destination::free_space(&folder).is_none_or(|n| n >= manifest.size),
        "Not enough free space"
    );
    let temp = tempfile::Builder::new()
        .prefix(".rill-lan-")
        .suffix(".part")
        .tempfile_in(&folder)
        .context("Cannot create a partial download in this folder")?;
    let identity = work::opened_file_id(temp.as_file())?;
    let (file, path) = temp.into_parts();
    let mut file = File::from_std(file);
    let mut done = 0;
    loop {
        updates.send_replace(json!({"phase":"receiving","file":manifest,"done":done}));
        let interrupted = tokio::select! {
            result = receiver.download(&manifest, &mut file, &mut done, &updates) => {
                if result.is_ok() { break; }
                true
            }
            _ = actions.recv() => false,
        };
        updates.send_replace(
            json!({"phase":"paused","file":manifest,"done":done,"interrupted":interrupted}),
        );
        let Some(Action::Resume) = actions.recv().await else {
            bail!("Transfer stopped")
        };
    }
    drop(file);
    updates.send_modify(|v| v["phase"] = json!("verifying"));
    publish(path, identity, &folder, &manifest).await
}

pub(super) async fn publish(
    mut path: TempPath,
    identity: work::FileId,
    folder: &Path,
    manifest: &Manifest,
) -> Result<Value> {
    let held = work::for_verification(&path)?;
    ensure!(
        work::opened_file_id(&held)? == identity && held.metadata()?.len() == manifest.size,
        "The partial file changed"
    );
    let actual = checksum::digest(File::from_std(held.try_clone()?), &path).await?;
    ensure!(
        actual == manifest.sha256,
        "SHA-256 mismatch. The partial file was discarded."
    );
    let warning = shell::mark_download(&path).is_err();
    for index in 0..10000 {
        let name = names::numbered(&manifest.name, index);
        let destination = folder.join(&name);
        ensure!(
            work::file_id(&path)? == identity,
            "The verified file changed"
        );
        #[cfg(unix)]
        crate::unix_fs::check_path(&path, &held)?;
        match path.persist_noclobber(&destination) {
            Ok(()) => {
                return Ok(
                    json!({"phase":"saved","file":manifest,"saved":destination,"warning":warning}),
                );
            }
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => path = error.path,
            Err(error) => return Err(error.error).context("Cannot save the verified file"),
        }
    }
    bail!("Too many files already have this name")
}
