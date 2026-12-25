// SPDX-License-Identifier: BSD-3-Clause
//! What a person can do to a task that runs: freeze it, let it go on, halt
//! it, set its priority, and slow it down. A run of `aeon run` is asked through its own
//! control object; any other task is its process tree. Each act reads the
//! processes again first: the one that was shown must still be there, with
//! the same number and start, and Aeon must not be inside.
use super::condition::{self, Machine};
use super::slow::{self, Slowed};
use super::{GRACE, evaluate, host};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// THE switch for freeze, halt, priority and slow, in the view and by command.
/// Off until they have been tested enough.
const ON: bool = false;
/// What is said while they are off.
pub const OFF: &str = "Actions are off until they have been tested";

/// Whether the acts can be used; `var` reads the environment, where a trial
/// turns them on. Without it the settings say.
pub fn on(var: impl Fn(&str) -> Option<String>) -> bool {
    let named = var("AEON_UNTESTED_ACTIONS").filter(|v| !v.is_empty());
    ON || match named {
        Some(value) => value == "1",
        None => crate::settings::here().value("screen.actions") == Some("on"),
    }
}

/// Processor and memory priority together: the computer's, not an order of
/// tasks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    High,
    #[default]
    Normal,
    Low,
    Idle,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::High, Level::Normal, Level::Low, Level::Idle];

    pub fn name(self) -> &'static str {
        match self {
            Level::High => "High",
            Level::Normal => "Normal",
            Level::Low => "Low",
            Level::Idle => "Idle",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let named = |l: &Level| l.name().eq_ignore_ascii_case(name);
        Self::ALL.into_iter().find(named)
    }
}

/// How the OS runs a process now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Standing {
    pub frozen: bool,
    pub level: Level,
    /// Slowed by Aeon, with a cap where the system took one.
    pub slow: bool,
    /// Its processor priority can be lowered, but not raised again.
    pub one_way: bool,
}

pub(crate) use host::standing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    Freeze,
    Resume,
    /// End its processes and keep what it takes to go on later
    /// ([`super::hibernate`]).
    Hibernate,
    Halt,
    Priority(Level),
    /// Idle priority and a cap at this many percent of the processor.
    Slow(u8),
    /// Back from that to what was before.
    FullSpeed,
}

impl Deed {
    /// What did not happen when it failed.
    fn missed(self) -> &'static str {
        match self {
            Deed::Freeze => "not frozen",
            Deed::Resume => "not resumed",
            Deed::Hibernate => "not hibernated",
            Deed::Halt => "not halted",
            Deed::Priority(_) => "priority not set",
            Deed::Slow(_) => "not slowed",
            Deed::FullSpeed => "not at full speed",
        }
    }
}

/// Nothing can ask a task that Aeon did not start to end: a halt ends it at
/// once. On Windows a program without a window or a stop file hears nothing.
pub(crate) const ENDS_AT_ONCE: bool = cfg!(windows);

/// What is acted on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A run and the folder of its log.
    Run(String, PathBuf),
    /// The process with this number and start, and all below it.
    Tree(u32, u64),
}

/// The process and all that descends from it, itself first. What an `aeon
/// run` below it carries belongs to that run and is left out.
pub(super) fn tree(m: &Machine, pid: u32, start: u64) -> io::Result<Vec<(u32, u64)>> {
    if m.procs.get(&pid).is_none_or(|p| p.start != start) {
        return Err(io::Error::other("its process has ended"));
    }
    let above = above(m, m.own);
    if pid == m.own || above.contains(&pid) {
        return Err(io::Error::other("this Aeon runs inside it"));
    }
    if self::above(m, pid).iter().any(|p| m.procs[p].wrapper) {
        return Err(io::Error::other(
            "it runs under an `aeon run` whose log this Aeon has not read (yet)",
        ));
    }
    Ok(below(m, [(pid, start)]))
}

/// These processes and what descends from them.
fn below(m: &Machine, roots: impl IntoIterator<Item = (u32, u64)>) -> Vec<(u32, u64)> {
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    for (&pid, p) in &m.procs {
        children.entry(p.parent).or_default().push(pid);
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut next: Vec<_> = roots.into_iter().collect();
    next.reverse();
    while let Some((pid, start)) = next.pop() {
        if !seen.insert(pid) {
            continue;
        }
        out.push((pid, start));
        for kid in children.get(&pid).into_iter().flatten() {
            let p = &m.procs[kid];
            // An older child's parent left, and its number went to this one.
            if p.start >= start && !p.wrapper && *kid != m.own {
                next.push((*kid, p.start));
            }
        }
    }
    out
}

/// The processes above this one, nearest first.
pub(super) fn above(m: &Machine, pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut at = m.procs.get(&pid);
    while let Some(p) = at {
        let parent = m.procs.get(&p.parent);
        if out.contains(&p.parent) || parent.is_none_or(|up| up.start > p.start) {
            break;
        }
        out.push(p.parent);
        at = parent;
    }
    out
}

/// The living run with this ID or task, and what to call it: among those the
/// events of `state` know, or those that log below `logs`. None when it is no
/// run of `aeon run`.
pub(crate) fn find(
    name: &str,
    state: &Path,
    logs: Option<&Path>,
) -> io::Result<Option<(Target, String)>> {
    let m = host::machine()?;
    let living = match logs {
        Some(logs) => {
            let dirs = evaluate::log_dirs(logs, &mut evaluate::Notes::default())?;
            let runs = dirs.iter().map(|dir| condition::living(dir, &m));
            let runs: io::Result<Vec<_>> = runs.collect();
            runs?.into_iter().flatten().collect()
        }
        None => condition::all_living(state, &m)?,
    };
    if let Some(found) = pick(name, living)? {
        return Ok(Some(found));
    }
    // What a run left behind, or one that ended: a halt can tell.
    let dir = condition::folder(state, name).filter(|_| logs.is_none());
    Ok(dir.map(|dir| (Target::Run(name.to_owned(), dir), format!("Run {name}"))))
}

/// The one run that is meant.
fn pick(name: &str, living: Vec<condition::Living>) -> io::Result<Option<(Target, String)>> {
    let by_id = living.iter().any(|r| r.run == name);
    let mut found = living.into_iter().filter(|r| match by_id {
        true => r.run == name,
        false => r.task == name,
    });
    let Some(run) = found.next() else {
        return Ok(None);
    };
    let more: Vec<_> = found.map(|r| r.run).collect();
    if !more.is_empty() {
        return Err(io::Error::other(format!(
            "{name} has several runs: name one of {}, {}",
            run.run,
            more.join(", ")
        )));
    }
    let called = format!("{} by {}", run.task, run.agent);
    Ok(Some((Target::Run(run.run, run.dir), called)))
}

/// What the acts take from the OS; the tests have a made-up one.
pub(crate) trait Hands {
    fn machine(&mut self) -> io::Result<Machine>;
    /// Stop or continue exactly these processes.
    fn hold(&mut self, procs: &[(u32, u64)], on: bool) -> io::Result<()>;
    /// Set the priority; what could not be set comes back in words.
    fn rank(&mut self, procs: &[(u32, u64)], level: Level) -> io::Result<Vec<String>>;
    fn level(&mut self, pid: u32) -> Level;
    /// Cap the processor time of these processes together, and of what they
    /// start later, at a share of the whole computer; None lifts the cap. The
    /// cap goes by the name of `key`. What it does not reach comes back in
    /// words.
    fn cap(
        &mut self,
        key: (u32, u64),
        procs: &[(u32, u64)],
        percent: Option<u8>,
    ) -> io::Result<Vec<String>>;
    /// The slowed tasks, and one more or less of them.
    fn slowed(&mut self) -> io::Result<Vec<Slowed>>;
    fn keep(&mut self, is: &Slowed) -> io::Result<()>;
    fn forget(&mut self, key: (u32, u64)) -> io::Result<()>;
    /// Ask a process to end (false: nothing can ask it), or end it.
    fn ask(&mut self, proc: (u32, u64)) -> io::Result<bool>;
    fn end(&mut self, proc: (u32, u64)) -> io::Result<()>;
    /// A signal to a run's control object, or its stop; the run's answer.
    fn tell(&mut self, run: &str, dir: &Path, deed: Deed) -> io::Result<Option<String>>;
    fn living(&mut self, dir: &Path, m: &Machine) -> io::Result<Option<condition::Living>>;
    /// Wait a moment; how long it has waited in all.
    fn wait(&mut self) -> Duration;
}

/// The OS's own.
pub(crate) struct Os {
    since: Option<Instant>,
    state: PathBuf,
}

impl Default for Os {
    fn default() -> Self {
        Self {
            since: None,
            state: crate::store::default_root(),
        }
    }
}

impl Hands for Os {
    fn machine(&mut self) -> io::Result<Machine> {
        host::machine()
    }
    fn hold(&mut self, procs: &[(u32, u64)], on: bool) -> io::Result<()> {
        host::hold(procs, on)
    }
    fn rank(&mut self, procs: &[(u32, u64)], level: Level) -> io::Result<Vec<String>> {
        host::rank(procs, level)
    }
    fn level(&mut self, pid: u32) -> Level {
        let is = host::standing(&[pid]);
        is.get(&pid).map(|s| s.level).unwrap_or_default()
    }
    fn cap(
        &mut self,
        key: (u32, u64),
        procs: &[(u32, u64)],
        percent: Option<u8>,
    ) -> io::Result<Vec<String>> {
        host::cap(key, procs, percent)
    }
    fn slowed(&mut self) -> io::Result<Vec<Slowed>> {
        Ok(slow::all(&self.state, slow::lives))
    }
    fn keep(&mut self, is: &Slowed) -> io::Result<()> {
        slow::keep(&self.state, is)
    }
    fn forget(&mut self, key: (u32, u64)) -> io::Result<()> {
        slow::forget(&self.state, key)
    }
    fn ask(&mut self, (pid, start): (u32, u64)) -> io::Result<bool> {
        host::end_process(pid, start, false).map(|_| !ENDS_AT_ONCE)
    }
    fn end(&mut self, (pid, start): (u32, u64)) -> io::Result<()> {
        host::end_process(pid, start, true).map(|_| ())
    }
    fn tell(&mut self, run: &str, dir: &Path, deed: Deed) -> io::Result<Option<String>> {
        if deed == Deed::Hibernate {
            return super::hibernate::put_to_sleep(&self.state, run).map(Some);
        }
        let signal = match deed {
            Deed::Freeze => crate::signals::Signal::STOP,
            Deed::Resume => crate::signals::Signal::CONT,
            _ => crate::signals::Signal::TERM,
        };
        super::supervise::signal_run(dir, run, signal, || ())
    }
    fn living(&mut self, dir: &Path, m: &Machine) -> io::Result<Option<condition::Living>> {
        condition::living(dir, m)
    }
    fn wait(&mut self) -> Duration {
        std::thread::sleep(Duration::from_millis(100));
        self.since.get_or_insert_with(Instant::now).elapsed()
    }
}

/// Do it, and say in one line what came of it.
pub(crate) fn act(deed: Deed, target: &Target, name: &str, hands: &mut impl Hands) -> Answer {
    let done = match (deed, target) {
        (Deed::Priority(level), _) => ranked(target, level, hands),
        (Deed::Slow(percent), _) => slow::slow(target, percent, hands),
        (Deed::FullSpeed, _) => slow::full(target, hands),
        (Deed::Hibernate, Target::Tree(..)) => Err(io::Error::other(NOT_OURS)),
        (_, Target::Run(run, dir)) => on_run(deed, run, dir, hands),
        (_, Target::Tree(pid, start)) => on_tree(deed, *pid, *start, hands),
    };
    done.map(|what| format!("{name}: {what}"))
        .map_err(|e| format!("{name} {}: {e}", deed.missed()))
}

/// Why a task that Aeon did not start cannot be hibernated.
pub(crate) const NOT_OURS: &str =
    "Aeon did not start it, so nothing could wake it. Freeze stops it and keeps its memory";

/// What came of it, or why it did not happen.
pub(crate) type Answer = Result<String, String>;

/// The run, while its `aeon run` lives; never one this Aeon is part of.
fn living(
    run: &str,
    dir: &Path,
    m: &Machine,
    hands: &mut impl Hands,
) -> io::Result<Option<condition::Living>> {
    let living = hands.living(dir, m)?.filter(|l| l.run == run);
    if let Some(run) = &living
        && above(m, m.own).contains(&run.wrapper)
    {
        return Err(io::Error::other("this Aeon runs inside it"));
    }
    Ok(living)
}

/// What the target consists of at this moment, its first process first.
pub(super) fn carried(
    target: &Target,
    hands: &mut impl Hands,
) -> io::Result<(Machine, Vec<(u32, u64)>)> {
    let m = hands.machine()?;
    let procs = match target {
        Target::Tree(pid, start) => tree(&m, *pid, *start)?,
        Target::Run(run, dir) => {
            let run = living(run, dir, &m, hands)?.ok_or_else(ended)?;
            let mut procs: Vec<_> = run.members.iter().map(|p| (p.pid, p.start)).collect();
            procs.sort_by_key(|p| p.1);
            procs
        }
    };
    match procs.is_empty() {
        true => Err(io::Error::other("no process of it is left")),
        false => Ok((m, procs)),
    }
}

/// The number of the target's first process.
pub(crate) fn first(target: &Target) -> Option<u32> {
    let (_, procs) = carried(target, &mut Os::default()).ok()?;
    procs.first().map(|p| p.0)
}

fn ended() -> io::Error {
    io::Error::other("its `aeon run` has ended")
}

fn on_run(deed: Deed, run: &str, dir: &Path, hands: &mut impl Hands) -> io::Result<String> {
    let m = hands.machine()?;
    let living = living(run, dir, &m, hands)?;
    if deed == Deed::Halt {
        hands.tell(run, dir, deed)?;
        return Ok("halted".into());
    }
    living.ok_or_else(ended)?;
    let answer = hands.tell(run, dir, deed)?.unwrap_or_default();
    match (deed, answer.as_str()) {
        // Its answer says what came free.
        (Deed::Hibernate, said) if !said.is_empty() => Ok(answer),
        (Deed::Freeze, "paused" | "already paused") => Ok("frozen".into()),
        (Deed::Resume, "resumed" | "not paused") => Ok("goes on".into()),
        _ => Err(io::Error::other(answer)),
    }
}

fn ranked(target: &Target, level: Level, hands: &mut impl Hands) -> io::Result<String> {
    let (_, procs) = carried(target, hands)?;
    let notes = hands.rank(&procs, level)?;
    let mut text = format!("priority {}", level.name());
    for note in notes {
        text.push_str(&format!("; {note}"));
    }
    Ok(text)
}

fn on_tree(deed: Deed, pid: u32, start: u64, hands: &mut impl Hands) -> io::Result<String> {
    let m = hands.machine()?;
    let procs = tree(&m, pid, start)?;
    match deed {
        Deed::Freeze if m.procs[&pid].stopped => Err(io::Error::other("it is frozen already")),
        Deed::Freeze => freeze(pid, start, hands),
        Deed::Resume => {
            let held: Vec<_> = procs
                .into_iter()
                .filter(|(pid, _)| m.procs[pid].stopped)
                .collect();
            if held.is_empty() {
                return Err(io::Error::other("it is not frozen"));
            }
            hands.hold(&held, false)?;
            Ok("goes on".into())
        }
        _ => halt(procs, hands),
    }
}

/// Freeze the tree, what it starts meanwhile included; all of it or nothing.
fn freeze(pid: u32, start: u64, hands: &mut impl Hands) -> io::Result<String> {
    let mut held: Vec<(u32, u64)> = Vec::new();
    let mut why = io::Error::other("it kept starting processes");
    for _ in 0..64 {
        let m = hands.machine()?;
        let new: Vec<_> = match tree(&m, pid, start) {
            Ok(procs) => procs
                .into_iter()
                .filter(|p| !held.contains(p) && !m.procs[&p.0].stopped)
                .collect(),
            Err(e) => {
                why = e;
                break;
            }
        };
        if new.is_empty() {
            return Ok("frozen".into());
        }
        held.extend(&new);
        if let Err(e) = hands.hold(&new, true) {
            why = e;
            break;
        }
    }
    let _ = hands.hold(&held, false);
    Err(why)
}

/// Ask every process of the tree to end, and end what is left after the time
/// a run gets too.
fn halt(procs: Vec<(u32, u64)>, hands: &mut impl Hands) -> io::Result<String> {
    // What a parent that ended leaves behind stays the tree's.
    let mut known: BTreeMap<u32, u64> = procs.iter().copied().collect();
    let mut left = |hands: &mut dyn FnMut() -> io::Result<Machine>| -> io::Result<_> {
        let m = hands()?;
        let lives = |(pid, start): &(u32, u64)| m.procs.get(pid).is_some_and(|p| p.start == *start);
        let roots: Vec<_> = known.iter().map(|(p, s)| (*p, *s)).filter(lives).collect();
        let now = below(&m, roots);
        known.extend(now.iter().copied());
        let held = |p: &(u32, u64)| m.procs[&p.0].stopped;
        let held: Vec<_> = now.iter().copied().filter(held).collect();
        Ok((now, held))
    };
    let mut asked = false;
    for proc in &procs {
        asked |= hands.ask(*proc)?;
    }
    // A frozen process hears nothing until it goes on.
    let (_, held) = left(&mut || hands.machine())?;
    if asked && !held.is_empty() {
        hands.hold(&held, false)?;
    }
    while asked {
        if left(&mut || hands.machine())?.0.is_empty() {
            return Ok("halted".into());
        }
        asked = hands.wait() < GRACE;
    }
    for _ in 0..8 {
        let (mut now, _) = left(&mut || hands.machine())?;
        if now.is_empty() {
            return Ok("halted".into());
        }
        // The oldest first: a parent that is gone starts nothing more.
        now.sort_by_key(|p| p.1);
        for proc in now {
            hands.end(proc)?;
        }
        hands.wait();
    }
    Err(io::Error::other("some of its processes did not end"))
}

#[cfg(test)]
#[path = "acts_tests.rs"]
pub(super) mod tests;
