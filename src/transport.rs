//! Opt-in range routing. Each race entrant carries a different, already
//! admitted range. No extra probe, host, connection slot or detached task.
mod race;

use crate::{client, model::Labs, probe, ranges::Span};
use hyper_util::client::{legacy::connect::HttpInfo, proxy::matcher::Matcher};
use race::{Link, Route};
use reqwest::{
    Client, Response, Url, Version,
    header::{IF_RANGE, RANGE},
};
use std::{
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Interface {
    pub name: String,
    pub address: String,
}

/// Local enumeration only. Scoped addresses need an interface index and
/// cannot be represented by reqwest's portable local_address API.
pub fn interfaces() -> Vec<Interface> {
    let mut list = Vec::new();
    for item in if_addrs::get_if_addrs().unwrap_or_default() {
        let ip = item.ip();
        if item.is_oper_up()
            && !item.is_loopback()
            && !item.is_link_local()
            && !ip.is_unspecified()
            && !ip.is_multicast()
        {
            list.push(Interface {
                address: ip.to_string(),
                name: item.name,
            });
        }
    }
    list.sort_by(|a, b| a.address.cmp(&b.address));
    list.dedup_by(|a, b| a.address == b.address);
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

#[derive(Clone, Default)]
pub struct Transport(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    links: Vec<Link>,
    next: usize,
    limit: u64,
    spent: u64,
    last: String,
    proxy: Option<Matcher>,
}

impl State {
    fn configured(labs: &Labs, available: &[Interface]) -> Self {
        let mut links = Vec::new();
        if labs.interfaces.is_empty() {
            if labs.protocols {
                links.push(Link::new(None, true));
            }
        } else {
            let mut selected = Vec::new();
            for (index, value) in labs.interfaces.iter().enumerate() {
                let device = available.iter().find(|i| i.address == *value);
                // Never promote a metered address if the primary disappeared.
                if index == 0 && device.is_none() {
                    break;
                }
                if let Some(device) = device
                    && let Ok(ip) = value.parse::<IpAddr>()
                    && !selected.contains(&ip)
                {
                    selected.push(ip);
                    links.push(Link::new(Some((ip, &device.name)), labs.protocols));
                }
            }
        }
        Self {
            proxy: (labs.protocols || !labs.interfaces.is_empty()).then(Matcher::from_system),
            links,
            limit: u64::from(labs.secondary_mib) * MIB,
            ..Self::default()
        }
    }

    fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.spent)
    }

    fn select(&mut self, url: &Url, bytes: u64) -> Option<Arc<Route>> {
        let proxy = self.proxy.as_ref()?;
        if self.links.is_empty() {
            return None;
        }
        // reqwest QUIC cannot tunnel via a system proxy. Honor the same
        // matcher (including NO_PROXY) both at startup and after OS changes.
        let uri = url.as_str().parse().ok()?;
        if proxy.intercept(&uri).is_some() || Matcher::from_system().intercept(&uri).is_some() {
            return None;
        }
        self.schedule(url, bytes)
    }

    fn schedule(&mut self, url: &Url, bytes: u64) -> Option<Arc<Route>> {
        let count = if bytes <= self.remaining() {
            self.links.len()
        } else {
            1
        };
        for _ in 0..count {
            let i = self.next % count;
            self.next = (i + 1) % self.links.len();
            if let Some(route) = self.links[i].select(url) {
                if i != 0 {
                    // Charge before dispatch, including retries and cancelled
                    // ranges. No refund for an uncertain network outcome.
                    self.spent += bytes;
                }
                return Some(route);
            }
        }
        None
    }
}

impl Transport {
    pub fn new(labs: &Labs) -> Self {
        let transport = Self::default();
        transport.reconfigure(labs);
        transport
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn reconfigure(&self, labs: &Labs) {
        let available = if labs.interfaces.is_empty() {
            vec![]
        } else {
            interfaces()
        };
        let mut next = State::configured(labs, &available);
        let mut state = self.state();
        next.spent = state.spent;
        *state = next;
    }

    pub fn diagnostics(&self) -> String {
        let state = self.state();
        let mut text = state.last.clone();
        if state.links.len() > 1 || state.spent > 0 {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str(&format!(
                "Secondary {:.2}/{} MiB requested",
                state.spent as f64 / MIB as f64,
                state.limit / MIB
            ));
        }
        text
    }

    /// Keep large blocks eligible for sharing even with a small allowance.
    /// The caller resumes from the last confirmed byte like a tuner trial.
    pub(crate) fn request_size(&self, current: Option<u64>) -> Option<u64> {
        let state = self.state();
        // Leave very small remainders for naturally short ranges. Capping
        // every primary request to a few bytes would stall a large file.
        if state.links.len() > 1 && state.remaining() >= MIB / 4 {
            Some(
                current
                    .unwrap_or(u64::MAX)
                    .min(state.remaining().min(4 * MIB)),
            )
        } else {
            current
        }
    }

    pub(crate) async fn request(
        &self,
        fallback: &Client,
        url: &str,
        tag: &str,
        span: Span,
        total: u64,
    ) -> reqwest::Result<Response> {
        let request = |client: &Client| {
            client
                .get(url)
                .header(RANGE, format!("bytes={}-{}", span.start, span.end))
                .header(IF_RANGE, tag)
        };
        if self.state().proxy.is_none() {
            return request(fallback).send().await;
        }
        let selected = Url::parse(url).ok().and_then(|target| {
            let route = self.state().select(&target, span.length())?;
            Some((target, route))
        });
        if let Some((target, route)) = selected {
            let client = route.client.get_or_init(|| {
                client::range_client(route.local, route.device.as_deref(), route.version)
            });
            let start = Instant::now();
            let result = if let Some(client) = client {
                let send = request(client).version(route.version).send();
                tokio::time::timeout(Duration::from_secs(3), send)
                    .await
                    .ok()
                    .and_then(Result::ok)
            } else {
                None
            };
            let valid = result.as_ref().is_some_and(|resp| {
                resp.version() == route.version
                    && resp.url().as_str() == url
                    && probe::check_range(resp, span.start, span.end, total, Some(tag)).is_ok()
            });
            for link in &mut self.state().links {
                link.record(&target, &route, valid.then(|| start.elapsed()));
            }
            if let Some(resp) = result {
                if valid {
                    self.record(&resp, Some(&route));
                    return Ok(resp);
                }
                // Leave server backoff, expired links and representation
                // changes to the existing range validator and retry logic.
                if resp.status().is_client_error() || resp.status().is_server_error() {
                    return Ok(resp);
                }
            }
        }
        let resp = request(fallback).send().await?;
        self.record(&resp, None);
        Ok(resp)
    }

    fn record(&self, resp: &Response, route: Option<&Route>) {
        let local = resp
            .extensions()
            .get::<HttpInfo>()
            .map(|i| i.local_addr().ip())
            .or_else(|| route.map(|r| r.local));
        let mut text = format!("{:?}", resp.version());
        if let Some(ip) = local {
            text.push_str(if ip.is_ipv4() { " · IPv4" } else { " · IPv6" });
            if !ip.is_unspecified() {
                text.push_str(&format!(" · {ip}"));
            }
        }
        if route.is_none() {
            text.push_str(" · default client");
        }
        let mut state = self.state();
        if state.proxy.is_some() {
            state.last = text;
        }
    }
}

#[cfg(test)]
mod tests;
