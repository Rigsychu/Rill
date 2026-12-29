use std::io::{self, ErrorKind::*};
use std::time::{Duration, SystemTime};

fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500..=599)
}

/// A working transfer can lose DNS, its route, or its TCP connection during
/// sleep or a network change. Keep initial connection failures bounded so
/// a mistyped address still fails quickly. HTTP responses keep their own budget.
pub fn network_down(error: &anyhow::Error, was_connected: bool) -> bool {
    error.chain().any(|cause| {
        if let Some(e) = cause.downcast_ref::<reqwest::Error>() {
            return was_connected && e.status().is_none() && (e.is_connect() || e.is_timeout());
        }
        cause.downcast_ref::<io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                NetworkDown | NetworkUnreachable | NotConnected | AddrNotAvailable
            ) || (was_connected
                && (matches!(
                    e.kind(),
                    ConnectionRefused
                        | ConnectionReset
                        | ConnectionAborted
                        | HostUnreachable
                        | TimedOut
                        | BrokenPipe
                ) || matches!(e.raw_os_error(), Some(11001 | 11002 | 11004))))
        })
    })
}

pub fn retryable(error: &anyhow::Error) -> bool {
    let mut transient = false;
    for cause in error.chain() {
        if let Some(err) = cause.downcast_ref::<reqwest::Error>() {
            if err.is_builder() || err.is_redirect() {
                return false;
            }
            if let Some(status) = err.status() {
                return retryable_status(status);
            }
            transient |= err.is_timeout() || err.is_connect() || err.is_body() || err.is_request();
        }
        // A response stream can wrap a socket reset in a decoding error.
        if let Some(err) = cause.downcast_ref::<io::Error>() {
            transient |= matches!(err.raw_os_error(), Some(11001 | 11002 | 11004));
            match err.kind() {
                PermissionDenied | StorageFull | Unsupported | InvalidInput | InvalidData => {
                    return false;
                }
                ConnectionRefused | ConnectionReset | ConnectionAborted | NotConnected
                | NetworkDown | NetworkUnreachable | HostUnreachable | AddrNotAvailable
                | BrokenPipe | TimedOut | Interrupted | WouldBlock | UnexpectedEof => {
                    transient = true;
                }
                _ => {}
            }
        }
    }
    transient
}

pub fn delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(5);
    Duration::from_secs((1u64 << exponent).min(30))
}

pub fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    let wait = if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        // An overflowing decimal is still a valid delay above our cap.
        Duration::from_secs(value.parse().unwrap_or(u64::MAX))
    } else {
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .unwrap_or_default()
    };
    Some(wait.min(Duration::from_secs(300)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_http_failures() {
        let retry = |code| retryable_status(reqwest::StatusCode::from_u16(code).unwrap());
        assert!([408, 429, 500, 502, 503, 504].into_iter().all(retry));
        assert!(![400, 401, 403, 404, 416].into_iter().any(retry));
        let err = reqwest::Client::builder()
            .user_agent("\n")
            .build()
            .unwrap_err();
        assert!(err.is_builder());
        assert!(!retryable(&err.into()));
    }

    #[test]
    fn only_a_previously_working_host_can_have_a_temporary_refusal() {
        let offline = anyhow::Error::new(io::Error::from(NetworkDown));
        assert!(network_down(&offline, false));
        let refused = anyhow::Error::new(io::Error::from(ConnectionRefused)).context("probe");
        assert!(!network_down(&refused, false));
        assert!(network_down(&refused, true));
        #[cfg(windows)]
        for code in [11001, 10060, 10065, 10054] {
            let err = anyhow::Error::new(io::Error::from_raw_os_error(code));
            assert!(network_down(&err, true), "WinSock {code}");
            assert!(retryable(&err), "WinSock {code}");
        }
    }

    #[test]
    fn checks_sources_through_context() {
        let retry = |kind: io::ErrorKind| {
            retryable(&anyhow::Error::new(io::Error::from(kind)).context("GET"))
        };
        for kind in [ConnectionReset, NetworkUnreachable, TimedOut, UnexpectedEof] {
            assert!(retry(kind), "{kind:?}");
        }
        for kind in [PermissionDenied, StorageFull, Unsupported, NotFound] {
            assert!(!retry(kind), "{kind:?}");
        }
        assert!(!retryable(&anyhow::anyhow!("unsupported download")));
    }

    #[test]
    fn backoff_saturates() {
        assert_eq!(
            [0, 1, 2, 3, 4, 5, 6, u32::MAX].map(|n| delay(n).as_secs()),
            [1, 1, 2, 4, 8, 16, 30, 30]
        );
    }

    #[test]
    fn parses_and_caps_both_retry_after_forms() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let wait = |s: &str| retry_after(s, now).map(|d| d.as_secs());
        assert_eq!(wait(" 12 "), Some(12));
        assert_eq!(wait("18446744073709551616"), Some(300));
        for secs in [0, 45, 600] {
            let date = httpdate::fmt_http_date(now + Duration::from_secs(secs));
            assert_eq!(wait(&date), Some(secs.min(300)));
        }
        assert_eq!(wait("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
        for bad in ["", "-1", "+1", "1.5", "later"] {
            assert_eq!(wait(bad), None);
        }
    }
}
