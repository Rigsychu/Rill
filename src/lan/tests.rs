use super::*;
use crate::work;
use if_addrs::Ifv4Addr;
use receive::Receiver;
use std::{fs, net::SocketAddrV4};
use tempfile::tempdir;
use tokio::{fs::File, io::AsyncWriteExt, net::TcpListener};

// All socket tests use an explicit loopback fixture. The production parser
// rejects loopback, even when presented with a real, otherwise valid key.
#[test]
fn only_literal_private_neighbors_and_unprivileged_ports() -> Result<()> {
    let address: SocketAddrV4 = "192.168.1.50:48930".parse()?;
    let code = Invite::new(address)?.encode();
    assert_eq!(Invite::parse(&code)?.encode(), code);
    for invalid in [
        "127.0.0.1:4550",
        "1.1.1.1:4550",
        "192.168.1.1:80",
        "0.0.0.0:2000",
        "169.254.1.1:4000",
        "example.org:4000",
        "[::1]:4000",
        "10.0.0.1:5555/a",
    ] {
        assert!(Invite::parse(&code.replace(&address.to_string(), invalid)).is_err());
    }
    assert!(Invite::parse(&code[..code.len() - 1]).is_err());
    let local = Ifv4Addr {
        ip: "192.168.1.4".parse()?,
        netmask: "255.255.255.0".parse()?,
        prefixlen: 24,
        broadcast: None,
    };
    assert!(neighbor(&local, *address.ip()));
    for invalid in [
        "192.168.1.0",
        "192.168.1.255",
        "192.168.2.4",
        "192.168.1.4",
        "10.0.0.1",
    ] {
        assert!(!neighbor(&local, invalid.parse()?));
    }
    Ok(())
}

#[tokio::test]
async fn pinned_file_authenticated_pair_and_resume() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("chosen.bin");
    let data: Vec<u8> = (0..270_000).map(|n| (n % 251) as u8).collect();
    fs::write(&path, &data)?;
    let (updates, state) = watch::channel(json!({}));
    let mut source = send::Source::prepare(
        File::from_std(work::for_verification(&path)?),
        "chosen.bin".into(),
        data.len() as u64,
        &updates,
    )
    .await?;
    fs::rename(&path, dir.path().join("first.bin"))?;
    fs::write(&path, b"must never be served")?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr()?.port());
    let invite = Invite::new(address)?;
    let server = invite.clone();
    let expected = source.manifest.clone();
    let tx = updates.clone();
    let task = tokio::spawn(async move {
        let mut results = Vec::new();
        for _ in 0..6 {
            let (socket, _) = listener.accept().await.unwrap();
            results.push(source.handle(socket, &server, &tx).await.is_ok());
        }
        results
    });
    let local = Ipv4Addr::LOCALHOST;
    let mut client = Receiver {
        invite: Invite::new(address)?,
        local,
        ticket: Uuid::new_v4(),
    };
    assert!(client.request(None).await.is_err());
    client.invite = invite;
    assert!(client.request(Some(0)).await.is_err());
    let (_, manifest) = client.request(None).await?;
    assert_eq!(manifest, expected);
    assert_eq!(state.borrow()["paired"], true);
    let original = client.ticket;
    client.ticket = Uuid::new_v4();
    assert!(client.request(None).await.is_err());
    client.ticket = original;
    assert!(client.request(Some(manifest.size + 1)).await.is_err());
    let temp = tempfile::NamedTempFile::new_in(dir.path())?;
    let id = work::opened_file_id(temp.as_file())?;
    let (writer, temp) = temp.into_parts();
    let mut writer = File::from_std(writer);
    let mut done = 7433;
    writer.write_all(&data[..done as usize]).await?;
    client
        .download(&manifest, &mut writer, &mut done, &updates)
        .await?;
    assert_eq!(done, manifest.size);
    drop(writer);
    let result = receive::publish(temp, id, dir.path(), &manifest).await?;
    assert_eq!(result["phase"], "saved");
    assert_eq!(fs::read(dir.path().join("chosen (1).bin"))?, data);
    assert_eq!(fs::read(path)?, b"must never be served");
    assert_eq!(task.await?, [false, false, true, false, false, true]);
    Ok(())
}

#[tokio::test]
async fn checksum_failure_never_publishes() -> Result<()> {
    let dir = tempdir()?;
    let mut temp = tempfile::NamedTempFile::new_in(dir.path())?;
    std::io::Write::write_all(&mut temp, b"abc")?;
    let id = work::opened_file_id(temp.as_file())?;
    let manifest = Manifest {
        name: "out.bin".into(),
        size: 3,
        sha256: "0".repeat(64),
    };
    let error = receive::publish(temp.into_temp_path(), id, dir.path(), &manifest)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("SHA-256"));
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn expiry_closes_the_listener_without_a_peer() -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let (updates, mut view) = watch::channel(json!({}));
    let source =
        send::Source::prepare(File::open(file.path()).await?, "empty".into(), 0, &updates).await?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let local = Ifv4Addr {
        ip: Ipv4Addr::LOCALHOST,
        netmask: "255.0.0.0".parse()?,
        prefixlen: 8,
        broadcast: None,
    };
    let task = tokio::spawn(send::listen(listener, source, local, updates));
    view.wait_for(|v| v["phase"] == "sharing").await?;
    tokio::time::advance(LIFETIME + Duration::from_secs(1)).await;
    assert_eq!(task.await??["phase"], "expired");
    drop(TcpListener::bind(address).await?);
    Ok(())
}

#[tokio::test]
async fn interrupted_download_resumes_after_explicit_save_and_drops_partial_on_cancel() -> Result<()>
{
    let dir = tempdir()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let invite = Invite::new(SocketAddrV4::new(
        Ipv4Addr::LOCALHOST,
        listener.local_addr()?.port(),
    ))?;
    let server = invite.clone();
    let (updates, mut view) = watch::channel(json!({}));
    let (tx, rx) = mpsc::channel(1);
    let receiver = tokio::spawn(receive::pair(invite, Ipv4Addr::LOCALHOST, updates, rx));
    let manifest = Manifest {
        name: "archive.bin".into(),
        size: 8,
        sha256: "a".repeat(64),
    };
    let mut ticket = None;
    for offset in [None, Some(0), Some(4)] {
        let (socket, _) = timeout(CONNECT, listener.accept()).await??;
        let mut channel = server.handshake(socket, false).await?;
        let mut bytes = [0; 256];
        let n = channel.read(&mut bytes).await?;
        let request: Request = serde_json::from_slice(&bytes[..n])?;
        assert_eq!(request.offset, offset);
        assert_eq!(*ticket.get_or_insert(request.ticket), request.ticket);
        channel.send(&serde_json::to_vec(&manifest)?).await?;
        match offset {
            None => {
                view.wait_for(|v| v["phase"] == "paired").await?;
                assert_eq!(fs::read_dir(dir.path())?.count(), 0);
                tx.send(Action::Receive(dir.path().to_path_buf())).await?;
            }
            Some(0) => {
                channel.send(b"1234").await?;
                drop(channel);
                let interrupted =
                    timeout(CONNECT, view.wait_for(|v| v["phase"] == "paused")).await??;
                assert_eq!(interrupted["done"], 4);
                assert_eq!(interrupted["interrupted"], true);
                drop(interrupted);
                tx.send(Action::Resume).await?;
            }
            _ => {
                tx.send(Action::Pause).await?;
                timeout(
                    CONNECT,
                    view.wait_for(|v| v["phase"] == "paused" && v["interrupted"] == false),
                )
                .await??;
                receiver.abort();
            }
        }
    }
    assert!(receiver.await.unwrap_err().is_cancelled());
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn only_explicit_actions_start_and_stop_a_session() -> Result<()> {
    assert_eq!(command(json!({"action":"status"})).await?["phase"], "idle");
    assert!(
        command(json!({"action":"share","path":"anything"}))
            .await
            .is_err()
    );
    let view = start(json!({"phase":"selected"}), |_, mut actions| async move {
        let _ = actions.recv().await;
        Ok(Value::Null)
    })?;
    assert!(
        command(json!({"action":"stop","session":"stale"}))
            .await
            .is_err()
    );
    assert!(
        command(json!({"action":"receive","session":view["session"],"folder":"forbidden"}))
            .await
            .is_err()
    );
    let stopped = command(json!({"action":"stop","session":view["session"]})).await?;
    assert_eq!(stopped["phase"], "idle");
    Ok(())
}
