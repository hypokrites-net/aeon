// SPDX-License-Identifier: BSD-3-Clause
//! The live table: one tree of providers, the models running now, their
//! jobs and each job's background agents. Every job is one row, and every
//! running process of an agent belongs to one. A model shows only while it
//! runs; the providers Aeon knows always show.
use super::{
    Snapshot, accounts, feed, hosted, keys, label, order,
    origin::{self, Origin},
    panes::{self, Columns, Resources},
    procs,
    runs::{self, Run},
    zombies,
};
use crate::{
    Agent, Lifetime,
    agents::usage::Usage,
    run::acts::{Level, Target},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const ROUTER: &str = "OpenRouter";
/// Running, but of no provider Aeon knows; shown only when needed.
pub(super) const OTHER: &str = "Other";

/// The state of a job whose process may not run.
pub(super) const FROZEN: &str = "frozen";
/// Between turns, while a command it started still runs: it rests.
pub(super) const WAITING: &str = "waiting";
/// What a session says of itself between turns.
const IDLE: &str = "idle";
const STALLED: &str = "stalled";
/// A command that is no agent Aeon knows: nothing more is known of it.
const RUNNING: &str = "running";

/// The agents with a client of their own that Aeon recognises.
pub(super) const NATIVE: [Agent; 4] = [
    Agent::ClaudeCode,
    Agent::Codex,
    Agent::Grok,
    Agent::GeminiAg,
];

/// What a row stands for: what the selection holds between refreshes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Pick {
    Provider(String),
    /// Provider and model, and whether it is the one of the tasks with a number.
    Model(String, String, bool),
    /// A provider's desktop app.
    App(String),
    /// Provider and job id.
    Job(String, String),
    Record(String, String),
    /// A provider's line of runs that are lost, orphan, leftover or stalled.
    Zombies(String),
    /// Provider and run id of one of them.
    Zombie(String, String),
    /// A host that writes to the ledger, and an agent on it.
    Host(String),
    Writer(String, String),
}

impl Pick {
    pub fn provider(&self) -> &str {
        match self {
            Pick::Provider(p) | Pick::Model(p, ..) | Pick::App(p) | Pick::Job(p, _) => p,
            Pick::Record(p, _) | Pick::Zombies(p) | Pick::Zombie(p, _) => p,
            Pick::Host(_) | Pick::Writer(..) => "",
        }
    }
}

/// One row: its own lines, and the second line a short screen drops first.
pub(super) struct Row {
    pub pick: Pick,
    /// How deep it stands: 0 for a provider.
    pub level: usize,
    /// A provider with rows of its own, folded or not.
    pub children: bool,
    pub lines: Vec<String>,
    pub more: Vec<String>,
    pub dim: bool,
}

/// The jobs of this moment, and the row each process tree belongs to. A frame
/// makes it once.
pub(super) struct Now {
    pub jobs: Vec<Run>,
    groups: BTreeMap<Lifetime, Group>,
}

impl Now {
    pub fn of(s: &Snapshot) -> Self {
        let jobs = all(s);
        let groups = groups(s, &jobs);
        Self { jobs, groups }
    }

    pub fn job(&self, provider: &str, id: &str) -> Option<&Run> {
        let mut jobs = self.jobs.iter();
        jobs.find(|j| j.id == id && j.provider == provider)
    }

    /// The process trees of a row.
    pub fn trees(&self, s: &Snapshot, pick: &Pick) -> Vec<Lifetime> {
        let wanted = |g: &Group| match pick {
            Pick::Provider(p) => g.provider == *p,
            Pick::Model(p, m, n) => {
                g.provider == *p && g.model.as_ref() == Some(m) && g.numbered == *n
            }
            Pick::App(p) => g.provider == *p && g.app,
            _ => false,
        };
        if let Pick::Job(_, id) = pick {
            return job_tree(s, id).into_iter().collect();
        }
        let ids = self.groups.iter().filter(|(_, g)| wanted(g));
        ids.map(|(id, _)| *id).collect()
    }
}

/// The row a process tree belongs to.
struct Group {
    provider: String,
    model: Option<String>,
    app: bool,
    /// Its job, or the one it is an agent of, has a task number.
    numbered: bool,
}

fn titles(s: &Snapshot) -> BTreeMap<&str, String> {
    s.recorded
        .iter()
        .map(|a| {
            let title = feed::title(&a.client, &a.host, &a.name);
            (a.name.as_str(), title)
        })
        .collect()
}

/// The provider a run in a condition stands under.
pub(super) fn zombie_provider(s: &Snapshot, z: &crate::run::condition::Zombie) -> String {
    zombies::provider(z, &titles(s))
}

pub(super) fn managed(s: &Snapshot, pid: u32) -> Option<&crate::run::pause::Run> {
    s.pauses.runs.iter().find(|r| {
        r.wrapper.0 == pid
            || r.root.is_some_and(|id| id.0 == pid)
            || s.living.iter().any(|l| {
                l.wrapper == r.wrapper.0 && l.run == r.id && l.members.iter().any(|p| p.pid == pid)
            })
    })
}

/// Every job running now, each session's agents right behind it.
pub(super) fn all(s: &Snapshot) -> Vec<Run> {
    let titles = titles(s);
    let trees = || s.agents.iter().flat_map(|f| &f.trees);
    let mut jobs = runs::list(&s.live, &s.reported, &s.idle, s.now);
    for job in &mut jobs {
        let Some(row) = s.live.iter().find(|r| Some(r.pid) == job.pid()) else {
            continue;
        };
        let by_image = || {
            let (agent, _) = &s.agents.as_ref()?.trees[&tree_of(s, row.pid)?];
            feed::process_title(*agent).map(str::to_owned)
        };
        job.provider = titles
            .get(row.agent.as_str())
            .cloned()
            .or_else(by_image)
            .unwrap_or_else(|| OTHER.into());
        let reported = row.task.as_deref().and_then(|t| s.reported.get(t));
        job.reported = reported.map(|r| {
            let (idle, load) = (s.idle.get(&row.pid), s.load.get(&row.pid));
            let mut line = feed::task_line(row, Some(r), idle.copied(), load.copied(), s.now);
            if s.frozen(row.pid) {
                let word = feed::state_word(Some(r), idle.copied());
                line = line.replacen(&format!("  {word}  "), &format!("  {FROZEN}  "), 1);
            }
            line.trim_start().to_owned()
        });
    }
    // A recognised process the store has no live row of is a job all the same.
    for (id, (agent, tree)) in trees() {
        let known = |pid: u32| s.live.iter().any(|r| r.pid == pid);
        if procs::app_tree(tree, *id) || known(id.pid) || tree.members.iter().any(|m| known(m.pid))
        {
            continue;
        }
        let root = tree.processes.iter().find(|m| m.id == *id);
        let title = feed::process_title(*agent);
        let name = match title {
            Some(t) => t.split(" (").next().unwrap_or(t).to_owned(),
            None => root.map_or("?".into(), procs::image),
        };
        let elapsed = s.ages.get(&id.pid).copied();
        jobs.push(Run {
            id: id.pid.to_string(),
            began: elapsed.map(|e| s.now - chrono::Duration::seconds(e)),
            who: feed::name(&name, None, None),
            provider: title.unwrap_or(OTHER).into(),
            state: feed::state_word(None, s.idle.get(&id.pid).copied()).into(),
            elapsed,
            worktree: root
                .and_then(|m| m.command.as_ref()?.cwd.as_deref())
                .map(Into::into),
            ..Run::default()
        });
    }
    for job in &mut jobs {
        job.origin = job.pid().and_then(|pid| s.origins.get(&pid)).cloned();
        let of =
            |r: &&crate::run::condition::Living| r.members.iter().any(|p| Some(p.pid) == job.pid());
        let run = s.living.iter().find(of);
        if s.view.stopped.iter().any(|target| match target {
            Target::Run(id, _) => run.is_some_and(|r| r.run == *id),
            Target::Tree(pid, _) => job.pid() == Some(*pid),
        }) {
            job.state = zombies::STOPPED.into();
        }
    }
    runs::sort(&mut jobs);
    let mut jobs = hosted::nest(jobs, &s.sessions, s.now);
    // Tasks a process's own events say it hosts, where nothing listed is one.
    for (pid, tasks) in &s.hosted {
        let host = pid.to_string();
        let Some(at) = jobs.iter().position(|j| j.id == host) else {
            continue;
        };
        for task in tasks {
            let mine = |j: &&Run| j.pid() == Some(*pid);
            if jobs
                .iter()
                .filter(mine)
                .any(|j| j.task.as_ref() == Some(task))
            {
                continue;
            }
            let end = at + jobs[at..].iter().take_while(mine).count();
            let reported = s.reported.get(task);
            let evidence = format!("its events name process {pid}");
            let agent = Run {
                id: format!("{host}/{task}"),
                depth: 1,
                who: jobs[at].who.clone(),
                provider: jobs[at].provider.clone(),
                task: Some(task.clone()),
                origin: Some(Origin::new(origin::AGENT, evidence)),
                state: feed::state_word(reported, None).into(),
                tokens: reported.and_then(|r| r.input_tokens.zip(r.output_tokens)),
                ..Run::default()
            };
            jobs.insert(end, agent);
        }
    }
    // Before spawn, or for a command without a recognised agent image. One in
    // the background has no window where it could be seen instead.
    let seen = |r: &&crate::run::pause::Run| r.paused || r.background.is_some();
    for r in s.pauses.runs.iter().filter(seen) {
        if !jobs
            .iter()
            .filter_map(Run::pid)
            .any(|p| managed(s, p) == Some(r))
        {
            jobs.push(Run {
                id: r.wrapper.0.to_string(),
                task: Some(r.task.clone()),
                who: r.agent.clone(),
                provider: titles
                    .get(r.agent.as_str())
                    .cloned()
                    .unwrap_or_else(|| label(&r.agent, 48)),
                state: match s.halted(&r.id) {
                    true => zombies::STOPPED.into(),
                    false => RUNNING.into(),
                },
                ..Default::default()
            });
        }
    }
    // Nothing else is true of what is frozen: it is not stalled.
    for job in &mut jobs {
        if let Some(h) = job
            .pid()
            .and_then(|pid| managed(s, pid))
            .filter(|r| r.paused)
            .and_then(|r| r.hold)
        {
            job.state = h.label(s.now.timestamp_millis().max(0) as u64);
            job.reported = None;
            continue;
        }
        let Some(is) = job.pid().and_then(|pid| s.standing.get(&pid)) else {
            continue;
        };
        if is.frozen {
            job.state = FROZEN.into();
        }
        // Slowed on purpose: no output for a while means less.
        if is.slow && job.state == STALLED {
            job.state = feed::state_word(None, Some(0)).into();
        }
        if !job.inside() {
            job.pace = match (is.slow, is.level) {
                (true, _) => Some("slow".into()),
                (_, Level::Normal) => None,
                (_, level) => Some(format!("priority {}", level.name())),
            };
        }
    }
    for job in &mut jobs {
        timed(s, job);
    }
    jobs
}

/// A job's time worked and its processor time, from what was read of it.
fn timed(s: &Snapshot, job: &mut Run) {
    let Some(pid) = job.pid() else { return };
    let held = managed(s, pid).is_some_and(|r| r.paused) || s.frozen(pid);
    // Paused or frozen, an open turn stands at its newest record; so does
    // one of a session that says it is idle: its turn was broken off.
    let runs = !held && job.state != IDLE;
    let turns = job.turns.map(|c| c.worked(s.now, runs, job.began));
    let own = !job.inside();
    let carried = |r: &&crate::run::condition::Living| r.members.iter().any(|p| p.pid == pid);
    let run = s.living.iter().find(carried).filter(|_| own);
    // A run of `aeon run`: its time without the pauses its log tells.
    let running = run.zip(job.total()).map(|(r, total)| {
        let paused = i64::try_from(r.paused_ms / 1000).unwrap_or(i64::MAX);
        total.saturating_sub(paused).max(0)
    });
    let worked = match (turns, running) {
        (Some(t), Some(r)) => Some(t.min(r)),
        (t, r) => t.or(r),
    };
    job.worked = worked.map(|w| job.total().map_or(w, |total| w.min(total.max(0))));
    let tree = tree_of(s, pid).filter(|_| own);
    let tree = tree.and_then(|id| Some(&s.agents.as_ref()?.trees.get(&id)?.1));
    let spent = tree.and_then(|t| u64::try_from(t.cpu_ms.value?).ok());
    job.cpu_ms = spent.max(run.and_then(|r| r.cpu_ms));
    // A process that began in its last turn and outlives it is its command.
    let began = |m: &crate::Lifetime| {
        let age = s.ages.get(&m.pid).filter(|_| m.pid != pid)?;
        Some(s.now - chrono::Duration::seconds(*age))
    };
    let resting = job.turns.filter(|c| c.rests() && !held);
    if let (Some(clock), Some(tree)) = (resting, tree)
        && tree
            .members
            .iter()
            .filter_map(began)
            .any(|at| clock.during(at))
    {
        job.waits = true;
        job.state = WAITING.into();
    }
}

/// The rows each process tree's figures count in.
fn groups(s: &Snapshot, jobs: &[Run]) -> BTreeMap<Lifetime, Group> {
    let families = jobs.chunk_by(|_, next| next.depth > 0);
    let by_pid: BTreeMap<u32, (&Run, bool)> = families
        .flat_map(|f| f.iter().map(|j| (j, order::numbered(&f[0]))))
        .filter(|(j, _)| !j.inside())
        .filter_map(|(j, numbered)| Some((j.pid()?, (j, numbered))))
        .collect();
    let trees = s.agents.iter().flat_map(|f| &f.trees);
    trees
        .filter_map(|(&id, (agent, tree))| {
            if procs::app_tree(tree, id) {
                let group = Group {
                    provider: feed::process_title(*agent).unwrap_or(OTHER).into(),
                    model: None,
                    app: true,
                    numbered: false,
                };
                return Some((id, group));
            }
            let mut members = std::iter::once(id).chain(tree.members.iter().copied());
            let (job, numbered) = *members.find_map(|m| by_pid.get(&m.pid))?;
            let group = Group {
                provider: job.provider.clone(),
                model: job.model.clone(),
                app: false,
                numbered,
            };
            Some((id, group))
        })
        .collect()
}

/// The process tree a pid is in.
fn tree_of(s: &Snapshot, pid: u32) -> Option<Lifetime> {
    let trees = &s.agents.as_ref()?.trees;
    let root = trees.keys().find(|id| id.pid == pid);
    let inside = || {
        let mut all = trees.iter();
        all.find_map(|(id, (_, t))| t.members.iter().any(|m| m.pid == pid).then_some(id))
    };
    root.or_else(inside).copied()
}

/// A job inside another process has no tree of its own.
fn job_tree(s: &Snapshot, id: &str) -> Option<Lifetime> {
    tree_of(s, id.parse().ok()?)
}

/// The process tree of the selected job; None for any other row.
pub(super) fn picked_tree(s: &Snapshot) -> Option<Lifetime> {
    match s.view.selected.as_ref()? {
        Pick::Job(_, id) => job_tree(s, id),
        _ => None,
    }
}

/// The figures of these process trees together; None for no tree.
pub(super) fn total(s: &Snapshot, ids: impl IntoIterator<Item = Lifetime>) -> Option<Resources> {
    let frame = s.agents.as_ref()?;
    let mut sum = None;
    for id in ids {
        sum.get_or_insert_with(Resources::default)
            .add(&frame.trees[&id].1, s.load.get(&id.pid).copied());
    }
    sum
}

/// When a provider with nothing running was last seen.
pub(super) fn last_seen(s: &Snapshot, provider: &str) -> Option<String> {
    let titles = titles(s);
    let mine = s
        .recorded
        .iter()
        .filter(|a| titles[a.name.as_str()] == provider);
    let last = mine.map(|a| a.last_seen.as_str()).max()?;
    Some(match last.parse::<super::Time>() {
        Ok(t) => {
            let ago = crate::words::age(Some((s.now - t).num_seconds()));
            format!("last seen {ago} ago")
        }
        Err(_) => format!("last seen {}", label(last, 32)),
    })
}

/// Balance and pace come from readings recorded in the state dir; unknown
/// until something records them.
pub(super) fn reading(s: &Snapshot, provider: &str) -> (String, String) {
    if provider == OTHER {
        return ("-".into(), "-".into());
    }
    let read = usage(s, provider);
    let unknown = Usage::default();
    let row = read.unwrap_or(&unknown);
    let agent = provider.split(" (").next().unwrap_or(provider);
    let pace = if crate::agents::metered(agent) {
        // Pay as you go has no week to keep pace with.
        "-"
    } else if row.pace.is_empty() {
        "unknown"
    } else {
        row.pace
    };
    // How good the last reading was stands on the second line.
    let balance = match row.unavailable_since {
        Some(_) => "unknown".into(),
        None => row.balance(),
    };
    (balance, pace.to_owned())
}

pub(super) fn usage<'a>(s: &'a Snapshot, provider: &str) -> Option<&'a Usage> {
    s.readings.iter().find_map(|(agent, r)| {
        (provider == agent || provider.starts_with(&format!("{agent} ("))).then_some(r)
    })
}

/// How old a provider's reading is once that is over 20 minutes or its
/// newest probe failed, or the last good one when its window ended.
pub(super) fn reading_note(s: &Snapshot, provider: &str) -> Option<String> {
    let row = usage(s, provider)?;
    if row.unavailable_since.is_none() {
        return row.note(s.now);
    }
    let last = row.last_good.as_deref()?;
    let short = last.split_once(" at ").map_or(last, |(short, _)| short);
    Some(format!("last good: {short}"))
}

/// The cells of the selection and fold marks before a provider's name.
pub(super) fn marks(s: &Snapshot) -> usize {
    match (s.size, s.view.unicode) {
        ((0, _) | (_, 0), _) => 0,
        ((70.., _), false) => 5,
        _ => 3,
    }
}

/// The table's rows alone.
pub(super) fn rows(s: &Snapshot) -> Vec<Row> {
    table(s, &Now::of(s)).1
}

/// The providers the table shows, in its order.
fn providers(s: &Snapshot, now: &Now, order: &[Lifetime]) -> Vec<String> {
    let Now { jobs, groups } = now;
    let native = NATIVE.iter().filter_map(|a| feed::process_title(*a));
    let records = s.past();
    let names: BTreeSet<String> = native
        .chain([ROUTER])
        .map(str::to_owned)
        .chain(records.each().filter_map(|(name, past)| {
            // An old run alone brings no provider back.
            let kept = s.of_today(&past.ids) || usage(s, name).is_some();
            kept.then(|| name.clone())
        }))
        .chain(titles(s).into_values())
        .chain(jobs.iter().map(|j| j.provider.clone()))
        .chain(groups.values().map(|g| g.provider.clone()))
        .chain(s.zombies.iter().map(|z| zombie_provider(s, z)))
        .filter(|n| n.to_ascii_lowercase().contains(&s.view.filter))
        .collect();
    // One that the settings leave out shows only while something of it is
    // there: nothing that runs is hidden.
    let wanted = crate::settings::here().values("providers.show");
    let there = |n: &str| {
        jobs.iter().any(|j| j.provider == n)
            || groups.values().any(|g| g.provider == n)
            || s.zombies.iter().any(|z| zombie_provider(s, z) == n)
    };
    let names = names.into_iter().filter(|n| {
        wanted.is_none_or(|all| all.iter().any(|w| w == feed::provider(n))) || there(n)
    });
    // Running first, in the chosen order; then the idle ones by name.
    let mut names: Vec<_> = names.collect();
    names.sort_by_cached_key(|n| {
        let first = order.iter().position(|id| groups[id].provider == *n);
        // The other orders are of tasks alone: here it is by name, the
        // running ones first all the same.
        let first = match s.view.sort {
            keys::Sort::Cpu | keys::Sort::Memory | keys::Sort::Time => first,
            _ => first.map(|_| 0),
        };
        (first.unwrap_or(usize::MAX), n == OTHER)
    });
    names
}

/// A provider's name after its marks: `foldable` tells whether something is
/// under it and whether that is folded away; None in a print, which has
/// no marks to fold with.
fn title(s: &Snapshot, name: &str, selected: bool, foldable: Option<(bool, bool)>) -> String {
    let Some((children, folded)) = foldable else {
        return format!("{}{name}", if selected { "> " } else { "" });
    };
    let sign = match (children, folded, s.view.unicode) {
        (false, ..) => " ",
        (_, true, true) => "\u{25b8}",
        (_, false, true) => "\u{25be}",
        (_, true, false) => "+",
        (_, false, false) => "-",
    };
    let sign = match marks(s) {
        5 if children => format!("[{sign}]"),
        5 => "   ".into(),
        _ => sign.into(),
    };
    format!("{}{sign} {name}", if selected { ">" } else { " " })
}

/// The jobs of a provider by model, each with those under it.
type Families<'a> = BTreeMap<Option<&'a String>, Vec<order::Family<'a>>>;

/// What stands under a provider that is folded: a pause, and how many of what.
fn folded_lines(own: &Families, app: bool, ill: &[&crate::run::condition::Zombie]) -> Vec<String> {
    let many = |n: usize, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        _ => Some(format!("{n} {what}s")),
    };
    let jobs: Vec<_> = own.values().flatten().flatten().collect();
    let paused = jobs.iter().find(|j| j.state.starts_with("PAUSED"));
    let cold = jobs.iter().filter(|j| j.state == FROZEN && !j.inside());
    let cold = cold.count();
    let counts = [
        many(usize::from(app), "app"),
        many(own.keys().flatten().count(), "model"),
        many(jobs.len(), "job"),
        (cold > 0).then(|| format!("{cold} {FROZEN}")),
    ];
    let counts: Vec<_> = counts.into_iter().flatten().collect();
    let counts = [counts, zombies::counts(ill)].concat().join(", ");
    let paused = paused.map(|j| j.state.clone());
    paused.into_iter().chain([counts]).collect()
}

/// The table's head and its rows in screen order.
pub(super) fn table(s: &Snapshot, now: &Now) -> (Vec<String>, Vec<Row>) {
    let Now { jobs, groups } = now;
    let order = panes::sorted(s, groups.keys().copied().collect());
    let place = |job: &Run| {
        let pid = job.pid().filter(|_| !job.inside());
        let id = pid.and_then(|pid| tree_of(s, pid));
        let at = order.iter().position(|o| Some(*o) == id);
        at.unwrap_or(usize::MAX)
    };
    let records = s.past();
    let names = providers(s, now, &order);
    let sum = |keep: &dyn Fn(&Group) -> bool| {
        let ids = groups.iter().filter(|(_, g)| keep(g)).map(|(id, _)| *id);
        total(s, ids).map(|r| r.cells())
    };
    let width = panes::width(s.size);
    let readings: BTreeMap<_, _> = names.iter().map(|n| (n, reading(s, n))).collect();
    // No row's figures are wider than its provider's.
    let widest: Vec<_> = names
        .iter()
        .filter_map(|n| sum(&|g| g.provider == *n))
        .collect();
    let balances = readings.values().map(|r| r.0.as_str());
    let cols = Columns::new(width, balances, &widest, s.view.accounts.on());
    let mark = |pick: &Pick| s.view.selected.as_ref() == Some(pick);
    let mut rows = Vec::new();
    // A plain print has no keys to unfold with: it shows everything.
    let screen = s.size.0 > 0 && s.size.1 > 0;
    let base = marks(s);
    for name in &names {
        let pick = Pick::Provider(name.clone());
        let mut own = Families::new();
        for family in jobs.chunk_by(|_, next| next.depth > 0) {
            if family[0].provider == *name {
                let model = own.entry(family[0].model.as_ref()).or_default();
                model.push(family.iter().collect());
            }
        }
        let app = panes::app(s, name);
        let mine = |z: &&crate::run::condition::Zombie| zombie_provider(s, z) == *name;
        let ill: Vec<_> = s.zombies.iter().filter(mine).collect();
        let ended = s.ended_rows(records.of(name));
        let children = app.is_some() || !own.is_empty() || !ill.is_empty() || !ended.is_empty();
        let folded = screen && children && s.view.folded.contains(name);
        let mut lines = Vec::new();
        let sign = screen.then_some((children, folded));
        let title = title(s, name, mark(&pick), sign);
        let (balance, pace) = &readings[name];
        let totals = sum(&|g| g.provider == *name);
        let refresh = accounts::cell(s, name);
        cols.provider(
            &mut lines,
            &title,
            [balance, pace, &refresh],
            totals.as_ref(),
        );
        let excluded = records.left_out(name);
        if excluded > 0 {
            panes::indented(&mut lines, &format!("left out {excluded}"), base + 2, width);
        }
        if folded {
            for line in folded_lines(&own, app.is_some(), &ill) {
                panes::indented(&mut lines, &line, base + 2, width);
            }
        }
        let mut more = Vec::new();
        let idle = totals.is_none() && own.is_empty();
        let seen = idle.then(|| last_seen(s, name)).flatten();
        // Where the table has no room for that column.
        let next = (s.view.accounts.on() && !cols.refresh() && name != OTHER)
            .then(|| format!("refresh {refresh}"));
        let note = reading_note(s, name).filter(|note| {
            // The cell says it already.
            !(s.view.accounts.on() && accounts::aged(&refresh) && !note.contains(", "))
        });
        let notes: Vec<_> = note.into_iter().chain(next).chain(seen).collect();
        if !notes.is_empty() {
            panes::indented(&mut more, &notes.join("  "), base + 2, width);
        }
        // Admin mode: what the provider's agents send, receive and write.
        let mine = groups.iter().filter(|(_, g)| g.provider == *name);
        let pids = s.admin_members(mine.map(|(id, _)| *id));
        if let Some(line) = super::admin::rates(&s.admin, pids).filter(|_| totals.is_some()) {
            panes::indented(&mut more, &line, base + 2, width);
        }
        rows.push(Row {
            dim: false,
            pick,
            level: 0,
            children,
            lines,
            more,
        });
        if folded {
            continue;
        }
        let row = |pick, level, lines, more| Row {
            dim: matches!(&pick,Pick::Record(_,id)|Pick::Zombie(_,id) if s.strikes.has(id)),
            pick,
            level,
            children: false,
            lines,
            more,
        };
        // What just ended stands above the running ones of its block.
        let past = |rows: &mut Vec<Row>, numbered: bool| {
            for id in ended.iter().filter(|id| s.numbered(id) == numbered) {
                let pick = Pick::Record(name.clone(), id.to_string());
                let mut lines = s.record_lines(id, &ended, base + 2, width);
                if mark(&pick) {
                    select(&mut lines, base + 2);
                }
                rows.push(row(pick, 1, lines, Vec::new()));
            }
        };
        past(&mut rows, false);
        if !ill.is_empty() {
            let pick = Pick::Zombies(name.clone());
            let open = !screen || s.view.unfolded.contains(name);
            let mut lines = Vec::new();
            let line = zombies::counts(&ill).join("  ");
            panes::indented(&mut lines, &line, base + 2, width);
            if mark(&pick) {
                select(&mut lines, base + 2);
            }
            rows.push(row(pick, 1, lines, Vec::new()));
            for z in ill.iter().filter(|_| open) {
                let pick = Pick::Zombie(name.clone(), z.run.clone());
                let indent = base + 4;
                let mut lines = zombies::row(z, s, indent, &cols);
                if let Some(why) = s.strikes.why(&z.run) {
                    panes::indented(&mut lines, &label(&why, 520), indent + 2, width);
                }
                if mark(&pick) {
                    select(&mut lines, indent);
                }
                rows.push(row(pick, 2, lines, Vec::new()));
            }
        }
        if let Some((app, sum)) = app {
            let pick = Pick::App(name.clone());
            let mut lines = Vec::new();
            let at = base + 2;
            // Its figures stand under the table's headings, as the provider's
            // do; without a column for the processes, its name counts them.
            let title = match cols.counts() {
                true => app.to_owned(),
                false => format!("{app}  {}", procs::counted(sum.members)),
            };
            cols.model(
                &mut lines,
                &format!("{:at$}{title}", ""),
                Some(&sum.cells()),
            );
            if mark(&pick) {
                select(&mut lines, at);
            }
            rows.push(row(pick, 1, lines, Vec::new()));
        }
        let own: Vec<_> = own.into_iter().collect();
        let [plain, tasks] = order::blocks(&own, s.view.sort, s.view.reversed, place);
        let plain = plain.into_iter().map(|m| (false, Some(m)));
        let tasks = tasks.into_iter().map(|m| (true, Some(m)));
        for (numbered, block) in plain.chain([(true, None)]).chain(tasks) {
            let Some((model, families)) = block else {
                past(&mut rows, true);
                continue;
            };
            if let Some(model) = model {
                let pick = Pick::Model(name.clone(), model.clone(), numbered);
                let totals = sum(&|g| {
                    g.provider == *name && g.model.as_ref() == Some(model) && g.numbered == numbered
                });
                let mut lines = Vec::new();
                let at = base + 2;
                cols.model(&mut lines, &format!("{:at$}{model}", ""), totals.as_ref());
                if mark(&pick) {
                    select(&mut lines, at);
                }
                rows.push(row(pick, 1, lines, Vec::new()));
            }
            for job in families.into_iter().flatten() {
                let pick = Pick::Job(name.clone(), job.id.clone());
                let level = 1 + usize::from(model.is_some()) + job.depth;
                let indent = base + 2 * level;
                let (mut lines, mut more) = runs::row(job, &s.run_lines, indent, width);
                // Admin mode: the same of a task with processes of its own.
                let pids = job.pid().filter(|_| !job.inside());
                let pids = pids.map(|pid| s.admin_pids(pid)).unwrap_or_default();
                if let Some(line) = super::admin::rates(&s.admin, pids.clone())
                    && !pids.is_empty()
                {
                    panes::indented(&mut more, &line, indent + 2, width);
                }
                if mark(&pick) {
                    select(&mut lines, indent);
                }
                let mut line = row(pick, level, lines, more);
                if let Some(id) = s.job_record(job)
                    && let Some(why) = s.strikes.why(id)
                {
                    line.dim = true;
                    panes::indented(&mut line.lines, &label(&why, 520), indent + 2, width);
                }
                rows.push(line);
            }
        }
    }
    (cols.head(), rows)
}

#[cfg(test)]
#[path = "times_tests.rs"]
mod times_tests;

/// Put the selection mark in the two cells before a row's text.
fn select(lines: &mut [String], indent: usize) {
    let Some(first) = lines.first_mut() else {
        return;
    };
    match first.starts_with(&" ".repeat(indent)) {
        true => first.replace_range(indent - 2..indent - 1, ">"),
        // A screen too narrow for the indent.
        false => first.insert(0, '>'),
    }
}
