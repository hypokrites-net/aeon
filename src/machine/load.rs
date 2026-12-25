// SPDX-License-Identifier: BSD-3-Clause
//! From two readings of the system's counters to what went on between them,
//! for the computer, for each agent's process tree and for all other programs.
use super::lineage::{Lineage, Seen, Trees};
use super::work::{Role, Tool};
use super::{Kind, rules, rules::Key};
use crate::{CpuTicks, HostSample, Lifetime, Pid, ProcessSample, Reducer};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// What could not be read, and why.
pub type Missing = BTreeMap<&'static str, String>;

/// The counters at one moment, as the system keeps them.
#[derive(Clone, Debug, Default)]
pub struct Sample {
    /// A clock that never goes back.
    pub at: Duration,
    pub wall: DateTime<Utc>,
    pub host: HostSample,
    /// Threads that wait for a core, of all programs.
    pub waiting: Option<u64>,
    /// Microseconds in which some work waited: processor, memory, disk.
    pub pressure: [Option<u64>; 3],
    pub memory: MemoryNow,
    pub disks: Vec<DiskCount>,
    pub adapters: Vec<AdapterCount>,
    /// TCP segments sent, and those of them sent again.
    pub segments: Option<(u64, u64)>,
    /// The unit of the processes' times, in a second.
    pub hz: u64,
    pub programs: BTreeMap<Pid, Program>,
    /// Lists of processes that others made since the last sample.
    pub between: Vec<Seen>,
    /// Agents by the process their tree begins with.
    pub agents: BTreeMap<Pid, String>,
    pub missing: Missing,
}

impl Sample {
    /// Say why something shows as "-".
    pub fn miss(&mut self, what: &'static str, why: impl std::fmt::Display) {
        self.missing.insert(what, why.to_string());
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryNow {
    pub used: Option<u64>,
    pub total: Option<u64>,
    pub promised: Option<u64>,
    pub limit: Option<u64>,
    /// How near the end is, 0 to 1: the promised part of the limit, or
    /// memory and swap in use where the system promises without a limit.
    pub fill: Option<f64>,
    /// Bytes since the start of the system.
    pub paged_out: Option<u64>,
    pub paged_in: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct DiskCount {
    pub name: String,
    pub solid: Option<bool>,
    /// The time it was busy.
    pub busy: Option<Duration>,
    /// All requests' times together: from asked to answered.
    pub waited: Duration,
    pub requests: u64,
    pub read: u64,
    pub written: u64,
}

#[derive(Clone, Debug, Default)]
pub struct AdapterCount {
    pub name: String,
    pub up: bool,
    /// Bits a second.
    pub speed: Option<f64>,
    pub received: u64,
    pub sent: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub parent: Option<Pid>,
    pub start: u64,
    pub cpu: Option<CpuTicks>,
    pub memory: Option<u64>,
    pub promised: Option<u64>,
    /// Bytes read and written.
    pub moved: Option<(u64, u64)>,
    pub waiting: Option<u64>,
    pub role: Role,
}

/// What went on between two readings. None is "-": it can't be read.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Load {
    /// How long the time was, in seconds.
    pub seconds: f64,
    pub cores: u32,
    /// The part of all cores that was busy, 0 to 1.
    pub processor: Option<f64>,
    /// Threads that wanted to run and had no core, at the second reading.
    pub waiting: Option<u64>,
    pub pressure: Pressure,
    pub memory: Memory,
    pub disks: Vec<Disk>,
    pub adapters: Vec<Adapter>,
    /// TCP segments sent, and sent again.
    #[serde(skip)]
    pub segments: Option<(f64, f64)>,
    /// One for each process tree of an agent.
    pub trees: Vec<Tree>,
    pub agents: Use,
    /// All programs that are no agents, together.
    pub others: Use,
    /// Whether an agent worked, or something it started.
    pub working: bool,
    /// The heaviest work that ran.
    pub kind: Option<Kind>,
    pub builds: u32,
    /// Which resource held the work up, by the rules.
    pub short: Mark,
}

impl Load {
    /// The trees at work.
    pub fn at_work(&self) -> impl Iterator<Item = &Tree> {
        self.trees.iter().filter(|t| t.working)
    }
}

/// None: it can't be read, or no agent worked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Mark {
    pub processor: Option<bool>,
    pub memory: Option<bool>,
    pub disk: Option<bool>,
    pub network: Option<bool>,
}

/// The part of the time in which some work waited; Linux only.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Pressure {
    pub processor: Option<f64>,
    pub memory: Option<f64>,
    pub disk: Option<f64>,
}

/// Bytes, and bytes a second.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Memory {
    pub used: Option<u64>,
    pub total: Option<u64>,
    pub promised: Option<u64>,
    pub limit: Option<u64>,
    pub fill: Option<f64>,
    pub paged_out: Option<f64>,
    pub paged_in: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Disk {
    pub name: String,
    /// Solid state, or spinning; None: the system does not tell.
    pub solid: Option<bool>,
    /// The part of the time in which it had something to do.
    pub busy: Option<f64>,
    /// Requests under way, on average.
    pub queue: Option<f64>,
    /// From asked to answered, on average. None: nothing was asked.
    pub wait_ms: Option<f64>,
    /// Bytes a second.
    pub read: Option<f64>,
    pub written: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Adapter {
    pub name: String,
    pub up: bool,
    /// Bits a second.
    pub speed: Option<f64>,
    /// Bytes a second.
    pub received: Option<f64>,
    pub sent: Option<f64>,
}

/// The process tree of one agent. Its network bytes can't be read without
/// administrator rights.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Tree {
    pub agent: String,
    /// The process it begins with.
    pub pid: Pid,
    pub processes: usize,
    pub working: bool,
    pub kind: Option<Kind>,
    pub builds: u32,
    #[serde(flatten)]
    pub used: Use,
}

/// What programs took together. `memory` counts what they share twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Use {
    /// Of one core: 2.5 is two and a half.
    pub cores: Option<f64>,
    pub memory: Option<u64>,
    pub promised: Option<u64>,
    /// Bytes a second.
    pub read: Option<f64>,
    pub written: Option<f64>,
    pub waiting: Option<u64>,
}

fn plus<T: std::ops::AddAssign>(sum: &mut Option<T>, more: Option<T>) {
    match (sum, more) {
        (Some(sum), Some(more)) => *sum += more,
        (sum @ None, more) => *sum = more,
        (Some(_), None) => {}
    }
}

impl Use {
    fn add(&mut self, more: &Self) {
        plus(&mut self.cores, more.cores);
        plus(&mut self.memory, more.memory);
        plus(&mut self.promised, more.promised);
        plus(&mut self.read, more.read);
        plus(&mut self.written, more.written);
        plus(&mut self.waiting, more.waiting);
    }

    /// Bytes a second, read and written.
    pub fn disk(&self) -> Option<f64> {
        Some(self.read? + self.written?)
    }
}

/// The process a tree began with.
#[derive(Clone, Default)]
struct First {
    role: Role,
    agent: String,
    /// A benchmark of Aeon's started it.
    bench: bool,
}

/// Turns consecutive samples into loads.
#[derive(Default)]
pub struct Meter {
    last: Option<Sample>,
    /// Whose tree each process is in.
    owners: Reducer,
    lineage: Lineage,
    /// When each tree last showed that it works.
    active: BTreeMap<Lifetime, Duration>,
    /// What each tree began with, also when that process has ended.
    roots: BTreeMap<Lifetime, First>,
}

/// A counter's growth; None when it was set back.
fn grown(old: u64, new: u64) -> Option<f64> {
    new.checked_sub(old).map(|n| n as f64)
}

impl Meter {
    /// None for the first sample, and when the last one is longer ago than
    /// `most`: the computer slept, or this program stood still.
    pub fn read(&mut self, sample: Sample, most: Duration) -> Option<Load> {
        let trees = self.trees(&sample, most);
        let last = self.last.replace(sample);
        let new = self.last.as_ref()?;
        let old = last?;
        let time = new.at.checked_sub(old.at).filter(|t| !t.is_zero());
        let time = time.filter(|t| *t <= most)?;
        let mut load = between(&old, new, time);
        self.assign(&mut load, trees, &old, time);
        Some(load)
    }

    #[cfg(test)]
    pub fn owns(&self, pid: Pid) -> bool {
        self.lineage.owns(pid)
    }

    fn trees(&mut self, sample: &Sample, most: Duration) -> Trees {
        let processes = sample.programs.iter().map(|(&pid, p)| {
            let known = ProcessSample {
                parent: p.parent,
                start: p.start,
                entry: p.role.entry,
                ..Default::default()
            };
            (pid, known)
        });
        let frame = self.owners.reduce(crate::Snapshot {
            monotonic: sample.at,
            processes: processes.collect(),
            ..Default::default()
        });
        let pids = |t: crate::Tree| t.members.iter().map(|m| m.pid).collect();
        let trees = frame.trees.into_iter();
        let mut trees = trees.map(|(root, (_, tree))| (root, pids(tree))).collect();
        let (programs, between) = (&sample.programs, &sample.between);
        self.lineage
            .complete(&mut trees, programs, between, sample.at, most);
        trees
    }

    fn assign(&mut self, load: &mut Load, trees: Trees, old: &Sample, time: Duration) {
        let Some(new) = &self.last else { return };
        let programs = &new.programs;
        let mut rest: BTreeSet<Pid> = programs.keys().copied().collect();
        let mut active = BTreeMap::new();
        let mut roots = BTreeMap::new();
        for (root, members) in trees {
            let mut used = Use::default();
            for pid in &members {
                rest.remove(pid);
                used.add(&taken(old, new, *pid, time));
            }
            let (tools, builds) = tools(programs, &members);
            let first = programs.get(&root.pid).filter(|p| p.start == root.start);
            let first = first.map(|p| {
                let name = new.agents.get(&root.pid);
                First {
                    role: p.role,
                    agent: name.cloned().unwrap_or_default(),
                    bench: benched(programs, root.pid),
                }
            });
            let first = first.or_else(|| self.roots.remove(&root));
            let first = first.unwrap_or_default();
            roots.insert(root, first.clone());
            let awake = used.cores.is_some_and(|c| c >= rules::limit(Key::Active))
                || used.waiting.is_some_and(|n| n > 0);
            // A window that draws itself is no agent at work.
            let awake = awake && (!first.role.window || !tools.is_empty());
            let since = match awake {
                true => Some(new.at),
                false => self.active.get(&root).copied(),
            };
            let quiet = Duration::from_secs_f64(rules::limit(Key::Quiet));
            let since = since.filter(|t| new.at.saturating_sub(*t) <= quiet);
            if let Some(since) = since {
                active.insert(root, since);
            }
            let working = since.is_some();
            let kind = match first.bench {
                true => Kind::Benchmark,
                false => heaviest(tools.into_iter().map(Kind::from)).unwrap_or(Kind::Chat),
            };
            load.trees.push(Tree {
                agent: first.agent,
                pid: root.pid,
                processes: members.len(),
                working,
                kind: working.then_some(kind),
                builds: if working { builds } else { 0 },
                used,
            });
            load.agents.add(&used);
        }
        self.active = active;
        self.roots = roots;
        for pid in rest {
            load.others.add(&taken(old, new, pid, time));
        }
        // Linux tells a program's bytes for the user's own only.
        if load.others.read.is_none() && load.others.written.is_none() {
            let sum = |of: fn(&Disk) -> Option<f64>| {
                load.disks.iter().filter_map(of).reduce(|a, b| a + b)
            };
            let less =
                |all: Option<f64>, own: Option<f64>| Some((all? - own.unwrap_or(0.)).max(0.));
            let (read, written) = (sum(|d| d.read), sum(|d| d.written));
            load.others.read = less(read, load.agents.read);
            load.others.written = less(written, load.agents.written);
        }
        load.working = load.trees.iter().any(|t| t.working);
        load.kind = heaviest(load.trees.iter().filter_map(|t| t.kind));
        load.builds = load.trees.iter().map(|t| t.builds).sum();
        load.short = Mark::of(load);
    }
}

fn heaviest(kinds: impl Iterator<Item = Kind>) -> Option<Kind> {
    kinds.min()
}

/// What the computer as a whole did.
fn between(old: &Sample, new: &Sample, time: Duration) -> Load {
    let seconds = time.as_secs_f64();
    let rate = |old: u64, new: u64| grown(old, new).map(|n| n / seconds);
    let pair = |old: Option<u64>, new: Option<u64>| rate(old?, new?);
    // Microseconds of a second.
    let waited = |i: usize| {
        let part = pair(old.pressure[i], new.pressure[i]);
        part.map(|p| (p / 1e6).min(1.))
    };
    let disks = new.disks.iter().map(|d| {
        let before = old.disks.iter().find(|o| o.name == d.name);
        disk(before, d, seconds)
    });
    let adapters = new.adapters.iter().map(|a| {
        let before = old.adapters.iter().find(|o| o.name == a.name);
        Adapter {
            name: a.name.clone(),
            up: a.up,
            speed: a.speed,
            received: before.and_then(|o| rate(o.received, a.received)),
            sent: before.and_then(|o| rate(o.sent, a.sent)),
        }
    });
    let segments = old.segments.zip(new.segments);
    Load {
        seconds,
        cores: new.host.logical_cpus,
        processor: crate::busy(old.host, new.host),
        waiting: new.waiting,
        pressure: Pressure {
            processor: waited(0),
            memory: waited(1),
            disk: waited(2),
        },
        memory: Memory {
            used: new.memory.used,
            total: new.memory.total,
            promised: new.memory.promised,
            limit: new.memory.limit,
            fill: new.memory.fill,
            paged_out: pair(old.memory.paged_out, new.memory.paged_out),
            paged_in: pair(old.memory.paged_in, new.memory.paged_in),
        },
        disks: disks.collect(),
        adapters: adapters.collect(),
        segments: segments.and_then(|(o, n)| Some((grown(o.0, n.0)?, grown(o.1, n.1)?))),
        ..Default::default()
    }
}

fn disk(old: Option<&DiskCount>, new: &DiskCount, seconds: f64) -> Disk {
    let mut disk = Disk {
        name: new.name.clone(),
        solid: new.solid,
        ..Default::default()
    };
    let Some(old) = old else { return disk };
    let spent = |old: Duration, new: Duration| new.checked_sub(old).map(|t| t.as_secs_f64());
    let busy = old.busy.zip(new.busy).and_then(|(o, n)| spent(o, n));
    let busy = busy.map(|b| (b / seconds).min(1.));
    let waited = spent(old.waited, new.waited);
    let requests = grown(old.requests, new.requests);
    disk.busy = busy;
    disk.queue = waited.map(|w| w / seconds);
    disk.wait_ms = match (waited, requests) {
        // Busy all the while and nothing answered yet.
        (_, Some(0.)) => busy.filter(|b| *b > 0.).map(|b| b * seconds * 1e3),
        (Some(waited), Some(n)) => Some(waited * 1e3 / n),
        _ => None,
    };
    disk.read = grown(old.read, new.read).map(|n| n / seconds);
    disk.written = grown(old.written, new.written).map(|n| n / seconds);
    disk
}

/// What one process took. One that was not there before did all it did since.
fn taken(old: &Sample, new: &Sample, pid: Pid, time: Duration) -> Use {
    let Some(p) = new.programs.get(&pid) else {
        return Use::default();
    };
    let before = old.programs.get(&pid).filter(|o| o.start == p.start);
    let cpu = match before {
        Some(o) => crate::delta(o.cpu, p.cpu),
        None => crate::delta(Some(CpuTicks { user: 0, system: 0 }), p.cpu),
    };
    let seconds = time.as_secs_f64();
    let moved = match before {
        Some(o) => o.moved.zip(p.moved),
        None => p.moved.map(|m| ((0, 0), m)),
    };
    let rate = |old: u64, new: u64| grown(old, new).map(|n| n / seconds);
    Use {
        cores: cpu
            .filter(|_| new.hz > 0)
            .map(|t| t as f64 / new.hz as f64 / seconds),
        memory: p.memory,
        promised: p.promised,
        read: moved.and_then(|(o, n)| rate(o.0, n.0)),
        written: moved.and_then(|(o, n)| rate(o.1, n.1)),
        waiting: p.waiting,
    }
}

/// The chain of parents above a process, itself first.
pub(super) fn above(
    programs: &BTreeMap<Pid, Program>,
    pid: Pid,
) -> impl Iterator<Item = (Pid, &Program)> {
    let mut next = Some(pid);
    // A parent's number may have gone to a younger process.
    let mut start = u64::MAX;
    let mut left = 64;
    std::iter::from_fn(move || {
        let pid = next?;
        let p = programs
            .get(&pid)
            .filter(|p| p.start <= start && left > 0)?;
        left -= 1;
        start = p.start;
        next = p.parent.filter(|parent| *parent != pid);
        Some((pid, p))
    })
}

/// Whether a benchmark of Aeon's started it.
fn benched(programs: &BTreeMap<Pid, Program>, pid: Pid) -> bool {
    above(programs, pid).any(|(_, p)| p.role.tool == Some(Tool::Benchmark))
}

/// The tools at work in a tree, each the outermost of its own, and how many
/// of them build. A test run that is still compiling builds.
fn tools(programs: &BTreeMap<Pid, Program>, members: &[Pid]) -> (Vec<Tool>, u32) {
    let within: BTreeSet<_> = members.iter().copied().collect();
    let mut outer: BTreeMap<Pid, Tool> = BTreeMap::new();
    for &pid in members {
        let Some(own) = programs.get(&pid).and_then(|p| p.role.tool) else {
            continue;
        };
        let chain = above(programs, pid).take_while(|(pid, _)| within.contains(pid));
        let top = chain
            .filter_map(|(pid, p)| Some((pid, p.role.tool?)))
            .last();
        let (top, tool) = top.unwrap_or((pid, own));
        let is = outer.entry(top).or_insert(tool);
        if own == Tool::Build && *is == Tool::Test {
            *is = Tool::Build;
        }
    }
    let builds = outer.values().filter(|t| **t == Tool::Build).count();
    (outer.into_values().collect(), builds as u32)
}
