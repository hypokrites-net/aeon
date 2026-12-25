// SPDX-License-Identifier: BSD-3-Clause
//! Passive reduction of bounded snapshots supplied by a collector.
// `deny`, not `forbid`: `run`'s Windows and Linux hosts call the OS to hold a
// process tree, and a `forbid` cannot be relaxed for that module alone.
#![deny(unsafe_code)]

pub mod agents;
pub mod bench;
pub mod bounded;
pub mod brief;
pub mod canonical;
pub mod cause;
pub mod chain;
pub mod chat;
pub mod clock;
pub mod discover;
mod envelope;
mod files;
pub mod git;
pub mod history;
pub mod host;
pub mod identity;
pub mod install;
pub mod instances;
pub mod ledger;
pub mod linux;
pub mod live;
pub mod log;
pub mod machine;
pub mod market;
pub mod mcp;
mod names;
pub mod observe;
pub mod profile;
pub mod prompt;
pub mod protocol;
mod quiet;
mod recognition;
pub mod report;
pub mod resident;
pub mod rights;
pub mod run;
pub mod scratch;
pub mod seal;
pub mod secrets;
pub mod service;
pub mod sessions;
pub mod settings;
pub mod setup;
pub mod sign;
pub mod signals;
pub mod store;
pub mod strike;
pub mod target;
pub mod tools;
pub mod windows;
mod words;
mod zone;
pub use recognition::{
    Agent, Entry, Event, Instance, Observations, Observed, candidate, classify, desktop_app,
    from_snapshot, recognize, split_windows, task_id,
};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::Duration;

pub type Pid = u32;

/// What a command answers to words it does not take. The command line shows
/// the help of the command for it and ends with 2.
pub const WRONG_WORDS: &str = "wrong command line";

/// The error of a command line that is not one of ours. It says why.
#[derive(Debug)]
pub struct WrongWords(String);

impl std::fmt::Display for WrongWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WrongWords {}

pub fn wrong_words(why: impl std::fmt::Display) -> std::io::Error {
    let why = WrongWords(why.to_string());
    std::io::Error::new(std::io::ErrorKind::InvalidInput, why)
}

/// As [`wrong_words`], when the help says all there is to say.
pub fn wrong_line() -> std::io::Error {
    wrong_words(WRONG_WORDS)
}

/// Whether anybody still reads `to`: `head` and a pager close it early, and
/// that is no error.
pub fn print(to: &mut impl std::io::Write, text: &str) -> std::io::Result<bool> {
    match to.write_all(text.as_bytes()).and_then(|()| to.flush()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        done => done.map(|()| true),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Lifetime {
    pub boot: u128,
    pub pid: Pid,
    pub start: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocketRow {
    /// Collector-scoped identity, including namespace when applicable.
    pub id: Option<u128>,
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub state: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CpuTicks {
    pub user: u64,
    pub system: u64,
}

#[derive(Default, Debug)]
pub struct ProcessSample {
    pub parent: Option<Pid>,
    pub start: u64,
    pub entry: Option<Entry>,
    /// Cumulative counters excluding waited children.
    pub cpu: Option<CpuTicks>,
    /// The ticks of its children that ended and were waited for, where the
    /// system tells (Linux).
    pub waited: Option<u64>,
    pub resident_bytes: Option<u64>,
    pub open_resources: Option<u64>,
    /// None means inaccessible. An empty list means observed empty.
    pub sockets: Option<Vec<SocketRow>>,
    /// Visible rows are a lower bound when some links or tables were unreadable.
    pub sockets_incomplete: bool,
    /// Full command data, read only for candidate images; None if unread.
    pub command: Option<Command>,
    /// A shell's image and arguments, kept apart from `command`: they only
    /// say how an agent below it was started.
    pub shell: Option<Command>,
    /// Running or runnable now (Linux state R; Windows a thread running,
    /// ready or standby). None when the state was not read.
    pub runnable: Option<bool>,
    /// Thread count; None when not read.
    pub threads: Option<u64>,
}

/// OS-visible command data of one process. `argv` excludes argv[0].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    pub image: String,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HostSample {
    pub non_idle: Option<u64>,
    pub total: Option<u64>,
    pub logical_cpus: u32,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub boot: u128,
    pub monotonic: Duration,
    pub process_ticks_per_second: u64,
    pub host: HostSample,
    pub processes: BTreeMap<Pid, ProcessSample>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Metric<T> {
    pub value: Option<T>,
    /// Contributors out of Tree::members.len().
    pub known: usize,
}

impl Metric<u128> {
    fn add(&mut self, value: Option<u128>) {
        if let Some(n) = value {
            *self.value.get_or_insert(0) += n;
            self.known += 1;
        }
    }
}

#[derive(Debug, Default)]
pub struct Tree {
    pub members: Vec<Lifetime>,
    pub resident_bytes: Metric<u128>,
    pub open_resources: Metric<u128>,
    pub cpu_ticks: Metric<u128>,
    /// Processor time since each member began, in milliseconds, with that
    /// of its ended children where the system tells.
    pub cpu_ms: Metric<u128>,
    pub cores: Option<f64>,
    /// Fraction of host capacity, with the same coverage as cores.
    pub host_share: Option<f64>,
    pub sockets: Metric<BTreeSet<usize>>,
    /// Members running or runnable at the sample.
    pub runnable: Metric<u128>,
    /// Each member as sampled, in pid order: the process rows of the view.
    pub processes: Vec<Member>,
}

/// One process of a tree as sampled.
#[derive(Debug, Default)]
pub struct Member {
    pub id: Lifetime,
    pub parent: Option<Pid>,
    pub entry: Option<Entry>,
    /// Command data when it was read (candidate images only).
    pub command: Option<Command>,
    pub resident_bytes: Option<u64>,
    pub threads: Option<u64>,
    /// CPU ticks since the previous frame; None without continuity.
    pub cpu_ticks: Option<u128>,
    /// Fraction of host capacity over the interval.
    pub host_share: Option<f64>,
}

#[derive(Debug)]
pub struct Socket {
    pub row: SocketRow,
    pub owners: BTreeSet<Lifetime>,
    pub shared_across_roots: bool,
}

#[derive(Debug, Default)]
pub struct Frame {
    pub monotonic: Duration,
    pub trees: BTreeMap<Lifetime, (Agent, Tree)>,
    /// Frame-local indices in Tree::sockets refer here.
    pub sockets: Vec<Socket>,
}

type Owner = (Lifetime, Agent);

struct Previous {
    start: u64,
    cpu: Option<CpuTicks>,
    owner: Option<Owner>,
}

#[derive(Default)]
pub struct Reducer {
    last: Option<(u128, Duration, u64)>,
    previous: BTreeMap<Pid, Previous>,
}

impl Reducer {
    /// Resolve each parent chain once, without recursion. Disconnect cyclic
    /// edges so a recognized process in a cycle still owns its valid children.
    fn owners(&self, sample: &Snapshot) -> BTreeMap<Pid, Option<Owner>> {
        let rows = &sample.processes;
        let mut resolved = BTreeMap::new();
        for &pid in rows.keys() {
            let mut path = Vec::new();
            let mut visiting = BTreeSet::new();
            let mut cursor = pid;
            let mut cycle = None;
            while !resolved.contains_key(&cursor) {
                if !visiting.insert(cursor) {
                    cycle = Some(cursor);
                    break;
                }
                path.push(cursor);
                let row = &rows[&cursor];
                let Some(parent) = row
                    .parent
                    .filter(|p| rows.get(p).is_some_and(|r| r.start <= row.start))
                else {
                    break;
                };
                cursor = parent;
            }
            for pid in path.into_iter().rev() {
                let row = &rows[&pid];
                let prior = self
                    .previous
                    .get(&pid)
                    .filter(|p| p.start == row.start)
                    .and_then(|p| p.owner);
                let parent = row.parent.filter(|p| {
                    cycle.is_none() && rows.get(p).is_some_and(|r| r.start <= row.start)
                });
                let inherited = parent.and_then(|p| resolved[&p]);
                let id = Lifetime {
                    boot: sample.boot,
                    pid,
                    start: row.start,
                };
                let owner = match row.entry {
                    Some(Entry::Native(a))
                        if parent.is_some_and(|p| rows[&p].entry == Some(Entry::Launcher(a))) =>
                    {
                        inherited
                    }
                    Some(Entry::Native(a))
                        if parent.is_none() && prior.is_some_and(|(_, old)| old == a) =>
                    {
                        prior
                    }
                    Some(entry) => Some((id, entry.agent())),
                    None => inherited.or(prior),
                };
                resolved.insert(pid, owner);
                if cycle == Some(pid) {
                    cycle = None;
                }
            }
        }
        resolved
    }

    /// Feed consecutive samples in monotonic order. Reset the reducer on a
    /// collection gap to discard continuity across missing snapshots.
    pub fn reduce(&mut self, sample: Snapshot) -> Frame {
        let Snapshot {
            boot,
            monotonic,
            process_ticks_per_second: hz,
            host,
            ..
        } = sample;
        let mut frame = Frame {
            monotonic,
            ..Frame::default()
        };
        let mut scale = None;
        if let Some((last_boot, time, rate)) = self.last {
            if boot != last_boot || monotonic <= time {
                self.previous.clear();
            } else {
                if hz != 0 && hz == rate {
                    scale = Some((monotonic - time).as_secs_f64() * hz as f64);
                }
            }
        }
        self.last = Some((boot, monotonic, hz));
        let owners = self.owners(&sample);
        let mut next = BTreeMap::new();
        let mut identities = BTreeMap::new();
        for (pid, row) in sample.processes {
            let owner = owners[&pid];
            next.insert(
                pid,
                Previous {
                    start: row.start,
                    cpu: row.cpu,
                    owner,
                },
            );
            let Some((root, agent)) = owner else { continue };
            let tree = &mut frame
                .trees
                .entry(root)
                .or_insert_with(|| (agent, Tree::default()))
                .1;
            let member = Lifetime {
                boot,
                pid,
                start: row.start,
            };
            tree.members.push(member);
            tree.resident_bytes.add(row.resident_bytes.map(u128::from));
            tree.open_resources.add(row.open_resources.map(u128::from));
            tree.runnable.add(row.runnable.map(u128::from));
            tree.cpu_ms.add(row.cpu.filter(|_| hz > 0).map(|c| {
                let ticks = u128::from(c.user) + u128::from(c.system);
                (ticks + u128::from(row.waited.unwrap_or(0))) * 1000 / u128::from(hz)
            }));
            let mut ticks = None;
            if scale.is_some() {
                let old = self.previous.get(&pid).filter(|p| p.start == row.start);
                ticks = delta(old.and_then(|p| p.cpu), row.cpu);
                tree.cpu_ticks.add(ticks);
            }
            tree.processes.push(Member {
                id: member,
                parent: row.parent,
                entry: row.entry,
                command: row.command,
                resident_bytes: row.resident_bytes,
                threads: row.threads,
                cpu_ticks: ticks,
                host_share: None,
            });
            if let Some(rows) = row.sockets {
                tree.sockets.known += usize::from(!row.sockets_incomplete);
                let indices = tree.sockets.value.get_or_insert_default();
                for socket in rows {
                    let key = socket
                        .id
                        .map(|id| (id, socket.protocol, socket.local, socket.remote));
                    if let Some(&(index, first_root)) = key.as_ref().and_then(|k| identities.get(k))
                    {
                        let existing: &mut Socket = &mut frame.sockets[index];
                        indices.insert(index);
                        existing.owners.insert(member);
                        existing.shared_across_roots |= root != first_root;
                        continue;
                    }
                    let index = frame.sockets.len();
                    if let Some(key) = key {
                        identities.insert(key, (index, root));
                    }

                    indices.insert(index);
                    frame.sockets.push(Socket {
                        row: socket,
                        owners: BTreeSet::from([member]),
                        shared_across_roots: false,
                    });
                }
            }
        }
        self.previous = next;
        for (_, tree) in frame.trees.values_mut() {
            tree.cores = tree
                .cpu_ticks
                .value
                .zip(scale)
                .map(|(ticks, divisor)| ticks as f64 / divisor);
            if host.logical_cpus > 0 {
                tree.host_share = tree.cores.map(|cores| cores / f64::from(host.logical_cpus));
                for m in &mut tree.processes {
                    m.host_share = m.cpu_ticks.zip(scale).map(|(ticks, divisor)| {
                        ticks as f64 / divisor / f64::from(host.logical_cpus)
                    });
                }
            }
        }
        frame
    }
}

fn delta(old: Option<CpuTicks>, new: Option<CpuTicks>) -> Option<u128> {
    let (old, new) = (old?, new?);
    Some(
        u128::from(new.user.checked_sub(old.user)?)
            + u128::from(new.system.checked_sub(old.system)?),
    )
}

/// The share of the processor that was in use between two readings.
fn busy(old: HostSample, new: HostSample) -> Option<f64> {
    let total = new.total?.checked_sub(old.total?)?;
    let active = new.non_idle?.checked_sub(old.non_idle?)?;
    (total > 0 && active <= total).then(|| active as f64 / total as f64)
}

/// An exclusive file lock released explicitly on drop. Closing this handle alone
/// does not release a flock while a child forked by another thread still shares
/// the open file (until it execs), so a later try_lock could see WouldBlock.
pub(crate) struct HeldLock(pub(crate) std::fs::File);

impl HeldLock {
    /// Nonblocking: None when another holder has it.
    pub(crate) fn try_new(file: std::fs::File) -> std::io::Result<Option<Self>> {
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Work that one thread does at a time. Dropping it lets the next one begin,
/// also when the work ended by a panic.
pub(crate) struct Busy(&'static std::sync::atomic::AtomicBool);

impl Busy {
    /// None while another one has it.
    pub(crate) fn take(flag: &'static std::sync::atomic::AtomicBool) -> Option<Self> {
        (!flag.swap(true, std::sync::atomic::Ordering::AcqRel)).then_some(Self(flag))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}
