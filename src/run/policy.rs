// SPDX-License-Identifier: BSD-3-Clause
//! Schema-1 run policies. Paths are lexical and interpreted on the logged OS.
//! model_call.cost_usd and spend.cost_usd are charges. spend_usd and
//! end.cost_usd are running totals, never added to the same charges twice.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub type Flag = &'static str;

#[derive(Default)]
pub struct Policy {
    pub forbidden_commands: Vec<String>,
    pub no_network_agents: Vec<String>,
    pub idle_minutes: Option<u64>,
    pub max_duration_minutes: Option<u64>,
    pub spend_cap_usd: Option<f64>,
    pub quota_cap_points: Option<f64>,
}

pub(super) fn forbidden(event: &serde_json::Map<String, Value>, rules: &[String]) -> bool {
    let cmd = event
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim_start();
    let exe = event
        .get("argv")
        .and_then(|v| v[0].as_str())
        .or_else(|| cmd.strip_prefix('"')?.split_once('"').map(|(name, _)| name))
        .or_else(|| cmd.split_whitespace().next())
        .unwrap_or_default();
    let name = exe
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let matches_name = |word: &str| {
        name.eq_ignore_ascii_case(word)
            || name
                .strip_suffix(".exe")
                .is_some_and(|s| s.eq_ignore_ascii_case(word))
    };
    let args = event.get("argv").and_then(Value::as_array);
    rules.iter().any(|rule| {
        let mut words = rule.split_whitespace();
        let argv_match = words.next().is_some_and(matches_name)
            && args.is_some_and(|args| {
                words.enumerate().all(|(i, word)| {
                    args.get(i + 1)
                        .and_then(Value::as_str)
                        .is_some_and(|arg| arg.eq_ignore_ascii_case(word))
                })
            });
        argv_match
            || matches_name(rule)
            || cmd
                .get(..rule.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(rule))
                && (cmd.len() == rule.len() || cmd[rule.len()..].starts_with(char::is_whitespace))
    })
}

fn inside(root: &str, path: &str) -> bool {
    let windows = root.as_bytes().get(1) == Some(&b':') || root.starts_with("\\");
    let normalize = |s: &str| {
        if windows {
            s.replace('\\', "/").to_lowercase()
        } else {
            s.to_owned()
        }
    };
    let root = normalize(root);
    let path = normalize(path);
    fn parts(s: &str) -> Option<Vec<&str>> {
        let mut out = Vec::new();
        for component in s.split('/') {
            match component {
                "" | "." => (),
                ".." => {
                    out.pop()?;
                }
                name => out.push(name),
            }
        }
        Some(out)
    }
    let absolute = path.starts_with('/') || windows && path.as_bytes().get(1) == Some(&b':');
    let target = if absolute {
        path
    } else {
        format!("{root}/{path}")
    };
    if root.starts_with('/') != target.starts_with('/') {
        return false;
    }
    matches!((parts(&root), parts(&target)), (Some(base),Some(file)) if file.starts_with(&base))
}

fn timestamp(value: &Value) -> Option<u64> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()?
        .timestamp_millis()
        .try_into()
        .ok()
}

#[derive(Default)]
struct Evidence {
    id: String,
    agent: String,
    cwd: String,
    start: u64,
    last_output: u64,
    elapsed: u64,
    duration: Option<u64>,
    spend: Spend,
    flags: BTreeSet<Flag>,
    details: BTreeMap<Flag, (Option<u64>, Value)>,
}

#[derive(Default)]
pub(super) struct Spend {
    charges: f64,
    rounding: f64,
    total: f64,
}

impl Spend {
    pub(super) fn apply(&mut self, kind: &str, a: &serde_json::Map<String, Value>) {
        let cost = a
            .get("cost_usd")
            .and_then(Value::as_f64)
            .unwrap_or_default()
            .max(0.);
        if matches!(kind, "model_call" | "spend") && self.charges.is_finite() {
            // Compensated summation keeps repeated fractional charges at the cap.
            let increment = cost - self.rounding;
            let sum = self.charges + increment;
            self.rounding = (sum - self.charges) - increment;
            self.charges = sum;
        }
        if kind == "end" {
            self.total = self.total.max(cost);
        }
        self.total = self.total.max(
            a.get("spend_usd")
                .and_then(Value::as_f64)
                .unwrap_or_default(),
        );
    }

    pub(super) fn exceeded(&self, p: &Policy) -> bool {
        p.spend_cap_usd
            .is_some_and(|cap| self.total > cap || self.charges > cap + cap * f64::EPSILON)
    }
}

impl Evidence {
    fn flag(&mut self, kind: Flag, time: Option<u64>, evidence: Value) {
        if self.flags.insert(kind) {
            self.details.insert(kind, (time, evidence));
        }
    }

    fn apply(&mut self, a: &Value, p: &Policy, action: usize) {
        let Some(kind) = a["type"].as_str() else {
            return;
        };
        let Some(id) = a["run_id"].as_str() else {
            return;
        };
        if kind == "start" {
            *self = Self {
                id: id.into(),
                agent: a["agent"].as_str().unwrap_or_default().into(),
                cwd: a["cwd"].as_str().unwrap_or_default().into(),
                start: timestamp(&a["ts"]).unwrap_or_default(),
                ..Self::default()
            };
            if a["probation"] == true {
                self.flags.insert("review_required");
            }
        }
        if self.id.is_empty() || self.id != id {
            return;
        }
        let time = timestamp(&a["ts"]);
        if let Some(t) = time {
            self.elapsed = self.elapsed.max(t.saturating_sub(self.start));
        }
        match kind {
            "start" | "proc_start" if forbidden(a.as_object().unwrap(), &p.forbidden_commands) => {
                self.flag(
                    "forbidden_command",
                    time,
                    json!({"line":action,"type":kind}),
                );
            }
            "net" if p.no_network_agents.contains(&self.agent) => {
                self.flag("network", time, json!({"line":action,"type":kind}));
            }
            "file"
                if a["op"] == "write"
                    && !self.cwd.is_empty()
                    && a["path"]
                        .as_str()
                        .is_some_and(|path| !inside(&self.cwd, path)) =>
            {
                self.flag(
                    "outside_worktree",
                    time,
                    json!({"line":action,"type":kind,"op":"write"}),
                );
            }
            "sample" | "resources" => {
                self.last_output = self
                    .last_output
                    .max(a["last_output_ms"].as_u64().unwrap_or_default())
            }
            "end" => {
                self.duration = a["duration_ms"].as_u64();
                if a["stopped"] == true {
                    self.flags.insert("stopped");
                }
            }
            _ => (),
        }
        self.spend.apply(kind, a.as_object().unwrap());
        if !self.flags.contains("spend_cap") && self.spend.exceeded(p) {
            self.flag("spend_cap",time,json!({"spend_usd":self.spend.total.max(self.spend.charges),"cap_usd":p.spend_cap_usd}));
        }
    }

    fn finish(&mut self, p: &Policy) -> Vec<Flag> {
        let elapsed = self.duration.unwrap_or(self.elapsed);
        let silence = elapsed.saturating_sub(self.last_output.saturating_sub(self.start));
        if !self.flags.contains("stopped") && p.idle_minutes.is_some_and(|n| silence / 60000 >= n) {
            self.flag(
                "no_output",
                None,
                json!({"silence_ms":silence,"idle_minutes":p.idle_minutes}),
            );
        }
        if p.max_duration_minutes
            .is_some_and(|n| elapsed > n.saturating_mul(60000))
        {
            self.flag(
                "duration_cap",
                None,
                json!({"elapsed_ms":elapsed,"max_duration_minutes":p.max_duration_minutes}),
            );
        }
        self.flags.iter().copied().collect()
    }
}

/// Evaluate one log through its last observation, without consulting a clock.
pub fn check(actions: &[Value], policy: &Policy) -> Vec<Flag> {
    let mut run = Evidence::default();
    for (i, a) in actions.iter().enumerate() {
        run.apply(a, policy, i + 1);
    }
    if run.id.is_empty() {
        Vec::new()
    } else {
        run.finish(policy)
    }
}

use super::{
    log,
    watchdog::{Limits, State},
};
use serde_json::json;
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Probation limits from Aeon's own tuning state (`state` is the state dir);
/// the task's files come from the task row recorded there.
pub(super) fn prepare(req: &mut super::RunRequest, cwd: &Path, root: &Path) -> io::Result<()> {
    if probation(req, cwd, root)? {
        req.limits.probation = true;
    }
    Ok(())
}

/// Whether the agent is on probation for this task now (also USR2's
/// reload); an error when probation forbids the task's files.
pub(super) fn probation(req: &super::RunRequest, cwd: &Path, root: &Path) -> io::Result<bool> {
    let state = crate::prompt::ab::load_state(root)?;
    let agent = crate::report::hourly::agent_name(&req.agent);
    let tune = &state["agents"][&agent]["tune"];
    if !tune["probation"].is_object() || tune["status"].as_str().is_some_and(|s| s != "probation") {
        return Ok(false);
    }
    let check_file = |path: &str| {
        if inside(&cwd.to_string_lossy(), path) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "probation forbids cross-repo files",
            ))
        }
    };
    if let Some((_, row)) = crate::prompt::find_row(root, &req.task)? {
        for path in row["files"].as_array().into_iter().flatten() {
            check_file(path.as_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid queue file")
            })?)?;
        }
    }
    Ok(true)
}

impl Policy {
    pub(super) fn load(path: &Path) -> io::Result<Policy> {
        let mut data = Vec::new();
        File::open(path)?.take(65537).read_to_end(&mut data)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid supervision policy");
        if data.len() > 65536 {
            return Err(invalid());
        }
        let value: Value = serde_json::from_slice(&data)?;
        let mut p = Policy::default();
        for (key, v) in value.as_object().ok_or_else(invalid)? {
            let names = || {
                v.as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                            .ok_or_else(invalid)
                    })
                    .collect::<io::Result<Vec<_>>>()
            };
            match key.as_str() {
                "forbidden_commands" => p.forbidden_commands = names()?,
                "no_network_agents" => p.no_network_agents = names()?,
                "idle_minutes" => p.idle_minutes = Some(v.as_u64().ok_or_else(invalid)?),
                "max_duration_minutes" => {
                    p.max_duration_minutes = Some(v.as_u64().ok_or_else(invalid)?)
                }
                "spend_cap_usd" => p.spend_cap_usd = Some(nonnegative(v).ok_or_else(invalid)?),
                "quota_cap_points" => {
                    p.quota_cap_points = Some(nonnegative(v).ok_or_else(invalid)?)
                }
                _ => return Err(invalid()),
            }
        }
        Ok(p)
    }
}

fn nonnegative(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| *n >= 0.)
}

/// A file with its length and time of change.
type Stamp = (std::path::PathBuf, u64, Option<SystemTime>);

// Reuse one replay across logs and watch ticks until a manifest changes.
#[derive(Default)]
pub(super) struct Quotas {
    files: Vec<Stamp>,
    stored: Option<Stamp>,
    ledger: crate::ledger::Ledger,
}

impl Quotas {
    /// Replay the recorded ledger in the state dir `state`.
    pub(super) fn refresh(&mut self, state: &Path) -> io::Result<()> {
        let dir = crate::store::ledger_dir(state);
        let mut files = Vec::new();
        if dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            for entry in fs::read_dir(dir)?.take(100_000) {
                let entry = entry?;
                let path = entry.path();
                if path.extension().is_some_and(|s| s == "jsonl") && entry.file_type()?.is_file() {
                    // Windows directory entries can lag while a writer holds the file open.
                    let meta = path.symlink_metadata()?;
                    files.push((path, meta.len(), meta.modified().ok()));
                }
            }
        }
        files.sort();
        // `aeon run` puts its plan readings into records.db.
        let db = crate::store::ledger_db(state);
        let stored = db.metadata().ok().map(|m| (db, m.len(), m.modified().ok()));
        if files != self.files || stored != self.stored {
            let mut replay = crate::ledger::Replay::default();
            for (path, len, _) in &files {
                replay.append(BufReader::new(File::open(path)?.take(*len)))?;
            }
            self.ledger = replay.finish();
            crate::ledger::newest::merge_ledger(&mut self.ledger, state);
            self.files = files;
            self.stored = stored;
        }
        Ok(())
    }

    pub(super) fn exceeded(&self, id: &str, agent: &str, end: Option<u64>, cap: f64) -> bool {
        quota_pair(&self.ledger, id, agent, end).is_some_and(|(before, after, _)| {
            // Compare after - before > cap without subtraction noise at e.g. 40.1 - 40.
            after > before + cap
        })
    }
}

fn quota_pair(
    ledger: &crate::ledger::Ledger,
    id: &str,
    agent: &str,
    end: Option<u64>,
) -> Option<(f64, f64, u64)> {
    let stages = ledger.runs.get(id)?;
    let start = stages.get("start")?;
    let agent = crate::report::hourly::agent_name(agent);
    if agent.is_empty()
        || crate::report::hourly::agent_name(start["agent"].as_str()?) != agent
        || (!start["window"].is_null() && start["window"] != "weekly")
    {
        return None;
    }
    let pct = |v: &Value| nonnegative(v).filter(|n| *n <= 100.);
    let before = pct(&start["quota_before_pct"])?;
    let since = timestamp(&start["ts"])?;
    let prior = timestamp(&start["quota_reset"]);
    // A closed ledger pair stays fixed even when the agent starts another run.
    let until = stages.get("end").and_then(|r| timestamp(&r["ts"])).or(end);
    let (after, seen, reset) = if let Some(close) = stages.get("end")
        && close["quota_after_pct"].is_number()
    {
        if close.get("quota_before_pct").is_some_and(Value::is_null)
            || (!close["window"].is_null() && close["window"] != "weekly")
        {
            return None;
        }
        (
            pct(&close["quota_after_pct"])?,
            timestamp(&close["ts"])?,
            timestamp(&close["resets_at"]),
        )
    } else {
        ledger
            .probes
            .iter()
            .filter(|(pool, _)| {
                pool.window == "weekly" && crate::report::hourly::agent_name(&pool.agent) == agent
            })
            .flat_map(|(_, readings)| readings)
            .filter_map(|r| {
                let seen = timestamp(r.get("observed_at").unwrap_or(&r["ts"]))?;
                (seen >= since && until.is_none_or(|t| seen <= t)).then_some((
                    pct(&r["used_pct"])?,
                    seen,
                    timestamp(&r["resets_at"]),
                ))
            })
            .max_by_key(|&(_, seen, _)| seen)?
    };
    const WEEK: u64 = 7 * 24 * 60 * 60 * 1000;
    if seen < since
        || after < before
        || prior.is_some_and(|t| until.unwrap_or(seen) >= t)
        || reset.is_some_and(|t| {
            t <= seen || t.saturating_sub(WEEK) > since || prior.is_some_and(|old| old != t)
        })
    {
        return None;
    }
    Some((before, after, seen))
}

fn epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Default)]
struct Snapshot {
    run: Evidence,
    task: String,
    limits: Limits,
    pids: BTreeSet<u64>,
    progress: u64,
    stalled: bool,
    reviewed: bool,
    cpu: Option<u64>,
    peak: Option<u64>,
    exit: Option<i64>,
    end: Option<u64>,
    patterns: Vec<String>,
    stop: Option<(String, String)>,
}

impl Snapshot {
    fn apply(&mut self, a: &Value, p: &Policy, now: u64, line: usize) {
        self.run.apply(a, p, line);
        if self.run.id.is_empty() || a["run_id"] != self.run.id {
            return;
        }
        match a["type"].as_str() {
            Some("start") => {
                *self = Self {
                    run: std::mem::take(&mut self.run),
                    task: a["task"].as_str().unwrap_or_default().into(),
                    limits: Limits::lookup(
                        a["role"].as_str().unwrap_or("code"),
                        a["size"].as_str().unwrap_or("medium"),
                    )
                    .unwrap_or_default(),
                    patterns: a["error_patterns"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect(),
                    ..Self::default()
                };
                self.run.start = timestamp(&a["ts"]).unwrap_or(now);
                self.limits.probation = a["probation"] == true;
            }
            Some("proc_start") => {
                if let Some(pid) = a["pid"].as_u64() {
                    self.pids.insert(pid);
                }
            }
            Some("sample" | "resources") => {
                let cpu = a["cpu_ms"].as_u64();
                if let Some(t) = timestamp(&a["last_progress"]) {
                    self.progress = t;
                } else if !self.stalled && cpu > self.cpu && cpu != Some(0) {
                    self.progress = timestamp(&a["ts"]).unwrap_or(self.progress);
                }
                self.cpu = cpu;
                self.peak = a["peak_memory"].as_u64();
                self.stalled |= a["state"] == "stalled";
            }
            Some("verdict") => self.reviewed |= a["verdict"].is_string(),
            Some("stop") => {
                self.stop = a["requested_by"]
                    .as_str()
                    .zip(a["outcome"].as_str())
                    .map(|(by, outcome)| (by.into(), outcome.into()));
            }
            Some("end") => {
                self.exit = a["exit_code"].as_i64();
                self.end = timestamp(&a["ts"]);
                self.stalled |= a["reason"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("stalled:"));
                if a["timed_out"] == true {
                    self.run.flags.insert("timed_out");
                }
            }
            _ => (),
        }
    }

    fn row(mut self, dir: &Path, p: &Policy, now: u64) -> io::Result<Value> {
        let run = &mut self.run;
        run.elapsed = now.saturating_sub(run.start);
        let elapsed = run.duration.unwrap_or(run.elapsed);
        let last = self.progress.max(run.start).max(run.last_output);
        let ledger = dir.join("ledger.jsonl");
        const MAX_LEDGER: u64 = 8 * 1024 * 1024;
        if self.exit == Some(0)
            && !self.reviewed
            && ledger
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_LEDGER)
        {
            self.reviewed =
                crate::ledger::read(BufReader::new(File::open(ledger)?.take(MAX_LEDGER)))?
                    .runs
                    .get(&run.id)
                    .is_some_and(|r| r.contains_key("verdict"));
        }
        let state = if self.stalled {
            State::Stalled("stalled: recorded")
        } else if run.duration.is_some() {
            State::ended(
                self.exit,
                self.reviewed,
                now.saturating_sub(self.end.unwrap_or(run.start.saturating_add(elapsed))),
            )
        } else {
            self.limits.state(elapsed, last - run.start)
        };
        let mut regular = true;
        for name in ["stdout.log", "stderr.log"] {
            match dir.join(name).symlink_metadata() {
                Ok(m) if m.is_file() => {
                    if m.len() > 0
                        && let Ok(time) = m.modified()
                    {
                        run.last_output = run.last_output.max(epoch(time));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => regular = false,
            }
        }
        if regular
            && run.duration.is_some()
            && !self.patterns.is_empty()
            && log::output_is_only_errors(dir, &self.patterns).unwrap_or(false)
        {
            run.flags.insert("all_model_calls_failed");
        }
        let last = log::timestamp(UNIX_EPOCH + Duration::from_millis(last.min(253402300799999)));
        let state = if run.flags.contains("stopped") && !self.stalled {
            "stopped"
        } else {
            state.name()
        };
        let flags = run.finish(p);
        let details: Vec<_> = flags
            .iter()
            .map(|&kind| {
                let detail = run.details.get(kind);
                let time = detail
                    .and_then(|d| d.0)
                    .or(self.end)
                    .unwrap_or_else(|| run.start.saturating_add(elapsed).min(253402300799999));
                let evidence = detail.map(|d| &d.1);
                flag_record(&run.id, &run.agent, &self.task, time, kind, evidence)
            })
            .collect();
        let mut row = json!({"schema":1,"agent":crate::agent_name(&run.agent),"task":self.task,"run_id":run.id,
            "state":state,"elapsed_ms":elapsed,"process_count":self.pids.len(),"cpu_ms":self.cpu,
            "peak_memory":self.peak,"exit_code":self.exit,"last_progress":last,"flags":flags,"flag_details":details});
        if let Some((by, outcome)) = self.stop {
            row["requested_by"] = Value::String(by);
            row["stop_outcome"] = Value::String(outcome);
        }
        Ok(row)
    }
}

fn snapshot(
    dir: &Path,
    p: &Policy,
    now: u64,
    quotas: &Quotas,
    mut observe: impl FnMut(&Value),
) -> io::Result<Option<Value>> {
    let mut reader = BufReader::new(File::open(dir.join("actions.jsonl"))?);
    let mut row = Snapshot::default();
    let mut buf = Vec::new();
    let mut count = 0;
    let mut line = 0;
    loop {
        line += 1;
        buf.clear();
        reader
            .by_ref()
            .take(log::MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)?;
        if buf.len() > log::MAX_LINE {
            if !buf.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
            }
            continue;
        }
        if !buf.ends_with(b"\n") {
            break;
        }
        if let Ok(a) = serde_json::from_slice::<Value>(&buf)
            && a["schema"] == 1
            && a["type"].is_string()
            && a["run_id"].is_string()
        {
            count += 1;
            if count > 200_000 {
                return Err(io::Error::other("too many actions"));
            }
            row.apply(&a, p, now, line);
            if a["run_id"] == row.run.id {
                observe(&a);
            }
        }
    }
    if row.run.id.is_empty() {
        return Ok(None);
    }
    if let Some(cap) = p.quota_cap_points
        && let Some((before, after, seen)) =
            quota_pair(&quotas.ledger, &row.run.id, &row.run.agent, row.end)
        && after > before + cap
    {
        row.run.flag(
            "quota_cap",
            Some(seen),
            json!({"before_pct":before,"after_pct":after,"cap_points":cap}),
        );
    }
    row.row(dir, p, now).map(Some)
}

const MAX_FLAGS: u64 = 8 * 1024 * 1024;

fn flag_record(
    id: &str,
    agent: &str,
    task: &str,
    time: u64,
    kind: &str,
    evidence: Option<&Value>,
) -> Value {
    let ts = log::timestamp(UNIX_EPOCH + Duration::from_millis(time));
    json!({"schema":1,"event":"flag","ts":ts,"run_id":id,
        "agent":crate::agent_name(agent),"task":task,"flag":kind,"kind":kind,
        "evidence":evidence.unwrap_or(&json!({"source":"actions.jsonl","run_id":id}))})
}

pub(super) fn record_flags<'a>(
    dir: &Path,
    id: &str,
    agent: &str,
    task: &str,
    now: u64,
    flags: impl Iterator<Item = &'a str>,
) -> io::Result<()> {
    let records: Vec<_> = flags
        .map(|kind| flag_record(id, agent, task, now, kind, None))
        .collect();
    append_flags(dir, id, &records)
}

// Serialize the read/check/append across concurrent runs and watch processes.
fn append_flags(dir: &Path, id: &str, records: &[Value]) -> io::Result<()> {
    let mut pending: BTreeMap<_, _> = records
        .iter()
        .map(|r| (r["flag"].as_str().unwrap(), r))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let path = dir.join("flags.jsonl");
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io::Error::other("invalid flag ledger"));
    }
    let mut file = File::options()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    file.lock()?;
    let mut bytes = Vec::new();
    (&file).take(MAX_FLAGS + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FLAGS {
        return Err(io::Error::other("flag ledger too large"));
    }
    for line in bytes.split(|b| *b == b'\n') {
        if let Ok(r) = serde_json::from_slice::<Value>(line)
            && r["event"] == "flag"
            && r["run_id"] == id
            && let Some(flag) = r["flag"].as_str()
        {
            pending.remove(flag);
        }
    }
    let mut append = Vec::new();
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        append.push(b'\n');
    }
    for record in pending.values() {
        writeln!(append, "{record}")?;
    }
    if (bytes.len() + append.len()) as u64 > MAX_FLAGS {
        return Err(io::Error::other("flag ledger too large"));
    }
    file.write_all(&append)
}

pub(crate) fn flag_sources(root: &Path) -> io::Result<Vec<(String, String)>> {
    let logs = root.join("logs");
    let mut sources = Vec::new();
    if !logs.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Ok(sources);
    }
    for dir in dirs_with(&logs, "flags.jsonl")? {
        let path = dir.join("flags.jsonl");
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_FLAGS)
        {
            continue;
        }
        let file = File::open(&path)?;
        file.lock_shared()?;
        let mut text = String::new();
        file.take(MAX_FLAGS).read_to_string(&mut text)?;
        sources.push((
            path.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            text,
        ));
    }
    Ok(sources)
}

pub(crate) fn runs(root: &Path, config: Option<&Path>, out: impl Write) -> io::Result<()> {
    runs_in(root, &crate::store::default_root(), config, out)
}

/// [`runs`] with quota readings from the state dir `state`.
pub(crate) fn runs_in(
    root: &Path,
    state: &Path,
    config: Option<&Path>,
    mut out: impl Write,
) -> io::Result<()> {
    let p = config.map(Policy::load).transpose()?.unwrap_or_default();
    let now = epoch(SystemTime::now());
    let mut quotas = Quotas::default();
    if p.quota_cap_points.is_some() {
        quotas.refresh(state)?;
    }
    let mut rows = Vec::new();
    for dir in log_dirs(root)? {
        if let Some(row) = snapshot(&dir, &p, now, &quotas, |_| {})? {
            append_flags(
                &dir,
                row["run_id"].as_str().unwrap(),
                row["flag_details"].as_array().unwrap(),
            )?;
            rows.push(row);
        }
    }
    crate::canonical::to_writer(&mut out, &rows)?;
    writeln!(out)
}

pub(crate) fn inspect(dir: &Path, observe: impl FnMut(&Value)) -> io::Result<Option<Value>> {
    snapshot(
        dir,
        &Policy::default(),
        epoch(SystemTime::now()),
        &Quotas::default(),
        observe,
    )
}

/// The entries of a run log folder, or an error naming it and the flag that
/// chooses it.
pub(super) fn read_logs(dir: &Path) -> io::Result<fs::ReadDir> {
    fs::read_dir(dir).map_err(|e| {
        let text = format!("{}: {e} (--root names the run log folder)", dir.display());
        io::Error::new(e.kind(), text)
    })
}

pub(crate) fn log_dirs(root: &Path) -> io::Result<BTreeSet<std::path::PathBuf>> {
    dirs_with(root, "actions.jsonl")
}

fn dirs_with(root: &Path, name: &str) -> io::Result<BTreeSet<std::path::PathBuf>> {
    let mut stack = vec![root.to_owned()];
    let mut dirs = BTreeSet::new();
    let mut count = 0;
    while let Some(dir) = stack.pop() {
        for entry in read_logs(&dir)? {
            count += 1;
            if count > 100_000 {
                return Err(io::Error::other("too many log entries"));
            }
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                stack.push(entry.path());
            } else if ty.is_file() && entry.file_name() == name {
                dirs.insert(dir.clone());
            }
        }
    }
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy_log(action: Value, duration: u64, after: u64, expected: Option<(&str, Value)>) {
        let root =
            std::env::temp_dir().join(format!("policy-{}", super::super::supervise::generation()));
        fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let config = root.join("policy.json");
        fs::write(
            &config,
            json!({"forbidden_commands":["git push"],"no_network_agents":["Codex"],
            "idle_minutes":1,"spend_cap_usd":1,"quota_cap_points":2})
            .to_string(),
        )
        .unwrap();
        let start = "2026-12-18T00:00:00Z";
        let ts = "2026-12-18T00:01:00Z";
        let mut ledger = File::create(crate::store::ledger_dir(&root).join("week.jsonl")).unwrap();
        for row in [
            json!({"event":"task-start","agent":"Codex","run_id":"r","ts":start,"quota_before_pct":40}),
            json!({"event":"task-end","agent":"Codex","run_id":"r","ts":ts,"quota_after_pct":after}),
        ] {
            writeln!(ledger, "{row}").unwrap();
        }
        let mut log = File::create(root.join("actions.jsonl")).unwrap();
        writeln!(log, "invalid").unwrap();
        for mut event in [
            json!({"type":"start","ts":start,"cwd":"/repo","agent":"Codex"}),
            action,
            json!({"type":"end","duration_ms":duration,"cost_usd":1}),
        ] {
            event["schema"] = json!(1);
            event["run_id"] = json!("r");
            if event["ts"].is_null() {
                event["ts"] = json!(ts);
            }
            writeln!(log, "{event}").unwrap();
        }
        drop(log);
        drop(ledger);
        let mut out = Vec::new();
        runs_in(&root, &root, Some(&config), &mut out).unwrap();
        let rows: Value = serde_json::from_slice(&out).unwrap();
        let path = root.join("flags.jsonl");
        if let Some((kind, evidence)) = expected {
            assert_eq!(rows[0]["flags"], json!([kind]));
            let record: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(record["kind"], kind);
            assert_eq!(record["flag"], kind);
            assert_eq!(record["run_id"], "r");
            assert_eq!(timestamp(&record["ts"]), timestamp(&json!(ts)));
            assert_eq!(record["evidence"], evidence);
            assert_eq!(rows[0]["flag_details"], json!([record]));
        } else {
            assert_eq!(rows[0]["flags"], json!([]));
            assert_eq!(rows[0]["flag_details"], json!([]));
            assert!(!path.exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn policy_log_command() {
        policy_log(
            json!({"type":"proc_start","argv":["/bin/git","push","origin"]}),
            59999,
            42,
            Some(("forbidden_command", json!({"line":3,"type":"proc_start"}))),
        );
    }
    #[test]
    fn policy_log_network() {
        policy_log(
            json!({"type":"net"}),
            59999,
            42,
            Some(("network", json!({"line":3,"type":"net"}))),
        );
    }
    #[test]
    fn policy_log_write() {
        policy_log(
            json!({"type":"file","op":"write","path":"../x"}),
            59999,
            42,
            Some((
                "outside_worktree",
                json!({"line":3,"type":"file","op":"write"}),
            )),
        );
    }
    #[test]
    fn policy_log_idle() {
        policy_log(
            json!({"type":"sample"}),
            60000,
            42,
            Some(("no_output", json!({"silence_ms":60000,"idle_minutes":1}))),
        );
    }
    #[test]
    fn policy_log_spend() {
        policy_log(
            json!({"type":"spend","cost_usd":2}),
            59999,
            42,
            Some(("spend_cap", json!({"spend_usd":2.0,"cap_usd":1.0}))),
        );
    }
    #[test]
    fn policy_log_quota() {
        policy_log(
            json!({"type":"sample"}),
            59999,
            43,
            Some((
                "quota_cap",
                json!({"before_pct":40.0,"after_pct":43.0,"cap_points":2.0}),
            )),
        );
    }
    #[test]
    fn policy_log_clean() {
        policy_log(
            json!({"type":"proc_start","argv":["git","pushy"]}),
            59999,
            42,
            None,
        );
    }

    // The task's files come only from its recorded row in the state dir.
    fn dispatch(active: bool, files: &str) -> io::Result<(Limits, Value)> {
        dispatch_with_queue(active, &files.split_whitespace().collect::<Vec<_>>())
    }

    fn dispatch_with_queue(active: bool, queued: &[&str]) -> io::Result<(Limits, Value)> {
        let root =
            std::env::temp_dir().join(format!("t717-{}", crate::run::supervise::generation()));
        fs::create_dir(&root)?;
        let tune = json!({"status":"probation","model":"m","probation":{"tier":"T2",
            "limits":{"stall_minutes":15,"cross_repo":false,"review":"every"}}});
        let mut state = json!({"agents":{"Other":{"tune":tune}}});
        if active {
            state["agents"]["Codex"]["tune"] = tune;
        }
        fs::write(root.join(crate::prompt::ab::STATE), state.to_string())?;
        let cwd = root.join("repo");
        fs::create_dir(&cwd)?;
        fs::create_dir_all(crate::store::tasks(&root))?;
        fs::write(
            crate::store::tasks(&root).join("Codex.started.json"),
            json!([{"task":"T717","files":queued}]).to_string(),
        )?;
        let mut req = crate::run::RunRequest {
            agent: "codex".into(),
            task: "T717".into(),
            run_id: "id".into(),
            log_dir: root.join("logs/day/T717"),
            prompt: None,
            accept: None,
            limits: Limits::default(),
            timeout: None,
            program: "coder".into(),
            args: vec![],
            error_patterns: vec![],
            stdin: crate::run::Input::Null,
            stop_on_tui: false,
        };
        let result = prepare(&mut req, &cwd, &root).and_then(|()| {
            let path = req.log_dir.join("actions.jsonl");
            let mut log = log::ActionLog::create(&path, "id")?;
            crate::run::write_start(&mut log, &req, &[], &cwd, "none", 0)?;
            drop(log);
            Ok((
                req.limits,
                serde_json::from_str(fs::read_to_string(path)?.lines().next().unwrap())?,
            ))
        });
        fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn probation_stalls_after_fifteen_minutes_without_progress() {
        let (live, start) = dispatch(true, "src/a src/b").unwrap();
        let mut replay = Snapshot::default();
        replay.apply(&start, &Policy::default(), 0, 1);
        for limits in [live, replay.limits] {
            assert_eq!(limits.state(900_000, 1), State::Quiet);
            assert_eq!(
                limits.state(900_001, 1),
                State::Stalled("stalled: no progress")
            );
        }
    }

    #[test]
    fn probation_refuses_cross_repo_before_launch() {
        assert_eq!(
            dispatch(true, "src/a src/../../other/b")
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn probation_checks_queued_files_without_dispatch_env() {
        assert_eq!(
            dispatch_with_queue(true, &["src/a", "../other/b"])
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn probation_flags_even_an_empty_file_set_for_review() {
        let (_, start) = dispatch(true, "").unwrap();
        assert_eq!(check(&[start], &Policy::default()), ["review_required"]);
    }

    #[test]
    fn no_probation_preserves_normal_policy_for_other_agents() {
        let (limits, start) = dispatch(false, "src/a ../other/b").unwrap();
        assert_eq!(limits.state(900_000, 0), State::Quiet);
        assert!(matches!(limits.state(1_800_000, 0), State::Stalled(_)));
        assert!(check(&[start], &Policy::default()).is_empty());
    }

    #[test]
    fn stopped_run_keeps_duration_violation_without_idle_flag() {
        let policy = Policy {
            idle_minutes: Some(1),
            max_duration_minutes: Some(1),
            ..Policy::default()
        };
        let actions = [
            json!({"type":"start","run_id":"r"}),
            json!({"type":"end","run_id":"r","duration_ms":120000,"stopped":true}),
        ];
        assert_eq!(check(&actions, &policy), ["duration_cap", "stopped"]);
    }

    #[test]
    fn fixture_logs_cover_policy_boundaries() {
        let policy = Policy {
            forbidden_commands: vec!["git push".into(), "curl".into()],
            no_network_agents: vec!["offline".into()],
            idle_minutes: Some(1),
            spend_cap_usd: Some(0.30),
            ..Policy::default()
        };
        let cases = [
            (
                "offline",
                json!({"type":"proc_start","command":"git push origin"}),
                Some("forbidden_command"),
            ),
            (
                "offline",
                json!({"type":"proc_start","command":"git pushy"}),
                None,
            ),
            (
                "offline",
                json!({"type":"proc_start","argv":["C:/Program Files/CURL.EXE"]}),
                Some("forbidden_command"),
            ),
            (
                "offline",
                json!({"type":"proc_start","command":r#""C:\Program Files\curl.exe" --version"#}),
                Some("forbidden_command"),
            ),
            ("offline", json!({"type":"net"}), Some("network")),
            ("online", json!({"type":"net"}), None),
            (
                "offline",
                json!({"type":"file","op":"write","path":"C:/repo2/x"}),
                Some("outside_worktree"),
            ),
            (
                "offline",
                json!({"type":"file","op":"write","path":"src/../../x"}),
                Some("outside_worktree"),
            ),
            (
                "offline",
                json!({"type":"file","op":"write","path":"c:/REPO/src/../x"}),
                None,
            ),
            (
                "offline",
                json!({"type":"end","duration_ms":60000}),
                Some("no_output"),
            ),
            ("offline", json!({"type":"end","duration_ms":59999}), None),
            (
                "offline",
                json!({"type":"model_call","cost_usd":0.21}),
                Some("spend_cap"),
            ),
            (
                "offline",
                json!({"type":"model_call","cost_usd":0.20}),
                None,
            ),
        ];
        for (agent, mut event, expected) in cases {
            event["run_id"] = json!("r");
            let log = [
                json!({"type":"start","run_id":"r","agent":agent,"cwd":r"C:\repo","ts":"2026-01-01T00:00:00Z"}),
                json!({"type":"model_call","run_id":"r","cost_usd":0.10}),
                event,
            ];
            assert_eq!(
                check(&log, &policy),
                expected.into_iter().collect::<Vec<_>>(),
                "{log:?}"
            );
        }
    }

    #[test]
    fn closed_weekly_quota_uses_the_ledger_pair_and_skips_resets() {
        let mut quotas = Quotas::default();
        let mut start = json!({"event":"task-start","run_id":"r","agent":"Codex","window":"weekly",
            "ts":"2026-12-18T00:00:00Z","quota_before_pct":40});
        let mut end = json!({"event":"task-end","run_id":"r","agent":"Codex","window":"weekly",
            "ts":"2026-12-18T00:10:00Z","quota_after_pct":40.1});
        let later = json!({"event":"probe","agent":"Codex","window":"weekly",
            "ts":"2026-12-18T00:20:00Z","used_pct":80});
        for (after, before, reset, expected) in [
            (40.1, Some(40), None, false),
            (41., Some(40), None, true),
            (41., None, None, false),
            (41., Some(40), Some("2026-12-18T00:15:00Z"), true),
            (41., Some(40), Some("2026-12-18T00:05:00Z"), false),
        ] {
            start["quota_reset"] = json!(reset);
            end["quota_after_pct"] = json!(after);
            end["quota_before_pct"] = json!(before);
            quotas.ledger =
                crate::ledger::read(format!("{start}\n{end}\n{later}\n").as_bytes()).unwrap();
            assert_eq!(quotas.exceeded("r", "Codex", None, 0.1), expected);
        }
    }

    #[test]
    fn repeated_fractional_charges_reach_the_cap() {
        let policy = Policy {
            spend_cap_usd: Some(10.0),
            ..Policy::default()
        };
        let mut log = vec![json!({"type":"start","run_id":"r"})];
        log.extend(vec![
            json!({"type":"spend","run_id":"r","cost_usd":0.01});
            1000
        ]);
        assert!(check(&log, &policy).is_empty());
        log.push(json!({"type":"spend","run_id":"r","cost_usd":0.01}));
        assert_eq!(check(&log, &policy), ["spend_cap"]);
    }

    #[test]
    fn runs_json_applies_policy_to_each_log() {
        let root = std::env::temp_dir().join(format!(
            "aeon-policy-{}",
            super::super::supervise::generation()
        ));
        fs::create_dir(&root).unwrap();
        let config = root.join("policy.json");
        fs::write(
            &config,
            r#"{"quota_cap_points":2.5,"spend_cap_usd":1.25,"idle_minutes":1,"no_network_agents":["offline"]}"#,
        )
        .unwrap();
        for (id, cost) in [("a", 1.26), ("b", 1.25)] {
            let dir = root.join(id);
            fs::create_dir(&dir).unwrap();
            let events = [
                json!({"type":"start","ts":"1970-01-01T00:00:01Z","cwd":"/repo","agent":"offline"}),
                json!({"type":"net","run_id":"unrelated"}),
                json!({"type":"sample","last_output_ms":2000,"cpu_ms":42}),
                json!({"type":"end","exit_code":1,"duration_ms":60999,"cost_usd":cost,"stopped":true}),
            ];
            let mut file = File::create(dir.join("actions.jsonl")).unwrap();
            for mut event in events {
                event["schema"] = json!(1);
                if event["run_id"].is_null() {
                    event["run_id"] = json!(id);
                }
                writeln!(file, "{event}").unwrap();
            }
        }
        let mut out = Vec::new();
        runs_in(&root, &root, Some(&config), &mut out).unwrap();
        runs_in(&root, &root, Some(&config), io::sink()).unwrap();
        let records = fs::read_to_string(root.join("a/flags.jsonl")).unwrap();
        let events: Vec<Value> = records
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            events
                .iter()
                .filter(|r| r["event"] == "flag" && r["flag"] == "spend_cap" && r["run_id"] == "a")
                .count(),
            1
        );
        fs::remove_dir_all(root).unwrap();
        let rows: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(rows[0]["flags"], json!(["spend_cap", "stopped"]));
        assert_eq!(rows[1]["flags"], json!(["stopped"]));
        assert_eq!(rows[1]["cpu_ms"], 42);
        assert_eq!(rows[1]["state"], "stopped");
    }
}
