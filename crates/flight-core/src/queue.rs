use crate::{contract::FlightConfig, run::RunKey};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Run,
    Wait,
    Busy,
    AlreadyWaiting,
}
#[derive(Debug)]
pub struct Waiting {
    pub key: RunKey,
    pub flight: String,
    pub since: u64,
}
#[derive(Default)]
pub struct WaitQueue {
    waiting: VecDeque<Waiting>,
}
impl WaitQueue {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn admit(
        &mut self,
        flight: &FlightConfig,
        key: RunKey,
        now: u64,
        running: bool,
        started_today: u32,
    ) -> Admit {
        if self.waiting.iter().any(|item| item.key == key) {
            return Admit::AlreadyWaiting;
        }
        let waiting = self
            .waiting
            .iter()
            .filter(|item| item.flight == flight.name)
            .count();
        if u64::from(started_today).saturating_add(waiting as u64)
            >= u64::from(flight.limits.per_day)
        {
            return Admit::Busy;
        }
        if !running && self.waiting.is_empty() {
            return Admit::Run;
        }
        if waiting as u64 >= u64::from(flight.limits.queue) {
            return Admit::Busy;
        }
        self.waiting.push_back(Waiting {
            key,
            flight: flight.name.clone(),
            since: now,
        });
        Admit::Wait
    }
    pub fn next(&mut self, flights: &[FlightConfig], now: u64) -> (Vec<Waiting>, Option<Waiting>) {
        let mut expired = Vec::new();
        let mut remaining = VecDeque::new();
        while let Some(item) = self.waiting.pop_front() {
            let live = flights.iter().find(|flight| flight.name == item.flight);
            if live.is_none_or(|flight| {
                now.saturating_sub(item.since) > u64::from(flight.limits.wait_minutes) * 60
            }) {
                expired.push(item);
            } else {
                remaining.push_back(item);
            }
        }
        self.waiting = remaining;
        (expired, self.waiting.pop_front())
    }
    pub fn len(&self) -> usize {
        self.waiting.len()
    }
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }
}
