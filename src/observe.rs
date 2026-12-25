// SPDX-License-Identifier: BSD-3-Clause
//! The OS event collector that feeds `classify()`. Events come first:
//! system-wide ETW on Windows (Kernel-Process, TCPIP, DNS-Client), the
//! netlink proc connector on Linux. Without the privilege for those, the
//! 2 s process scan (Toolhelp or /proc) is the source, and the view says so.
//! One full sweep at start-up covers processes already running; lost events
//! trigger another sweep.
use crate::{Event, Instance, Observations, Observed, Snapshot};
use std::{
    collections::BTreeSet,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
};

pub mod admin;
pub mod helper;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
pub mod netlink;
pub mod place;

/// Seconds between scans when events are off.
pub const SCAN_SECS: u64 = 2;
/// Events drained per tick; more waits for the next tick.
const MAX_DRAIN: usize = 1 << 16;

/// What the scan-mode status names as missing.
#[cfg(windows)]
pub const NEEDS: &str = "admin";
#[cfg(not(windows))]
pub const NEEDS: &str = "root or CAP_NET_ADMIN";

/// A running OS event source.
pub struct Feed {
    /// Shown in the status line, e.g. "ETW".
    pub name: &'static str,
    /// Start events already carry the command line, cwd and title read
    /// when the event arrived.
    pub events: Receiver<Event>,
    /// Set by the source when events were lost (queue full, buffer lost).
    pub lost: Arc<AtomicBool>,
    /// Stops the OS session when dropped.
    pub guard: Option<Box<dyn Send>>,
    /// The bytes it counts by process beside its events, where it does.
    pub reads: Option<admin::Reads>,
}

/// Open this platform's event source; an error means scan mode.
pub fn open() -> io::Result<Feed> {
    #[cfg(windows)]
    return crate::run::deep::system_events();
    #[cfg(target_os = "linux")]
    return linux::open();
    #[cfg(not(any(windows, target_os = "linux")))]
    Err(io::ErrorKind::Unsupported.into())
}

/// Observations kept from events and sweeps, and what they recognised.
pub struct Collector {
    feed: Option<Feed>,
    /// Why there is none.
    off: String,
    observations: Observations,
    sweep: bool,
    dropped: bool,
    reported: BTreeSet<u32>,
    fresh: Vec<Instance>,
    exited: Vec<u32>,
}

impl Collector {
    /// Events when `feed` opened, else scanning. The first tick sweeps.
    pub fn new(feed: io::Result<Feed>, needs: &'static str) -> Self {
        Self {
            feed: feed.ok(),
            off: format!("needs {needs}"),
            observations: Observations::default(),
            sweep: true,
            dropped: false,
            reported: BTreeSet::new(),
            fresh: Vec::new(),
            exited: Vec::new(),
        }
    }

    pub fn start() -> Self {
        Self::new(open(), NEEDS)
    }

    /// End the feed, which stops its OS session: scanning from here on.
    pub fn close(&mut self, why: String) {
        self.feed = None;
        self.off = why;
    }

    /// Events again. A sweep finds what started while there were none.
    pub fn resume(&mut self, feed: Feed) {
        self.feed = Some(feed);
        self.sweep = true;
    }

    /// Whether events come in.
    pub fn listening(&self) -> bool {
        self.feed.is_some()
    }

    /// What the feed counts beside its events.
    pub fn reads(&self) -> Option<&admin::Reads> {
        self.feed.as_ref()?.reads.as_ref()
    }

    /// The line shown where "Process sample unavailable" goes.
    pub fn status(&self) -> String {
        match &self.feed {
            _ if self.dropped => "Events dropped: rescanning".into(),
            Some(feed) => format!("Events on ({})", feed.name),
            None => format!("Events off ({}): scanning every {SCAN_SECS}s", self.off),
        }
    }

    /// Apply one event. A start (or a connect that completes the evidence)
    /// is classified at once, so a process that already left is still
    /// recorded.
    pub fn apply(&mut self, event: Event) {
        let pid = match &event {
            Event::Start(Some(p)) => Some(p.pid),
            Event::Connect { pid, .. } => Some(*pid),
            Event::Start(None) => None,
            Event::Exit(pid) => {
                if self.reported.remove(pid) {
                    self.exited.push(*pid);
                }
                None
            }
        };
        self.observations.apply(event);
        if let Some(pid) = pid {
            self.discover(pid);
        }
    }

    /// Report `pid`'s instance the first time it is recognised.
    fn discover(&mut self, pid: u32) {
        if !self.reported.contains(&pid)
            && let Some(found) = self.observations.outermost(pid)
        {
            self.reported.insert(pid);
            self.fresh.push(found);
        }
    }

    /// Drain events; sweep `snapshot` at start-up, after lost events, and
    /// on every tick in scan mode. Returns instances first seen since the
    /// last tick.
    pub fn tick(&mut self, snapshot: Option<&Snapshot>) -> Vec<Instance> {
        self.dropped = false;
        let mut events = Vec::new();
        if let Some(feed) = &self.feed {
            let mut closed = false;
            while events.len() < MAX_DRAIN {
                match feed.events.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
            if feed.lost.swap(false, Ordering::AcqRel) {
                self.dropped = true;
                self.sweep = true;
            }
            if closed {
                self.off = format!("{} ended", feed.name);
                self.feed = None;
            }
        }
        for event in events {
            self.apply(event);
        }
        if (self.feed.is_none() || self.sweep)
            && let Some(snapshot) = snapshot
        {
            self.sweep_from(snapshot);
            self.sweep = false;
        }
        std::mem::take(&mut self.fresh)
    }

    /// Reported pids that exited since the last call.
    pub fn take_exits(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.exited)
    }

    /// The working directory a pid started in, if seen.
    pub fn cwd(&self, pid: u32) -> Option<String> {
        self.observations.known(pid)?.cwd.clone()
    }

    /// Instances of the processes alive now.
    pub fn instances(&self) -> Vec<Instance> {
        self.observations.instances()
    }

    fn sweep_from(&mut self, snapshot: &Snapshot) {
        for pid in self.observations.pids() {
            if !snapshot.processes.contains_key(&pid) {
                self.apply(Event::Exit(pid));
            }
        }
        // Every process first, then what each one is: a child can have a
        // lower pid than the `aeon run` that started it.
        let mut changed = Vec::new();
        for (&pid, p) in &snapshot.processes {
            let Some(c) = &p.command else { continue };
            let seen = Observed {
                pid,
                parent: p.parent,
                image: c.image.clone(),
                argv: c.argv.clone(),
                cwd: c.cwd.clone(),
                title: c.title.clone(),
            };
            if self.observations.known(pid) != Some(&seen) {
                self.observations.apply(Event::Start(Some(seen)));
                changed.push(pid);
            }
        }
        for pid in changed {
            self.discover(pid);
        }
        for (&pid, p) in &snapshot.processes {
            for s in p.sockets.iter().flatten() {
                if let Some(remote) = s.remote {
                    self.apply(Event::Connect {
                        pid,
                        remote: remote.to_string(),
                    });
                }
            }
        }
    }
}

/// Write what the collector saw since the last tick to the instance store
/// and the registry: new instances, then exits.
pub fn store(
    collector: &mut Collector,
    found: &[Instance],
    store: &mut crate::instances::Store,
    at: &str,
) -> io::Result<()> {
    for i in found {
        store.record(i, collector.cwd(i.pid).as_deref(), at)?;
    }
    for pid in collector.take_exits() {
        store.exit(pid)?;
    }
    Ok(())
}

/// Record instances in the registry. An agent not yet in it enters as
/// discovered, with the host its classification gives; when that gives
/// none, it is skipped (never guessed).
pub fn record(book: &mut crate::agents::registry::Book, found: &[Instance]) -> io::Result<bool> {
    let mut changed = false;
    for i in found {
        let Some((name, host)) = book
            .agents
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&i.agent))
            .map(|(k, e)| (k.clone(), e.host.clone()))
            .or_else(|| {
                let host = crate::instances::host_of(i)?;
                crate::agents::registry::valid_name(&i.agent).ok()?;
                (i.agent != "?").then(|| (i.agent.clone(), host.to_owned()))
            })
        else {
            continue;
        };
        let evidence = format!(
            "pid {}{}",
            i.pid,
            i.task
                .as_deref()
                .map(|t| format!(" task {t}"))
                .unwrap_or_default()
        );
        book.observe(
            &name,
            &host,
            i.model.as_deref(),
            i.effort.as_deref(),
            &evidence,
        )?;
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests;
