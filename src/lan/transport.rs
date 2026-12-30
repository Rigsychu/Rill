//! One direct TCP connection per request. The invitation authenticates a
//! standard Noise handshake. All metadata and file bytes use transport mode.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use if_addrs::{IfAddr, Ifv4Addr};
use std::net::{Ipv4Addr, SocketAddrV4};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, TcpStream},
};

pub(super) const FRAME: usize = 60 * 1024;
const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
const HEADER: &[u8] = b"Rill LAN v1";
const INVALID: &str = "Paste a complete Rill LAN invitation from a trusted sender.";

pub(super) fn interfaces() -> Result<Vec<Ifv4Addr>> {
    let mut addresses = Vec::new();
    for interface in if_addrs::get_if_addrs()? {
        if interface.is_oper_up()
            && let IfAddr::V4(address) = interface.addr
            && address.ip.is_private()
            && (8..=31).contains(&address.prefixlen)
        {
            addresses.push(address);
        }
    }
    addresses.sort_by_key(|address| address.ip);
    addresses.dedup_by_key(|address| address.ip);
    Ok(addresses)
}

pub(super) fn neighbor(local: &Ifv4Addr, peer: Ipv4Addr) -> bool {
    // Windows can report several matching prefixes, including a /32 host
    // route. Use the interface's on-link prefix, independent of route order.
    if !local.ip.is_private() || !(8..=31).contains(&local.prefixlen) {
        return false;
    }
    let mask = u32::MAX << (32 - local.prefixlen);
    let host = u32::from(peer) & !mask;
    peer.is_private()
        && peer != local.ip
        && u32::from(peer) & mask == u32::from(local.ip) & mask
        && (local.prefixlen == 31 || (host != 0 && host != !mask))
}

// No URL parsing, name resolution, proxy, redirection, or persistent device ID.
#[cfg_attr(test, derive(Clone))]
pub(super) struct Invite {
    pub address: SocketAddrV4,
    secret: [u8; 32],
}

impl Invite {
    pub fn new(address: SocketAddrV4) -> Result<Self> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret)
            .map_err(|_| anyhow::anyhow!("Could not create an invitation"))?;
        Ok(Self { address, secret })
    }

    pub fn encode(&self) -> String {
        format!(
            "rill-lan:1:{}:{}",
            self.address,
            URL_SAFE_NO_PAD.encode(self.secret)
        )
    }

    pub fn parse(text: &str) -> Result<Self> {
        ensure!(text.len() <= 128, INVALID);
        let (address, key) = text
            .trim()
            .strip_prefix("rill-lan:1:")
            .and_then(|value| value.rsplit_once(':'))
            .context(INVALID)?;
        let address: SocketAddrV4 = address.parse().context(INVALID)?;
        ensure!(address.ip().is_private() && address.port() >= 1024, INVALID);
        let secret = URL_SAFE_NO_PAD
            .decode(key)
            .context(INVALID)?
            .try_into()
            .map_err(|_| anyhow::anyhow!(INVALID))?;
        Ok(Self { address, secret })
    }

    pub async fn connect(&self, local: Ipv4Addr) -> Result<Channel> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddrV4::new(local, 0).into())?;
        self.handshake(socket.connect(self.address.into()).await?, true)
            .await
    }

    pub async fn handshake(&self, mut socket: TcpStream, client: bool) -> Result<Channel> {
        socket.set_nodelay(true)?;
        let builder = snow::Builder::new(PATTERN.parse()?)
            .prologue(HEADER)?
            .psk(0, &self.secret)?;
        let mut noise = if client {
            builder.build_initiator()?
        } else {
            builder.build_responder()?
        };
        let mut buf = [0u8; 256];
        while !noise.is_handshake_finished() {
            if noise.is_my_turn() {
                let n = noise.write_message(&[], &mut buf)?;
                write_frame(&mut socket, &buf[..n]).await?;
            } else {
                let n = read_frame(&mut socket, &mut buf).await?;
                ensure!(
                    noise.read_message(&buf[..n], &mut [0; 256])? == 0,
                    "Unexpected handshake data"
                );
            }
        }
        Ok(Channel {
            socket,
            noise: noise.into_transport_mode()?,
            buffer: vec![0; FRAME + 16],
        })
    }
}

pub(super) struct Channel {
    socket: TcpStream,
    noise: snow::TransportState,
    buffer: Vec<u8>,
}

async fn write_frame(socket: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    socket.write_u16(bytes.len().try_into()?).await?;
    socket.write_all(bytes).await?;
    Ok(())
}

async fn read_frame(socket: &mut TcpStream, buf: &mut [u8]) -> Result<usize> {
    let size = usize::from(socket.read_u16().await?);
    ensure!((16..=buf.len()).contains(&size), "Invalid LAN frame");
    socket.read_exact(&mut buf[..size]).await?;
    Ok(size)
}

impl Channel {
    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        ensure!(data.len() <= FRAME, "LAN message too large");
        let len = self.noise.write_message(data, &mut self.buffer)?;
        write_frame(&mut self.socket, &self.buffer[..len]).await
    }

    pub async fn read(&mut self, output: &mut [u8]) -> Result<usize> {
        let n = read_frame(&mut self.socket, &mut self.buffer).await?;
        ensure!(n - 16 <= output.len(), "LAN message too large");
        Ok(self.noise.read_message(&self.buffer[..n], output)?)
    }
}
