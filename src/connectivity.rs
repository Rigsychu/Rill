//! Hold Internet jobs when the OS reports no network. Never probe a site.
use std::{net::Ipv4Addr, time::Duration};
use tokio::sync::watch;
use url::{Host, Url};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, FreeLibrary, WIN32_ERROR},
    Networking::WinSock::{
        NL_NETWORK_CONNECTIVITY_HINT, NL_NETWORK_CONNECTIVITY_LEVEL_HINT,
        NetworkConnectivityLevelHintLocalAccess, NetworkConnectivityLevelHintNone,
    },
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};

/// True means the OS reports no Internet access. Start on the background
/// queue task before its first scheduling pass. The initial reading is
/// synchronous so a restored queue cannot race the monitor.
pub(crate) fn monitor() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(offline());
    tokio::spawn(poll(tx, offline));
    rx
}

async fn poll(tx: watch::Sender<bool>, read: impl Fn() -> bool + Send + Clone + 'static) {
    loop {
        let next = tokio::select! {
            biased;
            _ = tx.closed() => return,
            value = async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                tokio::task::spawn_blocking(read.clone()).await.unwrap_or(false)
            } => value,
        };
        tx.send_if_modified(|previous| std::mem::replace(previous, next) != next);
    }
}

fn offline() -> bool {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("RILL_TEST_NETWORK_FILE").and_then(test_override) {
        return value;
    }

    platform_offline()
}

#[cfg(unix)]
fn platform_offline() -> bool {
    // UDP connect only asks the kernel to choose a route. No packet or
    // DNS request is sent. Hold on an explicit lack of routes to both
    // address families. A permission or socket error is inconclusive.
    use std::net::{SocketAddr, UdpSocket};
    fn no_route(local: &str, target: SocketAddr) -> bool {
        let Some(error) = UdpSocket::bind(local).and_then(|s| s.connect(target)).err() else {
            return false;
        };
        matches!(
            error.raw_os_error(),
            Some(libc::ENETUNREACH | libc::ENETDOWN | libc::EHOSTUNREACH | libc::EAFNOSUPPORT)
        )
    }
    no_route("0.0.0.0:0", ([192, 0, 2, 1], 443).into())
        && no_route("[::]:0", ([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1], 443).into())
}

#[cfg(windows)]
fn platform_offline() -> bool {
    // Resolve on demand so Windows versions without this export can still
    // launch the app. Only load the system copy and hold it through the call.
    type GetHint = unsafe extern "system" fn(*mut NL_NETWORK_CONNECTIVITY_HINT) -> WIN32_ERROR;
    let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: Both names are NUL-terminated. The signature is the SDK's
    // GetNetworkConnectivityHint and hint is writable for the entire call.
    let status = unsafe {
        let dll = LoadLibraryExW(
            windows_sys::w!("iphlpapi.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if dll.is_null() {
            return false;
        }
        let status =
            GetProcAddress(dll, windows_sys::s!("GetNetworkConnectivityHint")).map(|addr| {
                let get_hint: GetHint = std::mem::transmute(addr);
                get_hint(&mut hint)
            });
        FreeLibrary(dll);
        status
    };
    disconnected(status, hint.ConnectivityLevel)
}

#[cfg(windows)]
fn disconnected(status: Option<WIN32_ERROR>, level: NL_NETWORK_CONNECTIVITY_LEVEL_HINT) -> bool {
    status == Some(ERROR_SUCCESS)
        && (level == NetworkConnectivityLevelHintNone
            || level == NetworkConnectivityLevelHintLocalAccess)
}

#[cfg(debug_assertions)]
fn test_override(file: impl AsRef<std::path::Path>) -> Option<bool> {
    use std::io::Read;
    let mut bytes = Vec::with_capacity(8);
    std::fs::File::open(file)
        .ok()?
        .take(8)
        .read_to_end(&mut bytes)
        .ok()?;
    match bytes.as_slice() {
        b"offline" => Some(true),
        b"online" => Some(false),
        _ => None,
    }
}

/// A local .torrent may contain LAN trackers that don't appear in its
/// synthetic magnet URL. Let those jobs try the local network.
pub(crate) fn needs_internet(job: &crate::model::Job) -> bool {
    !job.torrent.as_ref().is_some_and(|info| info.from_file) && should_wait(&job.url)
}

/// Never resolve a name just to schedule a job. Magnets without trackers
/// rely on the public DHT. One local tracker is enough to try a LAN transfer.
fn should_wait(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    if url.scheme() == "magnet" {
        return url
            .query_pairs()
            .filter(|(k, _)| k == "tr")
            .all(|(_, tracker)| Url::parse(&tracker).is_ok_and(|address| internet_host(&address)));
    }
    matches!(url.scheme(), "http" | "https") && internet_host(&url)
}

pub(crate) fn internet_host(url: &Url) -> bool {
    // For non-special schemes like udp:, url::Url can return an IPv4
    // literal as a domain. Run it through the same host parser as HTTP.
    match url.host_str().and_then(|name| Host::parse(name).ok()) {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name.contains('.')
                && name != "home.arpa"
                && ![
                    ".localhost",
                    ".local",
                    ".localdomain",
                    ".lan",
                    ".home",
                    ".home.arpa",
                    ".internal",
                    ".corp",
                    ".intranet",
                ]
                .iter()
                .any(|suffix| name.ends_with(suffix))
        }
        Some(Host::Ipv4(ip)) => !local_v4(ip),
        Some(Host::Ipv6(ip)) => {
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.to_ipv4_mapped().is_some_and(local_v4))
        }
        None => false,
    }
}

fn local_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_private()
        || ip.is_link_local()
        || matches!(ip.octets(), [100, 64..=127, _, _]) // Shared address space, including VPNs.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn requires_a_successful_unambiguous_hint() {
        use windows_sys::Win32::Networking::WinSock::{
            NetworkConnectivityLevelHintConstrainedInternetAccess,
            NetworkConnectivityLevelHintHidden, NetworkConnectivityLevelHintInternetAccess,
            NetworkConnectivityLevelHintUnknown,
        };
        for level in [
            NetworkConnectivityLevelHintNone,
            NetworkConnectivityLevelHintLocalAccess,
        ] {
            assert!(disconnected(Some(ERROR_SUCCESS), level));
            assert!(!disconnected(None, level));
            assert!(!disconnected(Some(5), level));
        }
        for level in [
            NetworkConnectivityLevelHintInternetAccess,
            NetworkConnectivityLevelHintConstrainedInternetAccess,
            NetworkConnectivityLevelHintHidden,
            NetworkConnectivityLevelHintUnknown,
            99,
        ] {
            assert!(!disconnected(Some(ERROR_SUCCESS), level));
        }
    }

    #[test]
    fn bypasses_the_hold_for_lan_and_loopback() {
        for url in [
            "http://localhost:8080/file",
            "http://api.LOCALHOST./",
            "http://intranet/",
            "https://nas.local/",
            "http://printer.lan/",
            "https://files.corp/",
            "https://files.home.arpa./",
            "http://127.1/",
            "http://10.0.0.1/",
            "http://172.31.0.1/",
            "http://192.168.0.1/",
            "http://169.254.3.2/",
            "http://100.64.0.1/",
            "http://[::1]/",
            "http://[::ffff:192.168.0.1]/",
            "http://[fe80::1]/",
            "http://[fd00::1]/",
            "file://files.example.org/share/",
            "magnet:?xt=urn:btih:0123456789012345678901234567890123456789&tr=udp://127.0.0.1:8000",
            "magnet:?tr=https://tracker.example.org/&tr=http%3A%2F%2F10.1.2.3%3A3456%2Fannounce",
            "invalid",
        ] {
            assert!(!should_wait(url), "{url}");
        }
    }

    #[test]
    fn checks_the_parsed_host_and_address_boundaries() {
        for url in [
            "https://example.org/localhost?host=127.0.0.1",
            "https://localhost.example.org/",
            "https://notlocal.test/",
            "http://172.32.0.1/",
            "http://100.128.0.1/",
            "https://[2606:4700:4700::1111]/",
            "https://[::ffff:8.8.8.8]/",
            "magnet:?xt=urn:btih:0123456789012345678901234567890123456789",
            "magnet:?tr=https://tracker.example.org/&tr=udp://tracker.example.net:1234",
        ] {
            assert!(should_wait(url), "{url}");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn override_requires_exact_content() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("network");
        assert_eq!(test_override(&path), None);
        for (text, expected) in [
            ("offline", Some(true)),
            ("online", Some(false)),
            ("offline\n", None),
            ("online ", None),
            ("OFFLINE", None),
            ("", None),
        ] {
            std::fs::write(&path, text)?;
            assert_eq!(test_override(&path), expected);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn polls_only_until_the_last_receiver_drops_and_skips_unchanged_samples() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let (tx, rx) = watch::channel(true);
        let mut other = rx.clone();
        let task = tokio::spawn(poll(tx, move || calls.fetch_add(1, Ordering::Relaxed) == 0));
        drop(rx);
        other.changed().await.unwrap();
        assert!(!*other.borrow());
        assert_eq!(count.load(Ordering::Relaxed), 2);
        drop(other);
        task.await.unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }
}
