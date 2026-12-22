// SPDX-License-Identifier: BSD-3-Clause
//! The live table: one tree of providers, the models running now, their
//! jobs and each job's background agents. Every job is one row, and every
//! running process of an agent belongs to one. A model shows only while it
//! runs; the providers Aeon knows always show.
use super::{
    Snapshot, feed, hosted, label,
    origin::{self, Origin},
    panes::{self, Columns, Resources},
    procs,
    runs::{self, Run},
};
use crate::{Agent, Lifetime, agents::usage::Usage};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const ROUTER: &str = "OpenRouter";
/// Running, but of no provider Aeon knows; shown only when needed.
const OTHER: &str = "Other";

/// The agents with a client of their own that Aeon recognises.
const NATIVE: [Agent; 4] = [
    Agent::ClaudeCode,
    Agent::Codex,
    Agent::Grok,
    Agent::GeminiAg,
];

/// What a row stands for: what the selection holds between refreshes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Pick {
    Provider(String),
    Model(String, String),
    /// A provider's desktop app.
    App(String),
    /// Provider and job id.
    Job(String, String),
}

impl Pick {
    pub fn provider(&self) -> &str {
        match self {
            Pick::Provider(p) | Pick::Model(p, _) | Pick::App(p) | Pick::Job(p, _) => p,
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
}

/// The row a process tree belongs to.
struct Group {
    provider: String,
    model: Option<String>,
    app: bool,
}

fn titles(s: &Snapshot) -> BTreeMap<&str, String> {
    s.recorded
        .iter()
        .map(|a| {
            let title = feed::title(&a.row.client, &a.row.host, &a.row.name);
            (a.row.name.as_str(), title)
        })
        .collect()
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
            let line = feed::task_line(row, Some(r), idle.copied(), load.copied(), s.now);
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
    jobs
}

/// The rows each process tree's figures count in.
fn groups(s: &Snapshot, jobs: &[Run]) -> BTreeMap<Lifetime, Group> {
    let by_pid: BTreeMap<u32, &Run> = jobs
        .iter()
        .filter(|j| !j.inside())
        .filter_map(|j| Some((j.pid()?, j)))
        .collect();
    let trees = s.agents.iter().flat_map(|f| &f.trees);
    trees
        .filter_map(|(&id, (agent, tree))| {
            if procs::app_tree(tree, id) {
                let group = Group {
                    provider: feed::process_title(*agent).unwrap_or(OTHER).into(),
                    model: None,
                    app: true,
                };
                return Some((id, group));
            }
            let mut members = std::iter::once(id).chain(tree.members.iter().copied());
            let job = members.find_map(|m| by_pid.get(&m.pid))?;
            let group = Group {
                provider: job.provider.clone(),
                model: job.model.clone(),
                app: false,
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

/// The process trees of a row.
pub(super) fn trees(s: &Snapshot, pick: &Pick) -> Vec<Lifetime> {
    let wanted = |g: &Group| match pick {
        Pick::Provider(p) => g.provider == *p,
        Pick::Model(p, m) => g.provider == *p && g.model.as_ref() == Some(m),
        Pick::App(p) => g.provider == *p && g.app,
        Pick::Job(..) => false,
    };
    if let Pick::Job(_, id) = pick {
        // A job inside another process has no tree of its own.
        let pid = id.parse().ok();
        return pid.and_then(|pid| tree_of(s, pid)).into_iter().collect();
    }
    let groups = groups(s, &all(s));
    let ids = groups.into_iter().filter(|(_, g)| wanted(g));
    ids.map(|(id, _)| id).collect()
}

/// The process tree of the selected job; None for any other row.
pub(super) fn picked_tree(s: &Snapshot) -> Option<Lifetime> {
    let pick = s.view.selected.as_ref()?;
    matches!(pick, Pick::Job(..)).then(|| trees(s, pick).first().copied())?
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
        .filter(|a| titles[a.row.name.as_str()] == provider);
    let last = mine.map(|a| a.row.last_seen.as_str()).max()?;
    Some(match last.parse::<super::Time>() {
        Ok(t) => {
            let ago = super::age(Some((s.now - t).num_seconds()));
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

fn usage<'a>(s: &'a Snapshot, provider: &str) -> Option<&'a Usage> {
    s.readings.iter().find_map(|(agent, r)| {
        (provider == agent || provider.starts_with(&format!("{agent} ("))).then_some(r)
    })
}

/// How old a provider's reading is once that is over an hour or its newest
/// probe failed, or the last good one when its window ended.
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

/// The table's head and its rows in screen order.
pub(super) fn table(s: &Snapshot) -> (Vec<String>, Vec<Row>) {
    let jobs = all(s);
    let groups = groups(s, &jobs);
    let order = panes::sorted(s, groups.keys().copied().collect());
    let place = |job: &Run| {
        let pid = job.pid().filter(|_| !job.inside());
        let id = pid.and_then(|pid| tree_of(s, pid));
        let at = order.iter().position(|o| Some(*o) == id);
        at.unwrap_or(usize::MAX)
    };
    let native = NATIVE.iter().filter_map(|a| feed::process_title(*a));
    let names: BTreeSet<String> = native
        .chain([ROUTER])
        .map(str::to_owned)
        .chain(titles(s).into_values())
        .chain(jobs.iter().map(|j| j.provider.clone()))
        .chain(groups.values().map(|g| g.provider.clone()))
        .filter(|n| n.to_ascii_lowercase().contains(&s.view.filter))
        .collect();
    // Running first, in the chosen order; then the idle ones by name.
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_by_cached_key(|n| {
        let first = order.iter().position(|id| groups[id].provider == *n);
        (first.unwrap_or(usize::MAX), n == OTHER)
    });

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
    let cols = Columns::new(width, readings.values().map(|r| r.0.as_str()), &widest);
    let mark = |pick: &Pick| s.view.selected.as_ref() == Some(pick);
    let mut rows = Vec::new();
    // A plain print has no keys to unfold with: it shows everything.
    let screen = s.size.0 > 0 && s.size.1 > 0;
    let base = marks(s);
    for name in &names {
        let pick = Pick::Provider(name.clone());
        let mut own = BTreeMap::<Option<&String>, Vec<Vec<&Run>>>::new();
        for family in jobs.chunk_by(|_, next| next.depth > 0) {
            if family[0].provider == *name {
                let model = own.entry(family[0].model.as_ref()).or_default();
                model.push(family.iter().collect());
            }
        }
        let app = panes::app_line(s, name);
        let children = app.is_some() || !own.is_empty();
        let folded = screen && children && s.view.folded.contains(name);
        let mut lines = Vec::new();
        let selected = mark(&pick);
        let title = if screen {
            let sign = match (children, folded, s.view.unicode) {
                (false, ..) => " ",
                (_, true, true) => "\u{25b8}",
                (_, false, true) => "\u{25be}",
                (_, true, false) => "+",
                (_, false, false) => "-",
            };
            let sign = match base {
                5 if children => format!("[{sign}]"),
                5 => "   ".into(),
                _ => sign.into(),
            };
            format!("{}{sign} {name}", if selected { ">" } else { " " })
        } else {
            format!("{}{name}", if selected { "> " } else { "" })
        };
        let (balance, pace) = &readings[name];
        let totals = sum(&|g| g.provider == *name);
        cols.provider(&mut lines, &title, balance, pace, totals.as_ref());
        if folded {
            let many = |n: usize, what: &str| match n {
                0 => None,
                1 => Some(format!("1 {what}")),
                _ => Some(format!("{n} {what}s")),
            };
            let models = own.keys().flatten().count();
            let jobs = own.values().flatten().map(Vec::len).sum();
            let app = usize::from(app.is_some());
            let counts = [many(app, "app"), many(models, "model"), many(jobs, "job")];
            let counts: Vec<_> = counts.into_iter().flatten().collect();
            panes::indented(&mut lines, &counts.join(", "), base + 2, width);
        }
        let mut more = Vec::new();
        let idle = totals.is_none() && own.is_empty();
        let seen = idle.then(|| last_seen(s, name)).flatten();
        let notes: Vec<_> = reading_note(s, name).into_iter().chain(seen).collect();
        if !notes.is_empty() {
            panes::indented(&mut more, &notes.join("  "), base + 2, width);
        }
        rows.push(Row {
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
            pick,
            level,
            children: false,
            lines,
            more,
        };
        if let Some(line) = app {
            let pick = Pick::App(name.clone());
            let mut lines = Vec::new();
            panes::indented(&mut lines, &line, base + 2, width);
            if mark(&pick) {
                select(&mut lines, base + 2);
            }
            rows.push(row(pick, 1, lines, Vec::new()));
        }
        for (model, mut families) in own {
            families.sort_by_key(|f| place(f[0]));
            if let Some(model) = model {
                let pick = Pick::Model(name.clone(), model.clone());
                let totals = sum(&|g| g.provider == *name && g.model.as_ref() == Some(model));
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
                let (mut lines, more) = runs::row(job, &s.run_lines, indent, width);
                if mark(&pick) {
                    select(&mut lines, indent);
                }
                rows.push(row(pick, level, lines, more));
            }
        }
    }
    (cols.head(), rows)
}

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
