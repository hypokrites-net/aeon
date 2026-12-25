// SPDX-License-Identifier: BSD-3-Clause
//! Runs that are not what they seem. Four conditions, each from what
//! a run's log and the OS say, never from a guess:
//!
//! - lost: it started and never ended, and no process carries it;
//! - orphan: a process of it lives, the `aeon run` that started it does not;
//! - leftover: it ended, and processes it started still live;
//! - stalled: it lives, without output, processor use or a file change for
//!   30 minutes in which the machine was awake.
//!
//! A process is the one a log names only when its number and its start both
//! agree. A log from before Aeon recorded starts holds the time each process
//! was seen alive instead: one that began later is another. Where that is
//! not enough to tell, nothing is said.
use super::{
    host,
    log::{self, millis},
};
use crate::ledger::own::{self, Begun};
use crate::ledger::source;
use crate::protocol::{a2a, cloudevent};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How far two clocks may disagree: the OS gives starts in its own count.
const SLACK: u64 = 2000;
/// The watchdog's stall limit.
const STALL: u64 = 30 * 60_000;
/// `aeon run` samples twice a second; a longer gap is a machine asleep.
const ASLEEP: u64 = 60_000;
/// A lost run is closed once two scans this far apart saw it lost.
const APART: u64 = 60_000;
/// How long processes have to end when asked before they are ended.
const ASKED: Duration = Duration::from_secs(5);

/// One process as the OS lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Proc {
    pub parent: u32,
    /// The start in the OS's own count, exact: ticks since the machine
    /// started on Linux, since 1601 on Windows.
    pub start: u64,
    /// The start in milliseconds since 1970.
    pub began: u64,
    pub name: String,
    /// Memory held.
    pub bytes: u64,
    /// It is an `aeon run`.
    pub wrapper: bool,
    /// No thread of it may run: it was stopped or suspended.
    pub stopped: bool,
}

/// The processes of this machine at one moment.
#[derive(Clone, Debug, Default)]
pub(crate) struct Machine {
    /// Milliseconds since 1970: now, and when the machine started.
    pub now: u64,
    pub boot: u64,
    /// Which start of the machine this is, where starts count from it.
    pub id: String,
    /// The Aeon that looks.
    pub own: u32,
    pub procs: BTreeMap<u32, Proc>,
}

pub(crate) fn clock() -> u64 {
    log::epoch(SystemTime::now())
}

/// A process a log names.
#[derive(Clone, Debug, Default)]
struct Named {
    pid: u32,
    start: Option<u64>,
    /// When the log saw it alive.
    seen: u64,
    /// When the log had looked before and not seen it.
    unseen: u64,
}

/// What a run's `actions.jsonl` says, read on from where the last look ended.
#[derive(Clone, Debug, Default)]
pub(crate) struct Log {
    dir: PathBuf,
    follow: log::Follow,
    run: String,
    agent: String,
    task: String,
    start: u64,
    boot: String,
    /// It ran on the kind of system this Aeon runs on.
    here: bool,
    wrapper: Option<Named>,
    named: Vec<Named>,
    ended: Option<u64>,
    /// Since when it sleeps ([`super::hibernate`]): its processes were ended,
    /// the run was not.
    asleep: Option<u64>,
    paused: bool,
    /// Its pauses that are over, and since when it is paused now.
    paused_ms: u64,
    paused_at: Option<u64>,
    /// The processor time its newest sample told.
    cpu_ms: Option<u64>,

    /// What the last sample measured, and how long that stayed the same
    /// while the machine was awake.
    measured: Value,
    sampled: u64,
    idle: u64,
    last: u64,
}

impl Log {
    pub fn open(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            ..Self::default()
        }
    }

    /// Take the lines added since; a log that was begun again is read anew.
    pub fn read(&mut self) -> io::Result<()> {
        let (mut reader, same) = self.follow.open(&self.dir)?;
        if !same {
            *self = Self::open(&self.dir);
        }
        while let Some(row) = self.follow.next(&mut reader)? {
            self.apply(&row);
        }
        Ok(())
    }

    fn apply(&mut self, row: &Value) {
        let text = |k: &str| row[k].as_str().unwrap_or_default().to_owned();
        let at = row["ts"].as_str().and_then(millis).unwrap_or(self.last);
        self.last = self.last.max(at);
        let named = |v: &Value| {
            Some(Named {
                pid: u32::try_from(v["pid"].as_u64()?).ok()?,
                start: v["started"].as_u64(),
                seen: at,
                unseen: self.sampled,
            })
        };
        match row["type"].as_str() {
            // The Aeon that wakes a sleeping run waits for a pause to end: the
            // run sleeps on.
            Some("waiting") if self.asleep.is_some() => {}
            Some("hibernated") => {
                self.asleep = Some(at);
                self.paused = false;
                if let Some(since) = self.paused_at.take() {
                    self.paused_ms = self.paused_ms.saturating_add(at.saturating_sub(since));
                }
            }
            Some("woken") => {
                self.asleep = None;
                self.paused = false;
                let boot = text("boot");
                // What it named before another start of the machine is gone.
                if boot != self.boot {
                    self.named.clear();
                }
                self.boot = boot;
                self.wrapper = named(&row["wrapper"]);
                (self.sampled, self.idle, self.measured) = (at, 0, Value::Null);
            }
            Some("start" | "waiting") => {
                self.paused = row["type"] == "waiting";
                (self.paused_ms, self.paused_at, self.cpu_ms) = (0, None, None);
                self.run = text("run_id");
                self.agent = text("agent");
                self.task = text("task");
                self.boot = text("boot");
                self.start = at;
                let kind = text("containment");
                let windows = kind.starts_with("windows");
                self.here = match windows || kind.starts_with("linux") {
                    true => windows == cfg!(windows),
                    false => true,
                };
                self.wrapper = named(&row["wrapper"]);
                self.sampled = at;
            }
            Some("proc_start") => {
                // The first is the command itself, a child of `aeon run`.
                if self.wrapper.is_none() && self.named.is_empty() {
                    self.wrapper = row["ppid"].as_u64().map(|pid| Named {
                        pid: pid as u32,
                        start: None,
                        seen: at,
                        unseen: 0,
                    });
                }
                self.named.extend(named(row));
            }
            Some("sample") => {
                let now = json!([row["last_progress"], row["last_output_ms"], row["cpu_ms"]]);
                let gap = at.saturating_sub(self.sampled);
                if now != self.measured {
                    self.idle = 0;
                } else if gap <= ASLEEP {
                    self.idle += gap;
                }
                self.measured = now;
                self.sampled = at;
                self.cpu_ms = row["cpu_ms"].as_u64().or(self.cpu_ms);
            }
            Some("signal") => {
                if row["outcome"] == "paused" {
                    self.paused = true;
                    self.paused_at.get_or_insert(at);
                }
                if let Some(ms) = row["paused_ms"].as_u64() {
                    self.paused = false;
                    self.idle = 0;
                    // A wait before its command began is no pause of it.
                    if self.paused_at.take().is_some() {
                        self.paused_ms = self.paused_ms.saturating_add(ms);
                    }
                }
            }
            Some("end") => {
                self.ended = Some(at);
                self.asleep = None;
            }
            _ => {}
        }
    }

    /// Whether a process the log lists as the run's can be: it did not begin
    /// before the run, nor, when its start is not known, before the look that
    /// did not list it. Older Aeons took a program for a child when the number
    /// of its gone parent had passed to a process of the run.
    fn since(&self, named: &Named, m: &Machine) -> bool {
        let p = &m.procs[&named.pid];
        match (named.start, self.wrapper.as_ref().and_then(|w| w.start)) {
            (Some(_), Some(run)) => p.start >= run,
            _ => p.began + SLACK >= named.unseen,
        }
    }

    /// Whether the process this log names lives.
    fn lives(&self, named: &Named, m: &Machine) -> bool {
        let Some(p) = m.procs.get(&named.pid) else {
            return false;
        };
        match named.start {
            Some(start) => p.start == start && self.boot == m.id,
            None => p.began <= named.seen + SLACK,
        }
    }

    /// This run, while its `aeon run` lives.
    fn living(&self, m: &Machine) -> Option<Living> {
        let wrapper = self.wrapper.as_ref()?;
        let open = self.ended.is_none() && self.asleep.is_none();
        let lives = self.here && open && self.lives(wrapper, m);
        lives.then(|| Living {
            run: self.run.clone(),
            task: self.task.clone(),
            agent: self.agent.clone(),
            dir: self.dir.clone(),
            wrapper: wrapper.pid,
            members: self.members(m),
            paused_ms: self.paused_ms + self.paused_at.map_or(0, |at| m.now.saturating_sub(at)),
            cpu_ms: self.cpu_ms,
        })
    }

    /// The processes of this run that live: those the log names, and what
    /// descends from them. A run of its own (another `aeon run` below) and
    /// all it carries is that run's, and the Aeon that looks is no one's.
    fn members(&self, m: &Machine) -> Vec<Member> {
        let mut children = BTreeMap::<u32, Vec<u32>>::new();
        for (&pid, p) in &m.procs {
            children.entry(p.parent).or_default().push(pid);
        }
        let below = |pid: u32| {
            let start = m.procs[&pid].start;
            let own = children.get(&pid).into_iter().flatten().copied();
            // A child is no older than its parent: an older one's parent
            // left, and its number went to this process.
            own.filter(move |kid| m.procs[kid].start >= start)
        };
        let tree = |mut stack: Vec<u32>, skip: &BTreeSet<u32>| {
            let mut out = BTreeSet::new();
            while let Some(pid) = stack.pop() {
                if !skip.contains(&pid) && out.insert(pid) {
                    stack.extend(below(pid));
                }
            }
            out
        };
        let mine = self.wrapper.as_ref().map(|w| w.pid);
        let runs = m
            .procs
            .iter()
            .filter(|(_, p)| p.wrapper)
            .map(|(&pid, _)| pid);
        let others = runs.filter(|pid| Some(*pid) != mine).collect();
        let mut skip = tree(others, &BTreeSet::new());
        skip.insert(m.own);
        let named = self.named.iter();
        let named = named.filter(|n| self.lives(n, m) && self.since(n, m));
        let exact: BTreeSet<_> = named
            .clone()
            .filter(|n| n.start.is_some())
            .map(|n| n.pid)
            .collect();
        let known: BTreeSet<_> = named.map(|n| n.pid).collect();
        tree(known.iter().copied().collect(), &skip)
            .into_iter()
            .map(|pid| Member {
                pid,
                parent: m.procs[&pid].parent,
                start: m.procs[&pid].start,
                name: m.procs[&pid].name.clone(),
                bytes: m.procs[&pid].bytes,
                named: known.contains(&pid),
                exact: exact.contains(&pid),
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Member {
    pub pid: u32,
    pub parent: u32,
    pub start: u64,
    pub name: String,
    pub bytes: u64,
    /// The log names it.
    named: bool,
    /// The log names its start too.
    exact: bool,
}

impl Member {
    /// A process no run log names: it can be shown, never ended.
    pub fn outside(pid: u32, start: u64, name: &str, bytes: Option<u64>) -> Self {
        Self {
            pid,
            parent: 0,
            start,
            name: name.to_owned(),
            bytes: bytes.unwrap_or_default(),
            named: false,
            exact: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Orphan,
    Leftover,
    Stalled,
    Lost,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Orphan => "orphan",
            Kind::Leftover => "leftover",
            Kind::Stalled => "stalled",
            Kind::Lost => own::LOST,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Zombie {
    pub kind: Kind,
    pub run: String,
    pub task: String,
    pub agent: String,
    /// When it started, milliseconds since 1970.
    pub start: u64,
    pub why: String,
    /// The processes that live.
    pub members: Vec<Member>,
    /// The folder of its log; None when there is no run to stop.
    pub dir: Option<PathBuf>,
}

impl Zombie {
    /// It seems stalled, but was slowed on purpose.
    fn only_slow(&self, slow: &BTreeSet<(u32, u64)>) -> bool {
        let slowed = |p: &Member| slow.contains(&(p.pid, p.start));
        self.kind == Kind::Stalled && self.members.iter().any(slowed)
    }

    /// Memory its processes hold; None when it has none.
    pub fn bytes(&self) -> Option<u64> {
        (!self.members.is_empty()).then(|| self.members.iter().map(|p| p.bytes).sum())
    }

    pub fn json(&self, now: u64) -> Value {
        let procs: Vec<_> = self
            .members
            .iter()
            .map(|p| json!({"pid": p.pid, "name": p.name, "resident_bytes": p.bytes}))
            .collect();
        json!({"condition": self.kind.name(), "why": self.why,
            "age_ms": now.saturating_sub(self.start), "resident_bytes": self.bytes(),
            "processes": procs})
    }
}

/// `4m`, `3h05m` or `2d`.
pub(crate) fn span(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0..60 => format!("{minutes}m"),
        60..2880 => format!("{}h{:02}m", minutes / 60, minutes % 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// The condition of a run, if it is in one. `begun` is what the events say
/// of it; without events the log alone decides.
pub(crate) fn judge(log: &Log, begun: Option<&Begun>, m: &Machine) -> Option<Zombie> {
    if !log.here || log.run.is_empty() {
        return None;
    }
    let found = |kind, why: String, members| {
        Some(Zombie {
            kind,
            run: log.run.clone(),
            task: log.task.clone(),
            agent: log.agent.clone(),
            start: log.start,
            why,
            members,
            dir: Some(log.dir.clone()),
        })
    };
    let ago = |t: u64| span(m.now.saturating_sub(t));
    // Nothing from before the machine started lives.
    // A log that says no time says nothing about that.
    let before = log.last > 0 && log.last + SLACK < m.boot;
    // A run that sleeps is not lost, also after a restart of the machine: it
    // has no process on purpose. One that outlived its end is left over.
    if let Some(since) = log.asleep {
        let members = if before { Vec::new() } else { log.members(m) };
        let why = format!("the run went to sleep {} ago, these still live", ago(since));
        return (!members.is_empty()).then(|| found(Kind::Leftover, why, members))?;
    }
    let Some(wrapper) = &log.wrapper else {
        let open = log.ended.is_none() && begun.is_none_or(|b| b.end.is_none());
        let why = "the machine restarted since its last sign of life";
        return (before && open).then(|| found(Kind::Lost, why.into(), Vec::new()))?;
    };
    if !before && log.lives(wrapper, m) {
        if log.paused && !log.named.is_empty() && log.ended.is_none() && log.members(m).is_empty() {
            return found(
                Kind::Lost,
                "the paused processes are gone".into(),
                Vec::new(),
            );
        }
        let waits = log.paused || begun.is_some_and(|b| b.waiting);
        if log.ended.is_some() || waits || log.idle < STALL {
            return None;
        }
        let why = format!(
            "no output, processor use or file change for {}",
            span(log.idle)
        );
        return found(Kind::Stalled, why, log.members(m));
    }
    let members = if before { Vec::new() } else { log.members(m) };
    let end = begun.and_then(|b| b.end.as_deref()).and_then(millis);
    let end = log.ended.or(end);
    match (end, members.is_empty()) {
        (Some(end), false) => {
            let why = format!("the run ended {} ago, these still live", ago(end));
            found(Kind::Leftover, why, members)
        }
        (None, false) => {
            let why = format!("its aeon run (pid {}) is gone", wrapper.pid);
            found(Kind::Orphan, why, members)
        }
        // Its log may have an end the events never got.
        (Some(_), true) if begun.is_none_or(|b| b.end.is_some()) => None,
        (_, true) => {
            let why = format!(
                "no process carries it, last sign of life {} ago",
                ago(log.last)
            );
            found(Kind::Lost, why, members)
        }
    }
}

/// A run the events know, with what is wrong with it.
pub(crate) struct Known {
    pub begun: Begun,
    pub zombie: Option<Zombie>,
}

/// Looks at every run the events know, again and again.
#[derive(Default)]
pub(crate) struct Watch {
    logs: BTreeMap<String, Log>,
    /// When each start of a run was first seen lost.
    lost: BTreeMap<(String, String), u64>,
}

/// A run whose `aeon run` lives, with the processes it carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Living {
    pub run: String,
    pub task: String,
    pub agent: String,
    pub dir: PathBuf,
    /// Its `aeon run`.
    pub wrapper: u32,
    pub members: Vec<Member>,
    /// How long it was paused or frozen through its control, the pause of
    /// now included.
    pub paused_ms: u64,
    /// The processor time of all its processes, those that ended included,
    /// as its newest sample told it.
    pub cpu_ms: Option<u64>,
}

impl Living {
    /// The processes above `pid` that the run carries too, nearest first.
    pub fn above(&self, pid: u32) -> Vec<u32> {
        let parent = |pid| self.members.iter().find(|p| p.pid == pid).map(|p| p.parent);
        let mut out = Vec::new();
        let mut at = parent(pid);
        while let Some(pid) = at.filter(|p| !out.contains(p) && parent(*p).is_some()) {
            out.push(pid);
            at = parent(pid);
        }
        out
    }
}

impl Watch {
    /// The runs of the last look whose `aeon run` lives.
    pub fn living(&self, m: &Machine) -> Vec<Living> {
        self.logs.values().filter_map(|l| l.living(m)).collect()
    }

    pub fn look(&mut self, events: &[Value], m: &Machine) -> BTreeMap<String, Known> {
        let runs = own::runs(events);
        self.logs.retain(|id, _| runs.contains_key(id));
        let mut out = BTreeMap::new();
        for (id, run) in &runs {
            // Work Aeon did not start is no run of it.
            let Some(begun) = run.begun() else { continue };
            let zombie = self.one(id, &begun, m);
            out.insert(id.clone(), Known { begun, zombie });
        }
        out
    }

    fn one(&mut self, id: &str, begun: &Begun, m: &Machine) -> Option<Zombie> {
        let start = millis(&begun.start)?;
        let folder = begun.log.as_deref();
        let drive = folder.is_some_and(|f| f.as_bytes().get(1) == Some(&b':'));
        if folder.is_some() && drive != cfg!(windows) {
            return None;
        }
        if let Some(end) = begun.end.as_deref().and_then(millis) {
            // Only a process that began while it ran can be left over.
            let during = start.saturating_sub(SLACK)..=end + SLACK;
            if !m.procs.values().any(|p| during.contains(&p.began)) {
                return None;
            }
        }
        let log = folder.and_then(|folder| {
            let log = self
                .logs
                .entry(id.to_owned())
                .or_insert_with(|| Log::open(Path::new(folder)));
            if log.dir != Path::new(folder) {
                *log = Log::open(Path::new(folder));
            }
            // An older start's log is not this one's.
            let this = log.read().is_ok() && log.run == id && log.start + SLACK >= start;
            this.then_some(&*log)
        });
        let mut found = match log {
            Some(log) => judge(log, Some(begun), m)?,
            // Without its log nothing names its processes, but none outlives
            // the machine. One that sleeps has none to outlive it.
            None if begun.end.is_none() && !begun.asleep && start + SLACK < m.boot => Zombie {
                kind: Kind::Lost,
                run: id.to_owned(),
                task: String::new(),
                agent: String::new(),
                start,
                why: "the machine restarted since it began, and its log is gone".into(),
                members: Vec::new(),
                dir: None,
            },
            None => return None,
        };
        if let Some(task) = &begun.task {
            found.task.clone_from(task);
        }
        if let Some(agent) = &begun.agent {
            found.agent.clone_from(agent);
        }
        Some(found)
    }

    /// One scan: what is wrong now. A run seen lost by two scans a minute
    /// apart gets its closing event.
    pub fn scan(&mut self, state: &Path, m: &Machine) -> io::Result<Vec<Zombie>> {
        super::pause::snapshot(state)?;
        self.scan_but(&super::slow::processes(state), state, m)
    }

    /// The same, with these processes slowed on purpose.
    fn scan_but(
        &mut self,
        slow: &BTreeSet<(u32, u64)>,
        state: &Path,
        m: &Machine,
    ) -> io::Result<Vec<Zombie>> {
        let events = source::events(state)?;
        let known = self.look(&events, m);
        let mut seen = BTreeMap::new();
        let mut out = Vec::new();
        for (id, known) in known {
            let Some(zombie) = known.zombie else { continue };
            if zombie.only_slow(slow) {
                continue;
            }
            if zombie.kind == Kind::Lost {
                let key = (id.clone(), known.begun.start.clone());
                let first = self.lost.get(&key).copied().unwrap_or(m.now);
                if m.now.saturating_sub(first) >= APART
                    && close(state, &id, &known.begun, &zombie.why, m.now)?
                {
                    continue;
                }
                seen.insert(key, first);
            }
            out.push(zombie);
        }
        self.lost = seen;
        out.sort_by(|a, b| (a.kind, a.start, &a.run).cmp(&(b.kind, b.start, &b.run)));
        Ok(out)
    }
}

/// Write the closing event of a lost run, unless another Aeon did. True when
/// the log has it. Every Aeon that closes holds the same lock and reads the
/// log again under it, so a run is closed once.
fn close(state: &Path, id: &str, begun: &Begun, why: &str, now: u64) -> io::Result<bool> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state.join("events.lock"))?;
    let Some(_held) = crate::HeldLock::try_new(lock)? else {
        return Ok(false);
    };
    let runs = own::runs(&source::events(state)?);
    let current = runs.get(id).and_then(own::Run::begun);
    match current {
        Some(b) if b.start == begun.start && b.end.is_none() => {}
        _ => return Ok(true),
    }
    let route = cloudevent::Route {
        task: begun.task.clone().unwrap_or_default(),
        project: begun.project.clone(),
        agent: begun.agent.clone(),
        model: begun.model.clone(),
        effort: begun.effort.clone(),
        run: Some(id.to_owned()),
        title: None,
    };
    let time = log::stamp(now);
    let data = json!({"taskId": route.task,
        "status": {"state": a2a::UNSPECIFIED, "timestamp": time},
        "metadata": {own::END: own::LOST, "liminal.remarks": why}});
    let event = cloudevent::envelope(
        a2a::STATUS_TYPE,
        &route,
        &route.task,
        &format!("{id}-lost-{}", millis(&begun.start).unwrap_or_default()),
        &time,
        data,
    );
    crate::chain::append_value(state, crate::chain::Log::Events, &event)?;
    Ok(true)
}

/// Give the rows of `aeon runs --json` their condition, and add the runs in
/// one that the events know outside the folder the rows came from. `row`
/// makes the row of a log folder.
pub(crate) fn mark(
    rows: &mut Vec<Value>,
    dirs: &[PathBuf],
    state: &Path,
    m: &Machine,
    slow: &BTreeSet<(u32, u64)>,
    mut row: impl FnMut(&Path) -> Option<Value>,
) -> io::Result<()> {
    let events = source::events(state)?;
    let mut known = Watch::default().look(&events, m);
    let put = |row: &mut Value, zombie: Option<&Zombie>, lost: bool| {
        let zombie = zombie.filter(|z| !z.only_slow(slow));
        if lost || zombie.is_some_and(|z| z.kind == Kind::Lost) {
            row["state"] = own::LOST.into();
        }
        if let Some(z) = zombie {
            row["zombie"] = z.json(m.now);
        }
    };
    for (row, dir) in rows.iter_mut().zip(dirs) {
        let id = row["run_id"].as_str().unwrap_or_default().to_owned();
        let mut log = Log::open(dir);
        if log.read().is_err() {
            continue;
        }
        let events = known.get(&id).filter(|k| {
            // The same start of the same run, not an archived one.
            let start = millis(&k.begun.start);
            start.is_some_and(|t| log.start + SLACK >= t)
                && k.begun
                    .log
                    .as_deref()
                    .is_none_or(|f| same(Path::new(f), dir))
        });
        match events {
            Some(k) => {
                put(row, k.zombie.as_ref(), k.begun.lost);
                known.remove(&id);
            }
            None => put(row, judge(&log, None, m).as_ref(), false),
        }
    }
    for (id, k) in known {
        let Some(z) = k.zombie.filter(|z| !z.only_slow(slow)) else {
            continue;
        };
        let made = z.dir.as_deref().and_then(&mut row);
        let mut made = made.unwrap_or_else(|| {
            json!({"schema": 1, "agent": z.agent, "task": z.task, "run_id": id,
                "state": own::LOST, "elapsed_ms": m.now.saturating_sub(z.start),
                "process_count": 0, "cpu_ms": null, "peak_memory": null, "exit_code": null,
                "last_progress": k.begun.start, "flags": [], "flag_details": []})
        });
        put(&mut made, Some(&z), false);
        rows.push(made);
    }
    Ok(())
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The log folder of a run the events know, while it is there.
pub(crate) fn folder(state: &Path, id: &str) -> Option<PathBuf> {
    let events = source::events(state).ok()?;
    let dir = PathBuf::from(own::runs(&events).get(id)?.begun()?.log?);
    dir.join("actions.jsonl").is_file().then_some(dir)
}

/// What ending processes takes; the tests have none of their own.
pub(crate) trait Hands {
    fn machine(&mut self) -> io::Result<Machine>;
    /// Ask a run's processes to end.
    fn ask(&mut self, run: &str, members: &[Member]);
    /// End the process with this number and start; false when it is gone.
    fn end(&mut self, member: &Member) -> io::Result<bool>;
    /// Wait a moment; false once the time to end by themselves is over.
    fn wait(&mut self) -> bool;
}

/// The OS's own.
#[derive(Default)]
pub(crate) struct Os {
    asked: Option<std::time::Instant>,
    #[cfg(windows)]
    stop: Option<PathBuf>,
}

impl Hands for Os {
    fn machine(&mut self) -> io::Result<Machine> {
        host::machine()
    }

    fn ask(&mut self, run: &str, members: &[Member]) {
        self.asked = Some(std::time::Instant::now());
        #[cfg(windows)]
        {
            let path = host::stop_file(run);
            let _ = host::request_stop(&path);
            self.stop = Some(path);
        }
        #[cfg(not(windows))]
        let _ = run;
        for p in members {
            let _ = host::end_process(p.pid, p.start, false);
        }
    }

    fn end(&mut self, p: &Member) -> io::Result<bool> {
        host::end_process(p.pid, p.start, true)
    }

    fn wait(&mut self) -> bool {
        std::thread::sleep(Duration::from_millis(100));
        self.asked.is_some_and(|t| t.elapsed() < ASKED)
    }
}

#[cfg(windows)]
impl Drop for Os {
    fn drop(&mut self) {
        if let Some(path) = &self.stop {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// End what is left of a run whose `aeon run` is gone: exactly its own tree.
/// None when the run is in no such condition: its `aeon run` stops it, or
/// nothing of it lives. Processes that descend from recorded ones are
/// recorded before they are ended, so the log names each one ended.
pub(crate) fn end_tree(dir: &Path, hands: &mut impl Hands, by: &str) -> io::Result<Option<usize>> {
    let mut log = Log::open(dir);
    log.read()?;
    let mut ended = BTreeSet::new();
    let mut forced = false;
    // What a process starts while its tree ends is caught by another look.
    for round in 0..8 {
        let m = hands.machine()?;
        let left = judge(&log, None, &m)
            .filter(|z| matches!(z.kind, Kind::Orphan | Kind::Leftover))
            .map(|z| z.members)
            .unwrap_or_default();
        if left.is_empty() {
            if round == 0 {
                return Ok(None);
            }
            let outcome = match forced {
                true => "forced_after_grace",
                false => "graceful",
            };
            append(
                dir,
                &[
                    json!({"type": "stop", "run_id": log.run, "requested_by": by,
                    "outcome": outcome, "processes": ended.len()}),
                ],
            )?;
            return Ok(Some(ended.len()));
        }
        if left.iter().any(|p| p.named && !p.exact) {
            return Err(io::Error::other(
                "this run's log does not say when its processes started (an older Aeon wrote it), so none is ended",
            ));
        }
        let new: Vec<_> = left
            .iter()
            .filter(|p| !p.named)
            .map(|p| {
                json!({"type": "proc_start", "run_id": log.run, "pid": p.pid, "ppid": p.parent,
                    "command": p.name, "started": p.start, "found_by": "stop"})
            })
            .collect();
        append(dir, &new)?;
        log.read()?;
        ended.extend(left.iter().map(|p| (p.pid, p.start)));
        if round == 0 {
            hands.ask(&log.run, &left);
            while hands.wait() {
                let m = hands.machine()?;
                if log.members(&m).is_empty() {
                    break;
                }
            }
            continue;
        }
        // The oldest first: a parent that is gone starts nothing more.
        let mut left = left;
        left.sort_by_key(|p| p.start);
        for p in &left {
            forced |= hands.end(p)?;
        }
        hands.wait();
    }
    Err(io::Error::other("processes of this run did not end"))
}

/// Why nothing of the run in `dir` runs any more, though its log has no end;
/// None when it has one, or something of it lives or may.
pub(crate) fn lost(dir: &Path, m: &Machine) -> io::Result<Option<String>> {
    let mut log = Log::open(dir);
    log.read()?;
    Ok(judge(&log, None, m)
        .filter(|z| z.kind == Kind::Lost)
        .map(|z| z.why))
}

/// Rows added to a run log no `aeon run` writes any more.
pub(super) fn append(dir: &Path, rows: &[Value]) -> io::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut text = String::new();
    for row in rows {
        let mut row = row.clone();
        row["schema"] = log::SCHEMA.into();
        row["ts"] = crate::clock::stamp().into();
        text.push_str(&format!("{row}\n"));
    }
    let path = dir.join("actions.jsonl");
    let mut file = File::options().read(true).append(true).open(path)?;
    // An `aeon run` ended by force may have left half a line.
    if file.seek(SeekFrom::End(-1)).is_ok() {
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            text.insert(0, '\n');
        }
    }
    file.write_all(text.as_bytes())
}

/// The run that logs in `dir`, read anew; None once its `aeon run` is gone.
pub(crate) fn living(dir: &Path, m: &Machine) -> io::Result<Option<Living>> {
    let mut log = Log::open(dir);
    log.read()?;
    Ok(log.living(m))
}

/// The runs the events of `state` know whose `aeon run` lives.
pub(crate) fn all_living(state: &Path, m: &Machine) -> io::Result<Vec<Living>> {
    let events = source::events(state)?;
    let mut watch = Watch::default();
    watch.look(&events, m);
    Ok(watch.living(m))
}

/// The processes of this machine now.
pub(crate) fn machine() -> io::Result<Machine> {
    host::machine()
}

#[cfg(test)]
#[path = "condition_tests.rs"]
pub(crate) mod tests;
