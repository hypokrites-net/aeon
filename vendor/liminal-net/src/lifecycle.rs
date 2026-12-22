//! The lifecycle (NETWORK.md §4.3): nothing runs unless used, and a node secures its data before its process ends.

use std::time::Duration;
use tokio::time::Instant;

/// The node's end budget (NETWORK.md, decision 107).
pub(crate) const DRAIN: Duration = Duration::from_secs(5);
/// How long an ended node may still take to tell a peer that does not read that it has left.
pub(crate) const FAREWELL: Duration = Duration::from_millis(250);

/// A node's and its axon's times.
#[derive(Debug, Clone)]
pub struct Timing {
    /// How long a new node waits for its first synapse before it ends (host.py's START_SECONDS).
    pub start_wait: Duration,
    /// How long a node waits after its last synapse before it secures its data and ends (decision 27).
    pub grace: Duration,
    /// How long a connection has for the handshake (host.py's HELLO_SECONDS).
    pub hello_wait: Duration,
    /// How long an axon keeps a synapse with no request and no link (LIMINAL_QUIET_SECONDS, decision 13).
    pub quiet: Duration,
    /// How long an axon waits for a node it started, or one securing its data, to answer.
    pub reach_wait: Duration,
    /// State signals are coalesced to one per this interval (decision 20).
    pub coalesce: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            start_wait: Duration::from_secs(30),
            grace: Duration::from_secs(10),
            hello_wait: Duration::from_secs(5),
            quiet: Duration::from_secs(120),
            reach_wait: Duration::from_secs(30),
            coalesce: Duration::from_millis(250),
        }
    }
}

impl Timing {
    /// The defaults, with LIMINAL_QUIET_SECONDS read as today's clients read it.
    pub fn from_env() -> Timing {
        let mut timing = Timing::default();
        let quiet = std::env::var("LIMINAL_QUIET_SECONDS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|q| q.is_finite() && (0.0..=crate::functions::MAX_SECONDS).contains(q));
        if let Some(quiet) = quiet {
            timing.quiet = Duration::from_secs_f64(quiet);
        }
        timing
    }
}

/// Where a node is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Running,
    /// Draining earlier work and securing data. New work is refused (decision 83).
    Securing,
    Ended,
}

/// Published together so a successful admission and a stop have a definite order.
pub(crate) struct Lifecycle {
    pub stage: Stage,
    /// The node's address is held: from the bind in `serve` until it is given up, after `Ended`.
    pub bound: bool,
    pub synapses: usize,
    /// The grace begins on the actual last detach, even if the serving
    /// task misses a quick attach/detach pair between two polls.
    pub quiet_since: Option<Instant>,
    pub reason: Option<String>,
    pub drain_by: Option<Instant>,
}

impl Lifecycle {
    pub fn new() -> Self {
        Self {
            stage: Stage::Running,
            bound: false,
            synapses: 0,
            quiet_since: None,
            reason: None,
            drain_by: None,
        }
    }

    pub fn admit(&mut self) -> bool {
        if self.stage != Stage::Running {
            return false;
        }
        self.synapses += 1;
        true
    }

    pub fn detach(&mut self) {
        self.synapses -= 1;
        if self.synapses == 0 {
            self.quiet_since = Some(Instant::now());
        }
    }

    pub fn idle_deadline(&self, first_by: Instant, grace: Duration) -> Option<Instant> {
        (self.synapses == 0).then(|| self.quiet_since.map_or(first_by, |since| since + grace))
    }

    pub fn overdue(&self) -> bool {
        self.drain_by.is_some_and(|end| Instant::now() >= end)
    }

    pub fn stop(&mut self, reason: String) -> bool {
        if self.stage != Stage::Running {
            return false;
        }
        self.stage = Stage::Securing;
        self.reason = Some(reason);
        self.drain_by = Some(Instant::now() + DRAIN);
        true
    }
}

/// Seconds, as the reasons say them: `10 s`, `0.2 s`.
pub(crate) fn seconds(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s.fract() == 0.0 {
        format!("{s:.0} s")
    } else {
        format!("{s} s")
    }
}
