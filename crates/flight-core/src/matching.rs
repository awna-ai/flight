use crate::contract::{Config, FlightConfig, RequestPost};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
/// A request and the checked author information from its room.
#[derive(Debug, Clone, Copy)]
pub struct Incoming<'a> {
    pub room: &'a str,
    pub network: Option<&'a str>,
    pub author_host: &'a str,
    pub author: &'a str,
    pub fingerprint: Option<&'a str>,
    pub request: &'a RequestPost,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision<'a> {
    /// Run the flight at this index in file order.
    Run {
        index: usize,
        flight: &'a FlightConfig,
    },
    /// Answer without a reason, subject to the limiter.
    NotTaken,
    /// Stay silent.
    Ignore,
}
/// Choose the first permitted flight, or the appropriate silent or opaque refusal.
pub fn decide<'a>(config: &'a Config, incoming: &Incoming<'_>) -> Decision<'a> {
    if incoming.network.is_some()
        || !config.room.iter().any(|r| r.id == incoming.room)
        || incoming.request.to != config.member
    {
        return Decision::Ignore;
    }
    if incoming.request.validate().is_err() {
        return Decision::NotTaken;
    }
    for (index, flight) in config.flight.iter().enumerate() {
        if flight.matches.action == incoming.request.action
            && flight.matches.room == incoming.room
            && flight.matches.from.iter().any(|r| {
                r.host == incoming.author_host
                    && r.name == incoming.author
                    && r.fingerprint
                        .as_deref()
                        .is_none_or(|f| incoming.fingerprint == Some(f))
            })
            && flight
                .repos
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&incoming.request.params.repo))
        {
            return Decision::Run { index, flight };
        }
    }
    Decision::NotTaken
}
pub const NOT_TAKEN_INTERVAL: Duration = Duration::from_secs(60);
pub const NOT_TAKEN_TRACKED_MAX: usize = 1024;
#[derive(Debug, Default)]
pub struct NotTakenLimiter {
    entries: HashMap<(String, String), Instant>,
}
impl NotTakenLimiter {
    pub fn new() -> Self {
        Self::default()
    }
    /// Record a permitted refusal, retaining at most the bounded number of requesters.
    pub fn allow(&mut self, host: &str, author: &str, now: Instant) -> bool {
        let key = (host.to_owned(), author.to_owned());
        if let Some(last) = self.entries.get_mut(&key) {
            if now.saturating_duration_since(*last) < NOT_TAKEN_INTERVAL {
                return false;
            }
            *last = now;
            return true;
        }
        if self.entries.len() >= NOT_TAKEN_TRACKED_MAX {
            self.entries
                .retain(|_, last| now.saturating_duration_since(*last) < NOT_TAKEN_INTERVAL);
            if self.entries.len() >= NOT_TAKEN_TRACKED_MAX {
                return false;
            }
        }
        self.entries.insert(key, now);
        true
    }
}
