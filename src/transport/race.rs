use super::{Arc, Client, Duration, Instant, IpAddr, Url, Version};
use std::{
    collections::VecDeque,
    net::{Ipv4Addr, Ipv6Addr},
    sync::OnceLock,
};
use url::{Host, Origin};

pub(super) struct Route {
    pub local: IpAddr,
    pub device: Option<String>,
    pub version: Version,
    pub client: OnceLock<Option<Client>>,
}

impl Route {
    fn supports(&self, target: &Url) -> bool {
        if self.version != Version::HTTP_11 && target.scheme() != "https" {
            return false;
        }
        match target.host() {
            Some(Host::Ipv4(_)) => self.local.is_ipv4(),
            Some(Host::Ipv6(_)) => self.local.is_ipv6(),
            Some(Host::Domain(_)) => true,
            None => false,
        }
    }
}

pub(super) struct Link {
    routes: Vec<Arc<Route>>,
    races: VecDeque<Race>,
}

// Keep only the origin, never a signed URL. Different ISPs can have
// different winners for the same server.
struct Race {
    origin: Origin,
    start: Instant,
    scores: Vec<Score>,
}

#[derive(Clone, Copy)]
enum Score {
    Untested,
    Pending,
    Valid(Duration),
    Failed,
}

impl Link {
    pub fn new(selected: Option<(IpAddr, &str)>, protocols: bool) -> Self {
        let mut routes = Vec::new();
        let mut add = |local, version| {
            routes.push(Arc::new(Route {
                local,
                device: selected.map(|(_, name)| name.to_owned()),
                version,
                client: OnceLock::new(),
            }));
        };
        let v4 = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        let v6 = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
        // Vary both protocol and family even if only two lanes are available.
        for (first, second) in [(v4, v6), (v6, v4)] {
            let fixed = selected.map(|(ip, _)| ip);
            add(fixed.unwrap_or(first), Version::HTTP_11);
            if protocols {
                add(fixed.unwrap_or(second), Version::HTTP_2);
                #[cfg(feature = "http3")]
                add(fixed.unwrap_or(first), Version::HTTP_3);
            }
            if fixed.is_some() {
                break;
            }
        }
        Self {
            routes,
            races: VecDeque::new(),
        }
    }

    pub fn select(&mut self, target: &Url) -> Option<Arc<Route>> {
        let origin = target.origin();
        while self
            .races
            .front()
            .is_some_and(|r| r.start.elapsed() > Duration::from_secs(300))
        {
            self.races.pop_front();
        }
        let index = self
            .races
            .iter()
            .position(|r| r.origin == origin)
            .unwrap_or_else(|| {
                if self.races.len() == 128 {
                    self.races.pop_front();
                }
                self.races.push_back(Race {
                    origin,
                    start: Instant::now(),
                    scores: self
                        .routes
                        .iter()
                        .map(|route| {
                            if route.supports(target) {
                                Score::Untested
                            } else {
                                Score::Failed
                            }
                        })
                        .collect(),
                });
                self.races.len() - 1
            });
        let race = &mut self.races[index];
        // Dispatch one distinct admitted range per candidate, then use the
        // fastest validated headers. Extra concurrent lanes prefer HTTP/1.1
        // while replies are outstanding. A cancelled trial never blocks work.
        let (index, score) = race
            .scores
            .iter_mut()
            .enumerate()
            .filter(|(_, s)| !matches!(s, Score::Failed))
            .min_by_key(|(_, s)| match s {
                Score::Untested => (0, Duration::ZERO),
                Score::Valid(time) => (1, *time),
                _ => (2, Duration::ZERO),
            })?;
        if matches!(score, Score::Untested) {
            *score = Score::Pending;
        }
        Some(self.routes[index].clone())
    }

    pub fn record(&mut self, target: &Url, route: &Arc<Route>, elapsed: Option<Duration>) {
        let Some(index) = self.routes.iter().position(|r| Arc::ptr_eq(r, route)) else {
            return;
        };
        let origin = target.origin();
        if let Some(race) = self.races.iter_mut().find(|r| r.origin == origin) {
            race.scores[index] = elapsed.map_or(Score::Failed, Score::Valid);
        }
    }
}
