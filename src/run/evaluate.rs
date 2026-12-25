// SPDX-License-Identifier: BSD-3-Clause
//! What the log of a run says of it: its state, its figures, and what it did
//! that the policy flags. `aeon runs`, `watch`, `stop` and `signal`, the live
//! view and the MCP server all read a run log here.
use super::condition::{self, Machine, clock};
use super::log::{self, Follow, ModelTotals, millis};
use super::policy::{self, Evidence, Flag, Policy, Quotas, Spend};
use super::watchdog::{Limits, State};
use crate::names::agent_name;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// The run a log is about, fed row by row. A log begun again is another run.
#[derive(Default)]
pub(super) struct Run {
    pub id: String,
    agent: String,
    task: String,
    cwd: String,
    /// What a stop and a signal ask it by.
    pub control: u64,
    start: u64,
    last_output: u64,
    progress: Option<u64>,
    pub limits: Limits,
    reviewed: bool,
    stalled: bool,
    ended_at: Option<u64>,
    /// None while it has no end.
    pub duration: Option<u64>,
    exit: Option<i64>,
    pids: BTreeSet<u64>,
    cpu: Option<u64>,
    peak: Option<u64>,
    spend: Spend,
    calls: ModelTotals,
    patterns: Vec<String>,
    /// What its rows show; the flags that depend on the time are not here.
    flags: BTreeMap<Flag, Evidence>,
    /// Who asked for its stop, and what came of it.
    pub stop: Option<(String, String)>,
    paused: bool,
    paused_ms: u64,
    /// Since when it is paused now.
    paused_at: Option<u64>,
    /// Since when it sleeps ([`super::hibernate`]), and how long it slept
    /// before: its clocks stood still, and `start` moved by as much.
    asleep_at: Option<u64>,
    slept_ms: u64,
    /// What it answered to a signal, by the ID of the request.
    pub answers: BTreeMap<String, String>,
}

impl Run {
    pub fn apply(&mut self, a: &Value, p: &Policy, line: usize) {
        let text = |key: &str| a[key].as_str().unwrap_or_default().to_owned();
        let time = a["ts"].as_str().and_then(millis);
        let kind = a["type"].as_str().unwrap_or_default();
        // The Aeon that wakes a sleeping run may wait for a pause to end: the
        // run is the same, and sleeps on.
        let waker = kind == "waiting" && self.asleep_at.is_some() && a["run_id"] == self.id;
        if matches!(kind, "start" | "waiting") && !waker {
            let sort = |key: &str, else_: &'static str| a[key].as_str().unwrap_or(else_).to_owned();
            *self = Self {
                paused: kind == "waiting",
                paused_at: time.filter(|_| kind == "waiting"),
                id: text("run_id"),
                agent: text("agent"),
                task: text("task"),
                cwd: text("cwd"),
                control: a["control"].as_u64().unwrap_or_default(),
                start: time.unwrap_or_else(clock),
                limits: Limits::lookup(&sort("role", "code"), &sort("size", "medium"))
                    .unwrap_or_default(),
                patterns: log::texts(&a["error_patterns"]),
                ..Self::default()
            };
            if a["probation"] == true {
                self.limits.probation = true;
                self.flags.entry("review_required").or_default();
            }
        }
        if self.id.is_empty() || a["run_id"] != self.id {
            return;
        }
        let mut seen = Vec::new();
        match kind {
            "start" | "proc_start" => {
                if kind == "proc_start" {
                    self.pids.extend(a["pid"].as_u64());
                }
                if policy::forbidden(a, &p.forbidden_commands) {
                    seen.push(("forbidden_command", json!({"line":line,"type":kind})));
                }
            }
            "net" if p.no_network_agents.contains(&self.agent) => {
                seen.push(("network", json!({"line":line,"type":kind})));
            }
            "file" if a["op"] == "write" && !self.cwd.is_empty() => {
                if a["path"].is_string() && !policy::inside(&self.cwd, &text("path")) {
                    let evidence = json!({"line":line,"type":kind,"op":"write"});
                    seen.push(("outside_worktree", evidence));
                }
            }
            "sample" | "resources" => {
                let output = a["last_output_ms"].as_u64();
                self.last_output = self.last_output.max(output.unwrap_or_default());
                let cpu = a["cpu_ms"].as_u64();
                if let Some(last) = a["last_progress"].as_str().and_then(millis) {
                    self.progress = Some(last);
                } else if !self.stalled && cpu > self.cpu && cpu != Some(0) {
                    self.progress = time.or(self.progress);
                }
                self.stalled |= a["state"] == "stalled";
                self.cpu = cpu;
                self.peak = a["peak_memory"].as_u64();
            }
            "stop" => {
                self.stop = Some((text("requested_by"), text("outcome")));
            }
            "signal" => {
                if let Some(id) = a["id"].as_str() {
                    self.answers.insert(id.into(), text("outcome"));
                }
                self.paused |= a["outcome"] == "paused";
                if a["outcome"] == "paused" {
                    self.paused_at = self.paused_at.or(time);
                }
                if let Some(ms) = a["paused_ms"].as_u64() {
                    self.paused = false;
                    self.paused_at = None;
                    self.paused_ms = self.paused_ms.saturating_add(ms);
                    // As its watchdog does: the pause counts against no clock.
                    self.progress = Some(self.last().saturating_add(ms));
                }
            }
            "verdict" => self.reviewed |= a["verdict"].is_string(),
            // Who stops it now asks the Aeon that waits to wake it.
            "waiting" if waker => self.control = a["control"].as_u64().unwrap_or(self.control),
            "hibernated" => {
                self.paused = false;
                if let Some((at, end)) = self.paused_at.take().zip(time) {
                    self.paused_ms = self.paused_ms.saturating_add(end.saturating_sub(at));
                }
                self.asleep_at = Some(time.unwrap_or_else(|| self.last()));
                // Its processes were ended for the sleep, the run was not.
                self.stop = None;
            }
            "woken" => {
                if let Some(since) = self.asleep_at.take() {
                    let slept = time.unwrap_or(since).saturating_sub(since);
                    self.slept_ms = self.slept_ms.saturating_add(slept);
                    // No clock of it counted the sleep.
                    self.start = self.start.saturating_add(slept);
                    self.progress = time.or(self.progress);
                    // Nor is it silent for the time it ran before.
                    self.last_output = self.last_output.max(time.unwrap_or_default());
                }
                self.control = a["control"].as_u64().unwrap_or_default();
            }
            "end" => {
                self.asleep_at = None;
                self.paused = false;
                // A pause that its end cut short lasted until then.
                if let Some((at, end)) = self.paused_at.take().zip(time) {
                    self.paused_ms = self.paused_ms.saturating_add(end.saturating_sub(at));
                }
                self.ended_at = time;
                self.watchdog_end(a);
                self.duration = Some(a["duration_ms"].as_u64().unwrap_or_default());
                self.exit = a["exit_code"].as_i64();
                for key in ["timed_out", "stopped"] {
                    if a[key] == true {
                        self.flags.entry(key).or_default();
                    }
                }
            }
            _ => self.calls.add(a),
        }
        self.spend.apply(kind, a);
        if let Some(over) = self.spend.over(p) {
            seen.push(("spend_cap", over));
        }
        for (flag, evidence) in seen {
            let evidence = (time, Some(evidence));
            self.flags.entry(flag).or_insert(evidence);
        }
    }

    /// A stop by its watchdog, from the end in its log or in its ledger.
    fn watchdog_end(&mut self, end: &Value) {
        let reason = end["reason"].as_str().unwrap_or_default();
        // Older versions wrote "stall" for the first one.
        if reason == "stall" || reason.starts_with("stalled:") || reason.starts_with("looping:") {
            self.stalled = true;
            let last = end["last_progress"].as_str().and_then(millis);
            self.progress = last.or(self.progress);
        }
    }

    /// It ended because it was asked to.
    pub fn stopped(&self) -> bool {
        self.flags.contains_key("stopped")
    }

    fn elapsed(&self, now: u64) -> u64 {
        // While it sleeps its clock stands where it fell asleep.
        let now = self.asleep_at.unwrap_or(now);
        self.duration
            .unwrap_or_else(|| now.saturating_sub(self.start))
    }

    /// It sleeps: its processes were ended to go on later.
    pub fn asleep(&self) -> bool {
        self.asleep_at.is_some() && self.duration.is_none()
    }

    /// How long it was paused or frozen so far, the pause of now included.
    fn paused_for(&self, now: u64) -> u64 {
        let open = self.paused_at.map_or(0, |at| now.saturating_sub(at));
        self.paused_ms.saturating_add(open).min(self.elapsed(now))
    }

    /// Its last sign of work.
    fn last(&self) -> u64 {
        let progress = self.progress.unwrap_or(self.start);
        progress.max(self.last_output).max(self.start)
    }

    pub fn state(&self, now: u64) -> &'static str {
        let Some(duration) = self.duration else {
            if self.asleep_at.is_some() {
                return "hibernated";
            }
            if self.paused {
                return "paused";
            }
            if self.stalled {
                return "stalled";
            }
            let since = |ms: u64| ms.saturating_sub(self.paused_ms);
            let state = self
                .limits
                .state(since(self.elapsed(now)), since(self.last() - self.start));
            return state.name();
        };
        if self.stalled {
            "stalled"
        } else if self.stopped() {
            "stopped"
        } else {
            let end = self.ended_at.unwrap_or(self.start.saturating_add(duration));
            State::ended(self.exit, self.reviewed, now.saturating_sub(end)).name()
        }
    }

    /// Look once at what the ended run printed: all of it errors?
    fn read_output(&mut self, dir: &Path) {
        if self.duration.is_none() || self.patterns.is_empty() {
            return;
        }
        let patterns = std::mem::take(&mut self.patterns);
        let plain = OUTPUTS
            .iter()
            .all(|name| match dir.join(name).symlink_metadata() {
                Ok(m) => m.is_file(),
                Err(e) => e.kind() == io::ErrorKind::NotFound,
            });
        if plain && self.calls.only_errors(dir, &patterns).unwrap_or(false) {
            self.flags.entry("all_model_calls_failed").or_default();
        }
    }

    /// Its flags now, with those that depend on the time.
    fn flags(&self, dir: &Path, p: &Policy, quotas: &Quotas, now: u64) -> BTreeMap<Flag, Evidence> {
        let mut flags = self.flags.clone();
        let elapsed = self.elapsed(now);
        if let Some(n) = p.max_duration_minutes
            && elapsed > n.saturating_mul(60_000)
        {
            let evidence = json!({"elapsed_ms":elapsed,"max_duration_minutes":n});
            flags.insert("duration_cap", (None, Some(evidence)));
        }
        if let Some(n) = p.idle_minutes
            && !self.stopped()
        {
            let written = OUTPUTS.iter().filter_map(|name| {
                let meta = dir.join(name).symlink_metadata().ok()?;
                let written = meta.is_file() && meta.len() > 0;
                written.then(|| meta.modified().ok()).flatten()
            });
            let last = written.map(log::epoch).max().unwrap_or_default();
            let last = last.max(self.start).max(self.last_output);
            let silence = self.start.saturating_add(elapsed).saturating_sub(last);
            if silence / 60_000 >= n {
                let evidence = json!({"silence_ms":silence,"idle_minutes":n});
                flags.insert("no_output", (None, Some(evidence)));
            }
        }
        if let Some(over) = quotas.over(&self.id, &self.agent, self.ended_at, p) {
            flags.insert("quota_cap", over);
        }
        flags
    }

    /// The run as one row of `aeon runs`.
    fn row(&self, flags: &BTreeMap<Flag, Evidence>, now: u64) -> Value {
        let elapsed = self.elapsed(now);
        let agent = agent_name(&self.agent);
        let ended = self
            .ended_at
            .unwrap_or_else(|| self.start.saturating_add(elapsed));
        let details = flags.iter().map(|(flag, (time, evidence))| {
            let source = || json!({"source":"actions.jsonl","run_id":self.id});
            let evidence = evidence.clone().unwrap_or_else(source);
            json!({"schema":1,"event":"flag","ts":log::stamp(time.unwrap_or(ended)),
                "run_id":self.id,"agent":agent,"task":self.task,"flag":flag,"kind":flag,
                "evidence":evidence})
        });
        let mut row = json!({"schema":1,"agent":agent,"task":self.task,"run_id":self.id,
            "state":self.state(now),"elapsed_ms":elapsed,"process_count":self.pids.len(),
            "cpu_ms":self.cpu,"peak_memory":self.peak,"exit_code":self.exit,
            "last_progress":log::stamp(self.last()),
            "flags":flags.keys().collect::<Vec<_>>(),"flag_details":details.collect::<Vec<_>>()});
        // Beside `elapsed_ms`, the whole time: what of it was run, and what
        // was pause or freeze.
        let paused = self.paused_for(now);
        row["paused_ms"] = paused.into();
        row["running_ms"] = elapsed.saturating_sub(paused).into();
        // Only a run that slept says so: the sleep is in none of the others.
        let asleep = self.asleep_at.map(|at| now.saturating_sub(at));
        if self.slept_ms > 0 || asleep.is_some() {
            row["slept_ms"] = self.slept_ms.saturating_add(asleep.unwrap_or(0)).into();
        }
        if let Some((by, outcome)) = &self.stop
            && !by.is_empty()
        {
            row["requested_by"] = by.as_str().into();
            row["stop_outcome"] = outcome.as_str().into();
        }
        row
    }
}

/// The name of a run log.
pub(crate) const LOG: &str = "actions.jsonl";

const OUTPUTS: [&str; 2] = ["stdout.log", "stderr.log"];

/// The most of a run's own ledger that is looked into.
const MAX_LEDGER: u64 = 8 * 1024 * 1024;

/// One run log, read on from where the last look ended.
#[derive(Default)]
pub(super) struct Tail {
    pub follow: Follow,
    pub run: Run,
    /// How long the run's ledger was when it was looked into.
    ledger: Option<u64>,
    /// The flags that are in `flags.jsonl`.
    recorded: BTreeSet<String>,
    /// The state `watch` printed last, and whether the quota was used up.
    printed: Option<(&'static str, bool)>,
}

impl Tail {
    /// The log in `dir`, for [`Self::next`].
    pub fn open(&mut self, dir: &Path) -> io::Result<BufReader<File>> {
        let (reader, same) = self.follow.open(dir)?;
        if !same {
            *self = Self::default();
        }
        Ok(reader)
    }

    /// The next row of the run, taken in.
    pub fn next(&mut self, log: &mut BufReader<File>, p: &Policy) -> io::Result<Option<Value>> {
        while let Some(row) = self.follow.next(log)? {
            if row["schema"] != 1 || !row["type"].is_string() || !row["run_id"].is_string() {
                continue;
            }
            if row["type"] == "start" {
                self.ledger = None;
                self.recorded.clear();
                self.printed = None;
            }
            self.run.apply(&row, p, self.follow.line);
            if row["run_id"] == self.run.id {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }

    /// Take in all that was added to the log.
    pub fn read(&mut self, dir: &Path, p: &Policy) -> io::Result<()> {
        let mut log = self.open(dir)?;
        while self.next(&mut log, p)?.is_some() {}
        Ok(())
    }

    /// Only the run's own ledger may know a verdict, or a stop by the watchdog
    /// that has no last sample.
    fn look_up(&mut self, dir: &Path) -> io::Result<()> {
        let stop = self.run.exit == Some(-1) && !self.run.stalled;
        if !stop && (self.run.exit != Some(0) || self.run.reviewed) {
            return Ok(());
        }
        let path = dir.join("ledger.jsonl");
        let length = match path.symlink_metadata() {
            Ok(m) if m.is_file() && m.len() <= MAX_LEDGER => m.len(),
            _ => return Ok(()),
        };
        if self.ledger == Some(length) {
            return Ok(());
        }
        let ledger = crate::ledger::read(BufReader::new(File::open(path)?.take(MAX_LEDGER)))?;
        self.ledger = Some(length);
        if let Some(stages) = ledger.runs.get(&self.run.id) {
            self.run.reviewed |= stages.contains_key("verdict");
            if let Some(end) = stages.get("end").filter(|end| stop && end["exit"] == -1) {
                self.run.watchdog_end(end);
            }
        }
        Ok(())
    }

    /// The run as it is now; None when its log names none.
    pub fn row(
        &mut self,
        dir: &Path,
        p: &Policy,
        quotas: &Quotas,
        now: u64,
    ) -> io::Result<Option<Value>> {
        if self.run.id.is_empty() {
            return Ok(None);
        }
        self.look_up(dir)?;
        self.run.read_output(dir);
        let flags = self.run.flags(dir, p, quotas, now);
        Ok(Some(self.run.row(&flags, now)))
    }

    /// Print the run's state, if it is another than the one printed last.
    fn print(
        &mut self,
        row: &mut Value,
        state: &'static str,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let quota = row["flags"]
            .as_array()
            .is_some_and(|f| f.iter().any(|f| f == "quota_cap"));
        if self.printed != Some((state, quota)) {
            row.as_object_mut().map(|row| row.remove("flag_details"));
            writeln!(out, "{row}")?;
            self.printed = Some((state, quota));
        }
        Ok(())
    }

    /// One look of `aeon watch`: print the run when its state changed. With
    /// `each`, the states it had since the last look are printed too.
    pub fn watch(
        &mut self,
        dir: &Path,
        p: &Policy,
        quotas: &Quotas,
        now: u64,
        each: bool,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let mut log = self.open(dir)?;
        while let Some(row) = self.next(&mut log, p)? {
            let telling = matches!(
                row["type"].as_str(),
                Some("start" | "sample" | "end" | "verdict")
            );
            if each
                && telling
                && let Some(then) = row["ts"].as_str().and_then(millis)
                && let Some(mut row) = self.row(dir, p, quotas, then)?
            {
                self.print(&mut row, self.run.state(then), out)?;
            }
        }
        let Some(mut row) = self.row(dir, p, quotas, now)? else {
            return Ok(());
        };
        let recorded = self.record(dir, &row);
        self.print(&mut row, self.run.state(now), out)?;
        recorded
    }

    /// Write the flags of this row that are new into `flags.jsonl`.
    pub fn record(&mut self, dir: &Path, row: &Value) -> io::Result<()> {
        let flag = |r: &Value| r["flag"].as_str().unwrap_or_default().to_owned();
        let all = row["flag_details"].as_array().into_iter().flatten();
        let new: Vec<_> = all.filter(|r| !self.recorded.contains(&flag(r))).collect();
        policy::append_flags(dir, &self.run.id, &new)?;
        self.recorded.extend(new.into_iter().map(flag));
        Ok(())
    }
}

/// The run that logs in `dir` as a row of `aeon runs`, without a policy;
/// `observe` hears each row of its log.
pub(crate) fn inspect(dir: &Path, mut observe: impl FnMut(&Value)) -> io::Result<Option<Value>> {
    let (mut tail, p) = (Tail::default(), Policy::default());
    let mut log = tail.open(dir)?;
    while let Some(row) = tail.next(&mut log, &p)? {
        observe(&row);
    }
    tail.row(dir, &p, &Quotas::default(), clock())
}

/// Says on stderr what went wrong in a folder, the same thing once.
#[derive(Default)]
pub(crate) struct Notes(BTreeMap<PathBuf, String>);

impl Notes {
    pub fn say(&mut self, dir: &Path, e: &io::Error) {
        let text = e.to_string();
        if self.0.get(dir) != Some(&text) {
            eprintln!("Aeon: {}: {text}", dir.display());
            self.0.insert(dir.to_owned(), text);
        }
    }
}

/// The folders with a run log below `root`, which has to be there. What
/// cannot be read below it is noted and left out.
pub(crate) fn log_dirs(root: &Path, notes: &mut Notes) -> io::Result<BTreeSet<PathBuf>> {
    dirs_with(root, LOG, |dir, e| {
        // One that was deleted meanwhile is no trouble.
        if e.kind() != io::ErrorKind::NotFound {
            notes.say(dir, &e);
        }
        Ok(())
    })
}

/// The folders below `root` with a file of this name. `trouble` decides about
/// a folder that cannot be listed.
pub(crate) fn dirs_with(
    root: &Path,
    name: &str,
    mut trouble: impl FnMut(&Path, io::Error) -> io::Result<()>,
) -> io::Result<BTreeSet<PathBuf>> {
    let mut open = vec![root.to_owned()];
    let mut dirs = BTreeSet::new();
    while let Some(dir) = open.pop() {
        let entries = match dir == root {
            true => read_logs(root)?,
            false => match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) => {
                    trouble(&dir, e)?;
                    continue;
                }
            },
        };
        for entry in entries {
            match entry.and_then(|e| Ok((e.path(), e.file_type()?))) {
                Ok((path, ty)) if ty.is_dir() => open.push(path),
                Ok((path, ty)) if ty.is_file() && path.ends_with(name) => {
                    dirs.insert(dir.clone());
                }
                Ok(_) => {}
                Err(e) => trouble(&dir, e)?,
            }
        }
    }
    Ok(dirs)
}

/// The entries of a run log folder, or an error naming it and the flag that
/// chooses it.
fn read_logs(dir: &Path) -> io::Result<fs::ReadDir> {
    fs::read_dir(dir).map_err(|e| {
        let dir = dir.display();
        let text = match e.kind() {
            io::ErrorKind::NotFound => format!(
                "no run logs here: there is no folder {dir}. `aeon run` writes to the folder its --log names; --root says where to look"
            ),
            _ => format!("{dir}: {e} (--root names the run log folder)"),
        };
        io::Error::new(e.kind(), text)
    })
}

/// The rows of `aeon runs`: the runs that log in `dirs` with their condition,
/// then those elsewhere that the events of `state` say are in one. `row` makes
/// the row of a folder. Without a list of processes no condition can be told,
/// and none is.
pub(crate) fn rows(
    dirs: BTreeSet<PathBuf>,
    state: &Path,
    machine: Option<&Machine>,
    notes: &mut Notes,
    mut row: impl FnMut(&Path) -> io::Result<Option<Value>>,
) -> io::Result<Vec<Value>> {
    let mut row = |dir: &Path| {
        row(dir).unwrap_or_else(|e| {
            notes.say(dir, &e);
            None
        })
    };
    let found = dirs.into_iter().filter_map(|dir| Some((row(&dir)?, dir)));
    let (mut rows, dirs): (Vec<_>, Vec<_>) = found.unzip();
    if let Some(m) = machine {
        let slow = super::slow::processes(state);
        condition::mark(&mut rows, &dirs, state, m, &slow, row)?;
    }
    Ok(rows)
}

#[cfg(test)]
#[path = "evaluate_tests.rs"]
pub(super) mod tests;
