use std::{net::IpAddr, time::Duration};

use anyhow::Context;
use reqwest::{
    Client, ClientBuilder, Url, Version,
    header::{ACCEPT_ENCODING, HeaderMap, HeaderValue},
    redirect::Policy,
};

const MAX_REDIRECTS: usize = 10;

/// Reuse this client across probes and downloads. Reject userinfo before
/// calling `get`, which can convert it to Basic auth before the first redirect.
/// Redact request errors before display since reqwest can attach a URL.
pub fn build() -> anyhow::Result<Client> {
    build_for_browser(false)
}

pub fn build_for_browser(store: bool) -> anyhow::Result<Client> {
    with_redirects(Policy::custom(move |attempt| {
        if store && crate::registration::store_excluded(attempt.url().as_str()) {
            return attempt.error("Unsupported Store destination");
        }
        match check_redirect(attempt.url(), attempt.previous()) {
            Ok(()) => attempt.follow(),
            Err(reason) => attempt.error(reason),
        }
    }))
}

/// A discovered URL is authorized for that exact destination only. Do not
/// follow redirects even during the one-byte probe or later range requests.
pub(crate) fn direct_client() -> Option<&'static Client> {
    static DIRECT: std::sync::OnceLock<Option<Client>> = std::sync::OnceLock::new();
    DIRECT
        .get_or_init(|| with_redirects(Policy::none()).ok())
        .as_ref()
}

fn with_redirects(redirects: Policy) -> anyhow::Result<Client> {
    builder(redirects)
        .build()
        .context("Could not initialize Rill's HTTP client")
}

fn builder(redirects: Policy) -> ClientBuilder {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

    Client::builder()
        .use_native_tls()
        .user_agent(concat!(
            "Rill/",
            env!("CARGO_PKG_VERSION"),
            " (download manager)"
        ))
        .default_headers(headers)
        // Preserve byte offsets even if another dependency enables compression.
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .referer(false)
        .redirect(redirects)
        .connect_timeout(Duration::from_secs(15))
        // Only time out stalled reads. A large transfer has no overall deadline.
        .read_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(4)
}

/// Only for a final URL already approved for a range. No redirect or
/// transparent request replay may spend a second allocation on this route.
pub(crate) fn range_client(
    local: IpAddr,
    _device: Option<&str>,
    version: Version,
) -> Option<Client> {
    let client = builder(Policy::none())
        .local_address(local)
        .retry(reqwest::retry::never());
    // A source IP alone may still follow the default route on a weak host.
    // Where supported, also constrain the TCP socket to the chosen device.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let client = match _device {
        Some(name) => client.interface(name),
        None => client,
    };
    match version {
        Version::HTTP_11 => client.http1_only(),
        Version::HTTP_2 => client.use_rustls_tls().http2_prior_knowledge(),
        #[cfg(feature = "http3")]
        Version::HTTP_3 => client
            .use_rustls_tls()
            .http3_prior_knowledge()
            .dns_resolver(std::sync::Arc::new(Family(local))),
        _ => return None,
    }
    .build()
    .ok()
}

// Hyper filters TCP destinations by local address. QUIC has its own
// resolver path and can otherwise try IPv4 on a dual-stack IPv6 socket.
#[cfg(feature = "http3")]
struct Family(IpAddr);

#[cfg(feature = "http3")]
impl reqwest::dns::Resolve for Family {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let v4 = self.0.is_ipv4();
        Box::pin(async move {
            let addresses = tokio::net::lookup_host(format!("{}:0", name.as_str())).await?;
            let matches = addresses.filter(move |addr| addr.is_ipv4() == v4);
            Ok(Box::new(matches) as reqwest::dns::Addrs)
        })
    }
}

fn check_redirect(next: &Url, previous: &[Url]) -> Result<(), &'static str> {
    // The first entry is the original request, so hop one has one prior URL.
    if previous.len() > MAX_REDIRECTS {
        return Err("Too many download redirects");
    }
    if !matches!(next.scheme(), "http" | "https") || !next.has_host() {
        return Err("Redirect requires an HTTP or HTTPS URL with a host");
    }
    if !next.username().is_empty() || next.password().is_some() {
        return Err("Redirect contains embedded credentials");
    }
    if next.scheme() == "http" && previous.iter().any(|url| url.scheme() == "https") {
        return Err("Blocked an insecure redirect from HTTPS to HTTP");
    }
    let target = request_url(next);
    if previous.iter().any(|url| request_url(url) == target) {
        return Err("Download redirect loop detected");
    }
    Ok(())
}

// Fragments never reach the server. Keep the query and its exact escaping.
fn request_url(url: &Url) -> &str {
    let raw = url.as_str();
    raw.split_once('#').map_or(raw, |(base, _)| base)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn allows_http_upgrades_and_signed_cdn_links() {
        let start = url("http://example.test/file");
        let secure = url("https://example.test/file");
        let cdn = url("https://cdn.test/@file?key=a%2Fb");
        let refreshed = url("https://cdn.test/@file?key=a/b");
        assert!(check_redirect(&secure, std::slice::from_ref(&start)).is_ok());
        assert!(check_redirect(&cdn, &[start, secure]).is_ok());
        assert!(check_redirect(&refreshed, &[cdn]).is_ok());
    }

    #[test]
    fn blocks_downgrades_even_after_an_upgrade() {
        let history = [url("http://example.test/"), url("https://cdn.test/file")];
        let next = url("http://mirror.test/file");
        assert!(check_redirect(&next, &history[..1]).is_ok());
        assert!(
            check_redirect(&next, &history)
                .unwrap_err()
                .contains("HTTPS")
        );
    }

    #[test]
    fn rejects_unsafe_targets_without_echoing_urls() {
        let history = [url("https://source.test/?key=private")];
        for raw in [
            "ftp://private.test/file",
            "file:///private",
            "data:text/plain,private",
            "https://private@example.test/",
            "https://:private@example.test/",
            "https://user:private@example.test/",
        ] {
            let reason = check_redirect(&url(raw), &history).unwrap_err();
            assert!(!reason.contains("private"));
            assert!(!reason.contains(".test"));
        }
    }

    #[test]
    fn detects_self_and_multi_hop_loops_ignoring_fragments() {
        let history = [url("https://a.test/file#one"), url("https://b.test/")];
        for raw in ["https://b.test/", "https://A.test:443/file#two"] {
            let reason = check_redirect(&url(raw), &history).unwrap_err();
            assert!(reason.contains("loop"));
        }
    }

    #[test]
    fn allows_exactly_the_configured_number_of_hops() {
        let history: Vec<_> = (0..=MAX_REDIRECTS)
            .map(|i| url(&format!("https://example.test/{i}")))
            .collect();
        let next = url("https://example.test/final");
        assert!(check_redirect(&next, &history[..MAX_REDIRECTS]).is_ok());
        assert!(check_redirect(&next, &history).is_err());
    }
}
