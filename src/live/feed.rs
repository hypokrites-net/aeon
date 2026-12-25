// SPDX-License-Identifier: BSD-3-Clause
//! What feeds the live view. Agent rows come from the instance store, live
//! work from its `live` rows (OS process events), idle time from OS activity
//! of each process tree, and what a run's events report from [`Events`].
//! Nothing here reads planning, a ledger or any path under the current
//! directory. Only recognised protocol values are shown (the profile's
//! "show only what is recognised"): see `docs/LIVE-FEED.md`.
use super::{Time, label};
use crate::{
    Frame, Lifetime,
    instances::{AgentRow, LiveRow, Store},
    words::age,
};
use std::{cell::OnceCell, collections::BTreeMap, sync::Arc};

/// Watchdog thresholds on OS idle time (owner, 2026-12-21).
pub(super) const QUIET_S: i64 = 600;
pub(super) const STALLED_S: i64 = 1800;

/// Read every recorded agent and live row from the store.
pub(super) fn read_store(store: &Store) -> std::io::Result<(Vec<AgentRow>, Vec<LiveRow>)> {
    Ok((store.agents()?, store.live()?))
}

/// A cost as the profile shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cost {
    Exact(f64),
    PlanShare(f64),
    Api(f64),
}

impl Cost {
    fn show(self) -> String {
        match self {
            Cost::Exact(v) => format!("${v:.2}"),
            Cost::PlanShare(v) => format!("≈${v:.2}"),
            Cost::Api(v) => format!("≈${v:.2} api"),
        }
    }
}

/// What a task's events reported. Every field is optional: an unreported
/// side shows `-`, an unrecognised stage shows nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reported {
    /// `metadata.liminal.project` (CloudEvents `lmproject`).
    pub project: Option<String>,
    /// The newest A2A TaskState or CDEvents type, as sent.
    pub stage: Option<String>,
    /// `gen_ai.usage.input_tokens` / `gen_ai.usage.output_tokens`.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost: Option<Cost>,
    /// Paused by a control signal (`liminal.paused` on a working task).
    pub paused: bool,
}

/// The state word: `paused` for a paused working run, else the stage past
/// working, else the watchdog's word from OS idle time.
pub(super) fn state_word(reported: Option<&Reported>, idle: Option<i64>) -> &'static str {
    let stage = reported.and_then(|r| stage(r.stage.as_deref()?));
    match (stage, idle) {
        (Some("working") | None, _) if reported.is_some_and(|r| r.paused) => "paused",
        (Some(s), _) if s != "working" => s,
        (_, Some(i)) => watchdog(i),
        (Some(s), None) => s,
        (None, None) => "",
    }
}

/// Ask the log about every live task.
pub(super) fn collect(log: &Events, live: &[LiveRow]) -> BTreeMap<String, Reported> {
    live.iter()
        .filter_map(|r| {
            let task = r.task.as_deref()?;
            Some((task.to_owned(), log.reported(task)?))
        })
        .collect()
}

/// The display word for a recognised A2A state or CDEvents type; None for
/// anything else (never a guess).
pub fn stage(raw: &str) -> Option<&'static str> {
    Some(match raw {
        "TASK_STATE_SUBMITTED" => "submitted",
        "TASK_STATE_WORKING" => "working",
        "TASK_STATE_INPUT_REQUIRED" => "input-required",
        "TASK_STATE_AUTH_REQUIRED" => "auth-required",
        "TASK_STATE_COMPLETED" => "completed",
        "TASK_STATE_REJECTED" => "rejected",
        "TASK_STATE_FAILED" | "TASK_STATE_CANCELED" => "failed",
        "dev.cdevents.change.created.0.4.0" | "dev.cdevents.change.updated.0.3.0" => {
            "finished-unreviewed"
        }
        "dev.cdevents.testcaserun.started.0.3.0" => "reviewing",
        "dev.cdevents.testcaserun.finished.0.3.0" | "dev.cdevents.change.reviewed.0.3.0" => {
            "reviewed"
        }
        "dev.cdevents.change.merged.0.3.0" => "landed",
        // A display word the protocol recogniser already produced.
        shown => return SHOWN.iter().copied().find(|w| *w == shown),
    })
}

const SHOWN: [&str; 13] = [
    "submitted",
    "working",
    "input-required",
    "auth-required",
    "completed",
    "rejected",
    "failed",
    "finished-unreviewed",
    "reviewing",
    "reviewed",
    "landed",
    "superseded",
    "lost",
];

/// The event log: `events.jsonl` in the state dir, CloudEvents
/// recognised by `protocol::recognise`, the project from `lmproject`.
#[derive(Default)]
pub struct Events {
    rows: BTreeMap<String, crate::protocol::recognise::Row>,
    projects: BTreeMap<String, String>,
    /// `lmpid`: the OS pid of the process hosting a task in-process.
    hosts: BTreeMap<String, u32>,
    /// Every run the events tell of, as records.db folds them.
    runs: BTreeMap<String, crate::ledger::own::Run>,
    facts: OnceCell<Arc<crate::ledger::own::Facts>>,
}

impl Events {
    pub fn from_events(events: &[serde_json::Value]) -> Self {
        let mut projects = BTreeMap::new();
        let mut hosts = BTreeMap::new();
        for e in events {
            let Some(t) = e["lmtask"].as_str() else {
                continue;
            };
            if let Some(p) = e["lmproject"].as_str() {
                projects.insert(t.to_owned(), p.to_owned());
            }
            // A CloudEvents extension value is a string; a number is taken too.
            let pid = match &e["lmpid"] {
                serde_json::Value::String(s) => s.parse::<u32>().ok(),
                v => v.as_u64().and_then(|n| u32::try_from(n).ok()),
            };
            if let Some(pid) = pid.filter(|&p| p != 0) {
                hosts.insert(t.to_owned(), pid);
            }
        }
        Self {
            rows: crate::protocol::recognise::rows(events),
            projects,
            hosts,
            runs: crate::ledger::own::runs(events),
            facts: OnceCell::new(),
        }
    }

    /// How each run ended, whether or not its process still runs, for a
    /// state dir without current tables.
    pub(super) fn facts(&self) -> &Arc<crate::ledger::own::Facts> {
        let read = || Arc::new(crate::ledger::own::facts_of(&self.runs));
        self.facts.get_or_init(read)
    }

    /// Read the log of the state dir `root`; a missing log reports nothing.
    pub fn read(root: &std::path::Path) -> Self {
        crate::ledger::source::events(root)
            .map(|e| Self::from_events(&e))
            .unwrap_or_default()
    }
}

impl Events {
    /// Task ids per hosting pid, from `lmpid`.
    pub fn hosted(&self) -> BTreeMap<u32, Vec<String>> {
        let mut out = BTreeMap::<u32, Vec<String>>::new();
        for (task, &pid) in &self.hosts {
            out.entry(pid).or_default().push(task.clone());
        }
        out
    }

    /// What the events of this task say; None when there are none.
    pub fn reported(&self, task: &str) -> Option<Reported> {
        let project = self.projects.get(task).cloned();
        let Some(row) = self.rows.get(task) else {
            return project.map(|p| Reported {
                project: Some(p),
                ..Default::default()
            });
        };
        let cost = row.cost_usd.and_then(|v| match row.cost_kind.as_deref()? {
            "exact" => Some(Cost::Exact(v)),
            "plan-share" => Some(Cost::PlanShare(v)),
            "api-estimate" => Some(Cost::Api(v)),
            _ => None,
        });
        Some(Reported {
            project,
            stage: row.stage.clone(),
            input_tokens: row.input,
            output_tokens: row.output,
            cost,
            paused: row.paused,
        })
    }
}

/// OS activity per process tree: the time its counters last moved.
#[derive(Debug, Default)]
pub(super) struct Watch(BTreeMap<Lifetime, (u128, Time)>, BTreeMap<Lifetime, Time>);

fn activity(tree: &crate::Tree) -> u128 {
    // CPU time, open resources and sockets: any change is activity.
    tree.cpu_ticks.value.unwrap_or_default()
        + tree.open_resources.value.unwrap_or_default()
        + tree.sockets.value.as_ref().map_or(0, |s| s.len() as u128)
        + tree.members.len() as u128
}

impl Watch {
    pub fn observe(&mut self, frame: &Frame, now: Time) {
        self.0.retain(|id, _| frame.trees.contains_key(id));
        let members: std::collections::BTreeSet<_> = frame
            .trees
            .values()
            .flat_map(|(_, t)| t.processes.iter().map(|m| m.id))
            .collect();
        self.1.retain(|id, _| members.contains(id));
        for id in members {
            self.1.entry(id).or_insert(now);
        }
        for (id, (_, tree)) in &frame.trees {
            let n = activity(tree);
            match self.0.get_mut(id) {
                Some((c, _)) if *c == n => {}
                Some(e) => *e = (n, now),
                None => {
                    self.0.insert(*id, (n, now));
                }
            }
        }
    }

    /// Seconds since each sampled process was first seen, per pid.
    pub fn ages(&self, now: Time) -> BTreeMap<u32, i64> {
        self.1
            .iter()
            .map(|(id, t)| (id.pid, (now - *t).num_seconds().max(0)))
            .collect()
    }

    /// Seconds since activity, per root pid.
    pub fn idle(&self, now: Time) -> BTreeMap<u32, i64> {
        self.0
            .iter()
            .map(|(id, (_, t))| (id.pid, (now - *t).num_seconds().max(0)))
            .collect()
    }
}

/// The watchdog word from OS idle seconds.
pub(super) fn watchdog(idle: i64) -> &'static str {
    if idle >= STALLED_S {
        "stalled"
    } else if idle >= QUIET_S {
        "quiet"
    } else {
        "running"
    }
}

/// The provider title: OpenRouter for what it serves, by the host or, where
/// the store does not know that, by the agent; else from the client.
pub(super) fn title(client: &str, host: &str, agent: &str) -> String {
    if host == "openrouter" || crate::agents::metered(agent) {
        return super::jobs::ROUTER.into();
    }
    match client {
        "claude" => "Claude (Anthropic)".into(),
        "codex" => "Codex (OpenAI)".into(),
        "grok" => "Grok (xAI)".into(),
        "agy" | "gemini" => "Gemini-AG (Google)".into(),
        _ => label(agent, 32),
    }
}

/// The title of a process tree recognised by image only.
pub(super) fn process_title(agent: crate::Agent) -> Option<&'static str> {
    Some(match agent {
        crate::Agent::ClaudeCode => "Claude (Anthropic)",
        crate::Agent::Codex => "Codex (OpenAI)",
        crate::Agent::Grok => "Grok (xAI)",
        crate::Agent::GeminiAg | crate::Agent::GeminiCli => "Gemini-AG (Google)",
        crate::Agent::Other => return None,
    })
}

/// The provider with this title as the settings call it.
pub(super) fn provider(title: &str) -> &'static str {
    let is = |agent| process_title(agent) == Some(title);
    match title {
        super::jobs::ROUTER => "openrouter",
        _ if is(crate::Agent::ClaudeCode) => "claude",
        _ if is(crate::Agent::Codex) => "codex",
        _ if is(crate::Agent::GeminiAg) => "gemini",
        _ if is(crate::Agent::Grok) => "grok",
        _ => "others",
    }
}

/// The providers whose account Aeon reads by itself, each with the setting
/// that says how often.
pub(super) fn minutes() -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        (crate::Agent::Codex, "screen.minutes-codex"),
        (crate::Agent::GeminiAg, "screen.minutes-gemini"),
        (crate::Agent::Grok, "screen.minutes-grok"),
    ]
    .into_iter()
    .filter_map(|(agent, name)| Some((process_title(agent)?, name)))
}

/// `Agent·model·effort`; what was not reported is said in words.
pub(super) fn name(agent: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let agent = label(agent, 32);
    let tail = |m: &str| label(m.rsplit('/').next().unwrap_or(m), 64);
    match (model.map(tail), effort.map(|e| label(e, 32))) {
        (Some(m), Some(e)) => format!("{agent}·{m}·{e}"),
        (Some(m), None) => format!("{agent}·{m}·effort not reported"),
        (None, Some(e)) => format!("{agent}·model not reported·{e}"),
        (None, None) => format!("{agent}·model not reported"),
    }
}

/// The model row's name, only when both model and effort are known.
pub(super) fn pair(agent: &str, model: Option<&str>, effort: Option<&str>) -> Option<String> {
    (model.is_some() && effort.is_some()).then(|| name(agent, model, effort))
}

/// `model·effort` without the agent, for a row that already stands under it.
pub(super) fn short(model: Option<&str>, effort: Option<&str>) -> Option<String> {
    let tail = model?.rsplit('/').next()?;
    let tail = label(tail.strip_prefix("claude-").unwrap_or(tail), 64);
    Some(match effort {
        Some(e) => format!("{tail}·{}", label(e, 32)),
        None => tail,
    })
}

/// [`name`] of a live row.
pub(super) fn who(row: &LiveRow) -> String {
    name(&row.agent, row.model.as_deref(), row.effort.as_deref())
}

/// The worker line: `TASK::PROJECT  state  elapsed  idle  load  tokens I:O  cost`.
pub(super) fn task_line(
    row: &LiveRow,
    reported: Option<&Reported>,
    idle: Option<i64>,
    load: Option<[f64; 3]>,
    now: Time,
) -> String {
    let task = row.task.as_deref().unwrap_or("-");
    let project = reported.and_then(|r| r.project.as_deref());
    let id = match project {
        Some(p) => format!("{}::{}", label(task, 24), label(p, 24)),
        None => label(task, 24),
    };
    let state = state_word(reported, idle);
    let side = |v: Option<u64>| v.map_or("-".into(), |n| n.to_string());
    let tokens = format!(
        "{}:{}",
        side(reported.and_then(|r| r.input_tokens)),
        side(reported.and_then(|r| r.output_tokens))
    );
    let cost = reported.and_then(|r| r.cost).map_or("-".into(), Cost::show);
    let began = row.start.parse::<Time>().ok();
    format!(
        "    {id}  {state}  {}  idle {}  {}  tokens {tokens}  cost {cost}",
        age(began.map(|t| (now - t).num_seconds())),
        age(idle),
        super::load::show(load)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_counts_a_day_of_every_task_and_says_when_none_reports() {
        use crate::protocol::{a2a::STATUS_TYPE, cdevents::CHANGE_MERGED};
        let now: Time = "2026-12-17T20:00:00Z".parse().unwrap();
        let status = |task: &str, state: &str, time: &str| {
            serde_json::json!({"type": STATUS_TYPE, "lmtask": task, "time": time,
                "data": {"status": {"state": state}}})
        };
        let merged = |task: &str, time: &str| serde_json::json!({"type": CHANGE_MERGED, "lmtask": task, "time": time, "data": {}});
        let today = "2026-12-17T00:00:00Z";
        // The day is that of the clock on the screen, which is UTC.
        let before = "2026-12-16T23:59:59Z";
        let show = |log: &[serde_json::Value]| {
            let events = Events::from_events(log);
            let day = events.facts().split(&Default::default()).day(now);
            let words = day.words().into_iter().map(|(_, word)| word);
            words.collect::<Vec<_>>().join("  ")
        };
        let mut log = vec![
            status("T1", "TASK_STATE_FAILED", today),
            status("T2", "TASK_STATE_FAILED", before),
            status("T3", "TASK_STATE_COMPLETED", today),
        ];
        assert_eq!(show(&log), "landed not reported  failed 1");
        log.push(merged("T4", before));
        assert_eq!(show(&log), "landed 0  failed 1");
        // No process of T3 has to run for its landing to count.
        log.push(merged("T3", today));
        assert_eq!(show(&log), "landed 1  failed 1");
        assert_eq!(show(&[]), "landed not reported  failed not reported");
    }

    #[test]
    fn unknown_parts_of_a_name_are_said_in_words() {
        assert_eq!(name("A", Some("x/m"), Some("low")), "A·m·low");
        assert_eq!(name("A", Some("m"), None), "A·m·effort not reported");
        assert_eq!(name("A", None, Some("low")), "A·model not reported·low");
        assert_eq!(name("A", None, None), "A·model not reported");
    }

    #[test]
    fn a_paused_run_shows_paused() {
        let paused = Reported {
            stage: Some("TASK_STATE_WORKING".into()),
            paused: true,
            ..Default::default()
        };
        assert_eq!(state_word(Some(&paused), Some(3600)), "paused");
        let resumed = Reported {
            paused: false,
            ..paused.clone()
        };
        assert_eq!(state_word(Some(&resumed), Some(0)), "running");
        let done = Reported {
            stage: Some("TASK_STATE_COMPLETED".into()),
            ..paused
        };
        assert_eq!(state_word(Some(&done), None), "completed");
        assert_eq!(state_word(None, None), "");
    }

    #[test]
    fn recognises_only_profile_states() {
        assert_eq!(stage("TASK_STATE_INPUT_REQUIRED"), Some("input-required"));
        assert_eq!(stage("TASK_STATE_CANCELED"), Some("failed"));
        assert_eq!(
            stage("dev.cdevents.change.created.0.4.0"),
            Some("finished-unreviewed")
        );
        // The protocol's reader looked at the reason already.
        assert_eq!(stage("superseded"), Some("superseded"));
        assert_eq!(stage("dev.cdevents.change.abandoned.0.3.0"), None);
        assert_eq!(stage("TASK_STATE_UNSPECIFIED"), None);
        assert_eq!(stage("dev.cdevents.change.created.9.9.9"), None);
        assert_eq!(stage("finished"), None);
    }

    #[test]
    fn watchdog_is_judged_from_os_idle() {
        let mut w = Watch::default();
        let mut frame = Frame::default();
        let id = Lifetime {
            boot: 0,
            pid: 7,
            start: 1,
        };
        let mut tree = crate::Tree::default();
        tree.cpu_ticks.value = Some(1);
        frame.trees.insert(id, (crate::Agent::Codex, tree));
        let t0: Time = "2026-12-17T11:00:00Z".parse().unwrap();
        w.observe(&frame, t0);
        let t1 = t0 + chrono::Duration::minutes(15);
        w.observe(&frame, t1);
        assert_eq!(w.idle(t1)[&7], 900);
        assert_eq!(watchdog(900), "quiet");
        frame.trees.get_mut(&id).unwrap().1.cpu_ticks.value = Some(2);
        w.observe(&frame, t1);
        assert_eq!(w.idle(t1)[&7], 0);
        assert_eq!(watchdog(0), "running");
        assert_eq!(watchdog(1800), "stalled");
        frame.trees.clear();
        w.observe(&frame, t1);
        assert!(w.idle(t1).is_empty());
    }

    #[test]
    fn task_line_shows_task_project_and_io_tokens() {
        let row = LiveRow {
            pid: 7,
            agent: "Codex".into(),
            model: None,
            effort: None,
            task: Some("T1347q".into()),
            start: "2026-12-17T11:58:26Z".into(),
            cwd: None,
        };
        let now = "2026-12-17T12:00:00Z".parse().unwrap();
        let r = Reported {
            project: Some("Zeta".into()),
            stage: Some("dev.cdevents.change.created.0.4.0".into()),
            input_tokens: Some(251004),
            output_tokens: Some(52873),
            ..Default::default()
        };
        assert_eq!(
            task_line(&row, Some(&r), Some(75), Some([0.42, 0.31, 0.18]), now),
            "    T1347q::Zeta  finished-unreviewed  1m34s  idle 1m15s  load 0.42 0.31 0.18  tokens 251004:52873  cost -"
        );
        let r = Reported {
            stage: Some("TASK_STATE_WORKING".into()),
            input_tokens: Some(5),
            cost: Some(Cost::Exact(0.42)),
            ..Default::default()
        };
        assert_eq!(
            task_line(&row, Some(&r), Some(700), None, now),
            "    T1347q  quiet  1m34s  idle 11m40s  load -  tokens 5:-  cost $0.42"
        );
        let r = Reported {
            stage: Some("bogus".into()),
            ..Default::default()
        };
        assert_eq!(
            task_line(&row, Some(&r), None, None, now),
            "    T1347q    1m34s  idle -  load -  tokens -:-  cost -"
        );
    }
}
