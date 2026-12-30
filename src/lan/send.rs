use super::{
    CONNECT, Invite, LIFETIME, Manifest, Request, STALL, Updates, interfaces, neighbor,
    transport::FRAME,
};
use anyhow::{Context, Result, ensure};
use if_addrs::Ifv4Addr;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::SeekFrom,
    net::{SocketAddr, SocketAddrV4},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

const BLOCK: usize = 4 * 1024 * 1024;

pub(super) struct Source {
    file: File,
    pub manifest: Manifest,
    blocks: Vec<[u8; 32]>,
    ticket: Option<Uuid>,
}

impl Source {
    pub async fn prepare(
        mut file: File,
        name: String,
        size: u64,
        updates: &Updates,
    ) -> Result<Self> {
        updates.send_replace(json!({"phase":"hashing","name":name,"size":size,"done":0}));
        let mut sha = Sha256::new();
        let mut blocks = Vec::new();
        let mut buffer = vec![0; BLOCK];
        let mut done = 0;
        while done < size {
            let bytes = &mut buffer[..(size - done).min(BLOCK as u64) as usize];
            file.read_exact(bytes).await?;
            sha.update(&*bytes);
            blocks.push(Sha256::digest(&*bytes).into());
            done += bytes.len() as u64;
            updates.send_modify(|v| v["done"] = json!(done));
        }
        let manifest = Manifest {
            name,
            size,
            sha256: format!("{:x}", sha.finalize()),
        };
        Ok(Self {
            file,
            manifest,
            blocks,
            ticket: None,
        })
    }

    pub async fn handle(
        &mut self,
        socket: TcpStream,
        invite: &Invite,
        updates: &Updates,
    ) -> Result<()> {
        // Only claim a device after a fresh, completed handshake and a valid
        // request in transport mode. A replayed handshake cannot claim a file.
        let (mut channel, request) = timeout(CONNECT, async {
            let mut channel = invite.handshake(socket, false).await?;
            let mut message = [0; 256];
            let n = channel.read(&mut message).await?;
            let request: Request = serde_json::from_slice(&message[..n])?;
            ensure!(!request.ticket.is_nil(), "Missing ticket");
            if let Some(ticket) = self.ticket {
                ensure!(ticket == request.ticket, "Already paired");
            } else {
                ensure!(request.offset.is_none(), "Pair first");
            }
            ensure!(
                request
                    .offset
                    .is_none_or(|start| start <= self.manifest.size),
                "Invalid offset"
            );
            channel.send(&serde_json::to_vec(&self.manifest)?).await?;
            Ok::<_, anyhow::Error>((channel, request))
        })
        .await??;
        self.ticket = Some(request.ticket);
        updates.send_modify(|v| {
            v["paired"] = json!(true);
            v["invite"] = Value::Null;
        });
        let Some(mut offset) = request.offset else {
            return Ok(());
        };
        let mut buffer = vec![0; BLOCK];
        self.file
            .seek(SeekFrom::Start(offset / BLOCK as u64 * BLOCK as u64))
            .await?;
        while offset < self.manifest.size {
            let block = (offset / BLOCK as u64) as usize;
            let start = block as u64 * BLOCK as u64;
            let bytes = &mut buffer[..(self.manifest.size - start).min(BLOCK as u64) as usize];
            self.file.read_exact(bytes).await?;
            // Unix locks are advisory. Changed bytes must never be sent even
            // if another process edits the original file in place.
            let digest: [u8; 32] = Sha256::digest(&*bytes).into();
            ensure!(digest == self.blocks[block], "The shared file changed");
            for packet in bytes[(offset - start) as usize..].chunks(FRAME) {
                timeout(STALL, channel.send(packet)).await??;
            }
            offset = start + bytes.len() as u64;
            updates.send_modify(|v| v["done"] = json!(offset));
        }
        Ok(())
    }
}

pub(super) async fn share(
    file: std::fs::File,
    name: String,
    size: u64,
    local: Ifv4Addr,
    updates: Updates,
) -> Result<Value> {
    let source = timeout(
        Duration::from_secs(1800),
        Source::prepare(File::from_std(file), name, size, &updates),
    )
    .await
    .context("Preparing this file took too long")??;
    ensure!(
        interfaces()?.contains(&local),
        "The selected network has changed"
    );
    let listener = TcpListener::bind((local.ip, 0))
        .await
        .context("Cannot listen on this network")?;
    listen(listener, source, local, updates).await
}

pub(super) async fn listen(
    listener: TcpListener,
    mut source: Source,
    local: Ifv4Addr,
    updates: Updates,
) -> Result<Value> {
    let invite = Invite::new(SocketAddrV4::new(local.ip, listener.local_addr()?.port()))?;
    let expires = (SystemTime::now().duration_since(UNIX_EPOCH)? + LIFETIME).as_secs();
    updates.send_replace(
        json!({"phase":"sharing","file":source.manifest,"invite":invite.encode(),
        "expires":expires,"paired":false,"done":0}),
    );
    let deadline = tokio::time::Instant::now() + LIFETIME;
    loop {
        let Ok(connection) = tokio::time::timeout_at(deadline, listener.accept()).await else {
            break;
        };
        let (socket, peer) = connection.context("The LAN listener stopped")?;
        if let SocketAddr::V4(peer) = peer
            && neighbor(&local, *peer.ip())
        {
            // Serial service bounds memory and fixes the pairing order. A
            // disconnect releases the socket. Expiry also stops active reads.
            if tokio::time::timeout_at(deadline, source.handle(socket, &invite, &updates))
                .await
                .is_err()
            {
                break;
            }
        }
    }
    Ok(json!({"phase":"expired"}))
}
