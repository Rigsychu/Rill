use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn bonded() -> (Labs, Vec<Interface>) {
    let available: Vec<_> = ["192.0.2.1", "192.0.2.2"]
        .into_iter()
        .map(|s| Interface {
            name: "test".into(),
            address: s.into(),
        })
        .collect();
    let labs = Labs {
        interfaces: available.iter().map(|i| i.address.clone()).collect(),
        secondary_mib: 1,
        ..Labs::default()
    };
    (labs, available)
}

#[test]
fn race_reuses_fastest_valid_route_per_origin_and_retires_failures() {
    let mut link = Link::new(None, true);
    let target = Url::parse("https://host.test/path?secret").unwrap();
    let mut trials = vec![];
    let count = if cfg!(feature = "http3") { 6 } else { 4 };
    for _ in 0..count {
        let route = link.select(&target).unwrap();
        trials.push((route.local.is_ipv4(), route.version));
        let time = if route.version == Version::HTTP_2 && route.local.is_ipv6() {
            1
        } else {
            20
        };
        link.record(&target, &route, Some(Duration::from_millis(time)));
    }
    trials.sort();
    trials.dedup();
    assert_eq!(trials.len(), count);
    let next = target.join("/another").unwrap();
    let winner = link.select(&next).unwrap();
    assert_eq!(winner.version, Version::HTTP_2);
    assert!(winner.local.is_ipv6());
    link.record(&next, &winner, None);
    assert!(!Arc::ptr_eq(&link.select(&next).unwrap(), &winner));
    let literal = Url::parse("http://[::1]/").unwrap();
    let single = link.select(&literal).unwrap();
    assert_eq!(single.version, Version::HTTP_11);
    assert!(single.local.is_ipv6());
    link.record(&literal, &single, None);
    assert!(link.select(&literal).is_none());
}

#[test]
fn missing_primary_never_promotes_secondary() {
    let (labs, available) = bonded();
    let mut missing = State::configured(&labs, &available[1..]);
    let target = Url::parse("https://host.test").unwrap();
    assert!(missing.select(&target, MIB).is_none());
    assert_eq!(missing.spent, 0);
    let mut zero = State::configured(
        &Labs {
            secondary_mib: 0,
            ..labs
        },
        &available,
    );
    for _ in 0..3 {
        assert_eq!(
            zero.schedule(&target, MIB).unwrap().local.to_string(),
            available[0].address
        );
    }
    assert_eq!(zero.spent, 0);
}

#[test]
fn oversized_ranges_cannot_overrun_a_small_remaining_allowance() {
    let (labs, available) = bonded();
    let mut state = State::configured(&labs, &available);
    let target = Url::parse("https://host.test").unwrap();
    state.spent = MIB - 100;
    state.next = 1;
    let route = state.schedule(&target, 101).unwrap();
    assert_eq!(route.local.to_string(), available[0].address);
    assert_eq!(state.remaining(), 100);
    let pool = Transport(Arc::new(Mutex::new(state)));
    assert_eq!(pool.request_size(None), None);
    pool.state().schedule(&target, 100).unwrap();
    assert_eq!(pool.state().remaining(), 0);
}

#[test]
fn cloned_pools_share_reservations_even_after_reconfigure() {
    let (labs, available) = bonded();
    let shared = Transport(Arc::new(Mutex::new(State::configured(&labs, &available))));
    assert_eq!(shared.request_size(None), Some(MIB));
    assert_eq!(shared.request_size(Some(1024)), Some(1024));
    let target = Url::parse("https://host.test").unwrap();
    let mut workers = Vec::new();
    for _ in 0..16 {
        let pool = shared.clone();
        let url = target.clone();
        workers.push(std::thread::spawn(move || {
            pool.state().schedule(&url, MIB / 4).unwrap().local
        }));
    }
    let addresses: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    assert_eq!(
        addresses
            .iter()
            .filter(|a| a.to_string() == available[1].address)
            .count(),
        4
    );
    assert_eq!(shared.state().spent, MIB);
    assert_eq!(shared.request_size(None), None);
    shared.reconfigure(&Labs::default());
    shared.reconfigure(&labs);
    assert_eq!(shared.state().remaining(), 0);
    assert_eq!(shared.state().spent, MIB);
}

#[test]
fn proxy_uses_original_client_without_allocating_secondary_bytes() {
    let (labs, available) = bonded();
    let mut state = State::configured(&labs, &available);
    state.proxy = Some(Matcher::builder().all("http://proxy.test").build());
    state.next = 1;
    let target = Url::parse("https://host.test/path?secret").unwrap();
    assert!(state.select(&target, MIB).is_none());
    assert_eq!(state.spent, 0);
}

#[tokio::test]
async fn h2_client_sends_http2_preface_on_a_bound_socket() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = socket.local_addr().unwrap();
    let url = format!("http://{local}/");
    if Matcher::from_system()
        .intercept(&url.parse().unwrap())
        .is_some()
    {
        return;
    }
    let client = client::range_client(local.ip(), None, Version::HTTP_2).unwrap();
    // Cleartext prior knowledge is only used by this loopback fixture.
    // Production races allow HTTP/2 and QUIC only for HTTPS targets.
    let serve = async {
        let (mut stream, peer) = socket.accept().await.unwrap();
        assert_eq!(peer.ip(), local.ip());
        let mut preface = [0; 24];
        stream.read_exact(&mut preface).await.unwrap();
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
    };
    let request = client.get(url).version(Version::HTTP_2).send();
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            () = serve => (),
            _ = request => panic!("HTTP/2 closed before the server accepted the connection"),
        }
    })
    .await
    .unwrap();
}

#[cfg(feature = "http3")]
#[tokio::test]
async fn http3_client_starts_quic_on_the_selected_address() {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let local = socket.local_addr().unwrap();
    let url = format!("https://{local}/");
    if Matcher::from_system()
        .intercept(&url.parse().unwrap())
        .is_some()
    {
        return;
    }
    let client = client::range_client(local.ip(), None, Version::HTTP_3).unwrap();
    let request = client.get(url).version(Version::HTTP_3).send();
    let mut packet = [0; 2048];
    tokio::select! {
        result = socket.recv_from(&mut packet) => {
            let (size, peer) = result.unwrap();
            assert_eq!(peer.ip(), local.ip());
            assert!(size >= 1200);
            assert_ne!(packet[0] & 0x80, 0); // QUIC long header
        }
        _ = request => panic!("HTTP/3 closed before the QUIC handshake"),
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Missing QUIC handshake"),
    }
}

#[tokio::test]
async fn validated_range_and_bad_validator_fallback_use_only_the_supplied_url() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file?secret", socket.local_addr().unwrap());
    let transport = Transport::new(&Labs {
        protocols: true,
        ..Labs::default()
    });
    // Corporate CI can explicitly proxy even loopback traffic. Never send
    // the local test URL through such a proxy.
    if Matcher::from_system()
        .intercept(&url.parse().unwrap())
        .is_some()
    {
        return;
    }
    let server = tokio::spawn(async move {
        for tag in ["ok", "stale", "ok"] {
            let (mut stream, _) = socket.accept().await.unwrap();
            let mut lines = BufReader::new(&mut stream).lines();
            assert_eq!(
                lines.next_line().await.unwrap().unwrap(),
                "GET /file?secret HTTP/1.1"
            );
            let mut headers = vec![];
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
                headers.push(line.to_ascii_lowercase());
            }
            for expected in [
                "range: bytes=1-2",
                "if-range: \"ok\"",
                "accept-encoding: identity",
            ] {
                assert!(headers.iter().any(|h| h == expected));
            }
            stream.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nContent-Range: bytes 1-2/4\r\nETag: \"{tag}\"\r\nConnection: close\r\n\r\nbc").as_bytes()).await.unwrap();
        }
    });
    let fallback = client::build().unwrap();
    for default in [false, true] {
        let task = transport.request(&fallback, &url, "\"ok\"", Span { start: 1, end: 2 }, 4);
        fn assert_send<T: Send>(_: &T) {}
        assert_send(&task);
        let response = task.await.unwrap();
        probe::check_range(&response, 1, 2, 4, Some("\"ok\"")).unwrap();
        assert_eq!(response.bytes().await.unwrap(), "bc");
        let info = transport.diagnostics();
        assert_eq!(info.contains("default client"), default);
        assert!(info.contains("HTTP/1.1") && info.contains("IPv4") && !info.contains("secret"));
    }
    server.await.unwrap();
}
