// SPDX-License-Identifier: BSD-3-Clause
//! Read schema-1 logs incrementally. Only the owning wrapper signals processes.
use super::log::{self, escape};
use super::policy::{self, Policy, Quotas, Spend};
use super::watchdog::{self, Limits, ProcessTree, State};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn parse_json(line: &str) -> Option<Value> {
    serde_json::from_str(line).ok()
}

type Fields = serde_json::Map<String, Value>;
fn string<'a>(m: &'a Fields, key: &str) -> Option<&'a str> {
    if let Value::String(s) = m.get(key)? {
        Some(s)
    } else {
        None
    }
}
fn number(m: &Fields, key: &str) -> Option<u64> {
    m.get(key)?.as_u64()
}
fn strings(v: &Value) -> Option<Vec<String>> {
    let Value::Array(values) = v else { return None };
    values
        .iter()
        .map(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        })
        .collect()
}

// Invert schema-1 UTC dates by counting complete years and months since 1970.
fn millis(ts: &str) -> Option<u64> {
    if ts.len() != 24 || !ts.is_ascii() {
        return None;
    }
    let part = |a: usize, b: usize| ts[a..b].parse::<u64>().ok();
    let y = part(0, 4)?;
    let month = part(5, 7)?.checked_sub(1)?;
    let d = part(8, 10)?.checked_sub(1)?;
    let leaps = |n: u64| n / 4 - n / 100 + n / 400;
    let mut days = y.checked_sub(1970)? * 365 + leaps(y - 1) - leaps(1969);
    days += *[0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334].get(month as usize)? + d;
    if month >= 2 {
        days += leaps(y) - leaps(y - 1)
    }
    let ms = (((days * 24 + part(11, 13)?) * 60 + part(14, 16)?) * 60 + part(17, 19)?) * 1000
        + part(20, 23)?;
    (log::timestamp(UNIX_EPOCH + Duration::from_millis(ms)) == ts).then_some(ms)
}
fn epoch(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[derive(Default)]
struct Run {
    id: String,
    agent: String,
    task: String,
    cwd: PathBuf,
    control: u64,
    start: u64,
    last_output: u64,
    progress: Option<u64>,
    limits: Limits,
    reviewed: bool,
    stalled: bool,
    ended_at: Option<u64>,
    duration: Option<u64>,
    exit: Option<i64>,
    pids: BTreeSet<u64>,
    cpu: Option<u64>,
    peak: Option<u64>,
    spend: Spend,
    flags: BTreeSet<&'static str>,
    patterns: Vec<String>,
    stop: bool,
    requested_by: Option<String>,
    stop_outcome: Option<String>,
    /// Paused by a control signal (T1483), and the time paused so far.
    paused: bool,
    paused_ms: u64,
}

// Resolve relative components without opening paths supplied by a collector.
fn inside(root: &Path, path: &Path) -> bool {
    let mut normalized = PathBuf::new();
    for component in root.join(path).components() {
        if component == std::path::Component::ParentDir {
            if !normalized.pop() {
                return false;
            }
        } else {
            normalized.push(component)
        }
    }
    normalized.starts_with(root)
}

impl Run {
    fn watchdog_end(&mut self, end: &Fields) {
        // Older wrappers shortened the idle reason to "stall".
        if string(end, "reason")
            .is_some_and(|s| s == "stall" || s.starts_with("stalled:") || s.starts_with("looping:"))
        {
            self.stalled = true;
            self.progress = string(end, "last_progress")
                .and_then(millis)
                .or(self.progress);
        }
    }

    fn apply(&mut self, m: &Fields, p: &Policy) {
        let Some(kind) = string(m, "type") else {
            return;
        };
        let Some(id) = string(m, "run_id") else {
            return;
        };
        if kind == "start" {
            *self = Self {
                id: id.into(),
                agent: string(m, "agent").unwrap_or_default().into(),
                task: string(m, "task").unwrap_or_default().into(),
                cwd: string(m, "cwd").unwrap_or_default().into(),
                control: number(m, "control").unwrap_or_default(),
                start: string(m, "ts")
                    .and_then(millis)
                    .unwrap_or_else(|| epoch(SystemTime::now())),
                limits: Limits::lookup(
                    string(m, "role").unwrap_or("code"),
                    string(m, "size").unwrap_or("medium"),
                )
                .unwrap_or_default(),
                patterns: m
                    .get("error_patterns")
                    .and_then(strings)
                    .unwrap_or_default(),
                ..Self::default()
            };
            if matches!(m.get("probation"), Some(Value::Bool(true))) {
                self.limits.probation = true;
                self.flags.insert("review_required");
            }
        }
        if self.id != id {
            return;
        }
        self.spend.apply(kind, m);
        match kind {
            "proc_start" => {
                if let Some(pid) = number(m, "pid") {
                    self.pids.insert(pid);
                }
            }
            "sample" | "resources" => {
                if let Some(ms) = number(m, "last_output_ms") {
                    self.last_output = ms;
                }
                if let Some(last) = string(m, "last_progress").and_then(millis) {
                    self.progress = Some(last);
                } else if !self.stalled
                    && number(m, "cpu_ms") > self.cpu
                    && number(m, "cpu_ms") != Some(0)
                {
                    self.progress = string(m, "ts").and_then(millis).or(self.progress);
                }
                self.stalled |= string(m, "state") == Some("stalled");
                self.cpu = number(m, "cpu_ms");
                self.peak = number(m, "peak_memory");
            }
            "stop" => {
                self.requested_by = string(m, "requested_by").map(String::from);
                self.stop_outcome = string(m, "outcome").map(String::from);
                self.stop = self.stop_outcome.as_deref() != Some("already_ended");
            }
            "signal" => {
                if string(m, "outcome") == Some("paused") {
                    self.paused = true;
                }
                if let Some(ms) = number(m, "paused_ms") {
                    self.paused = false;
                    self.paused_ms = self.paused_ms.saturating_add(ms);
                }
            }
            "verdict" if string(m, "verdict").is_some() => self.reviewed = true,
            "end" => {
                self.paused = false;
                self.ended_at = string(m, "ts").and_then(millis);
                self.watchdog_end(m);
                self.duration = Some(number(m, "duration_ms").unwrap_or_default());
                self.exit = m.get("exit_code").and_then(Value::as_i64);
                for key in ["timed_out", "stopped"] {
                    if matches!(m.get(key), Some(Value::Bool(true))) {
                        self.flags.insert(key);
                    }
                }
            }
            "net" if p.no_network_agents.contains(&self.agent) => {
                self.flags.insert("network");
            }
            "file" if string(m, "op") == Some("write") && !self.cwd.as_os_str().is_empty() => {
                if let Some(path) = string(m, "path")
                    && !inside(&self.cwd, Path::new(path))
                {
                    self.flags.insert("outside_worktree");
                }
            }
            _ => {}
        }
        if matches!(kind, "start" | "proc_start") && policy::forbidden(m, &p.forbidden_commands) {
            self.flags.insert("forbidden_command");
        }
    }
    fn elapsed(&self, now: u64) -> u64 {
        self.duration
            .unwrap_or_else(|| now.saturating_sub(self.start))
    }
    fn evaluate(&mut self, dir: &Path, p: &Policy, now: u64) {
        let elapsed = self.elapsed(now);
        self.flags.remove("duration_cap");
        if p.max_duration_minutes
            .is_some_and(|n| elapsed > n.saturating_mul(60000))
        {
            self.flags.insert("duration_cap");
        }
        self.flags.remove("no_output");
        if let Some(n) = p.idle_minutes
            && !self.flags.contains("stopped")
        {
            let last = ["stdout.log", "stderr.log"]
                .iter()
                .filter_map(|name| {
                    let meta = dir.join(name).symlink_metadata().ok()?;
                    if !meta.is_file() || meta.len() == 0 {
                        return None;
                    }
                    Some(epoch(meta.modified().ok()?))
                })
                .max()
                .unwrap_or_default()
                .max(self.start)
                .max(self.last_output);
            if self.start.saturating_add(elapsed).saturating_sub(last) >= n.saturating_mul(60000) {
                self.flags.insert("no_output");
            }
        }
        if self.duration.is_some() && !self.patterns.is_empty() {
            let regular = ["stdout.log", "stderr.log"].iter().all(|name| {
                match dir.join(name).symlink_metadata() {
                    Ok(meta) => meta.is_file(),
                    Err(e) => e.kind() == io::ErrorKind::NotFound,
                }
            });
            if regular && log::output_is_only_errors(dir, &self.patterns).unwrap_or(false) {
                self.flags.insert("all_model_calls_failed");
            }
            self.patterns.clear();
        }
    }
    fn last(&self) -> u64 {
        self.progress
            .unwrap_or(self.start)
            .max(self.last_output)
            .max(self.start)
    }
    fn state(&self, now: u64) -> State {
        if self.stalled {
            return State::Stalled("stalled: recorded");
        }
        if let Some(duration) = self.duration {
            let end = self
                .ended_at
                .unwrap_or_else(|| self.start.saturating_add(duration));
            return State::ended(self.exit, self.reviewed, now.saturating_sub(end));
        }
        // Paused time counts against no clock.
        self.limits.state(
            self.elapsed(now).saturating_sub(self.paused_ms),
            self.last()
                .saturating_sub(self.start)
                .saturating_sub(self.paused_ms),
        )
    }
    fn state_name(&self, now: u64) -> &'static str {
        if self.paused && self.duration.is_none() {
            "paused"
        } else if self.flags.contains("stopped") && !self.stalled {
            "stopped"
        } else {
            self.state(now).name()
        }
    }
    fn json(&self, now: u64) -> String {
        let state = self.state_name(now);
        let stop = match (&self.requested_by, &self.stop_outcome) {
            (Some(by), Some(outcome)) => format!(
                ",{},{}",
                log::field_str("requested_by", by),
                log::field_str("stop_outcome", outcome)
            ),
            _ => String::new(),
        };
        let last =
            log::timestamp(UNIX_EPOCH + Duration::from_millis(self.last().min(253402300799999)));
        let nullable = |n: Option<u64>| n.map_or("null".into(), |v| v.to_string());
        let flags = self
            .flags
            .iter()
            .map(|s| escape(s))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema":1,"agent":{},"task":{},"run_id":{},"state":"{state}","elapsed_ms":{},"process_count":{},"cpu_ms":{},"peak_memory":{},"exit_code":{},"flags":[{flags}],"last_progress":"{last}"{stop}}}"#,
            escape(crate::agent_name(&self.agent)),
            escape(&self.task),
            escape(&self.id),
            self.elapsed(now),
            self.pids.len(),
            nullable(self.cpu),
            nullable(self.peak),
            self.exit.map_or("null".into(), |v| v.to_string())
        )
    }
}

#[derive(Default)]
struct Tail {
    offset: u64,
    events: usize,
    created: Option<SystemTime>,
    skipping: bool,
    run: Run,
    emitted: Option<&'static str>,
    ledger_len: Option<u64>,
    recorded: BTreeSet<&'static str>,
}

impl Tail {
    fn emit(&mut self, now: u64, mut out: impl Write) -> io::Result<()> {
        let state = self.run.state_name(now);
        if self.emitted != Some(state) {
            writeln!(out, "{}", self.run.json(now))?;
            self.emitted = Some(state);
        }
        Ok(())
    }
    fn verdict(&mut self, dir: &Path) -> io::Result<()> {
        // A missing final sample can leave only the ledger identifying a watchdog stop.
        let missing_stop = self.run.exit == Some(-1) && !self.run.stalled;
        if !missing_stop && (self.run.exit != Some(0) || self.run.reviewed) {
            return Ok(());
        }
        let path = dir.join("ledger.jsonl");
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(());
        };
        if !meta.is_file() || meta.len() > 8 * 1024 * 1024 || self.ledger_len == Some(meta.len()) {
            return Ok(());
        }
        let ledger = crate::ledger::read(BufReader::new(File::open(path)?.take(8 * 1024 * 1024)))?;
        self.ledger_len = Some(meta.len());
        if let Some(stages) = ledger.runs.get(&self.run.id) {
            self.run.reviewed |= stages.contains_key("verdict");
            if missing_stop
                && let Some(Value::Object(end)) = stages.get("end")
                && end.get("exit").and_then(Value::as_i64) == Some(-1)
            {
                self.run.watchdog_end(end);
            }
        }
        Ok(())
    }
    fn poll(
        &mut self,
        dir: &Path,
        p: &Policy,
        now: u64,
        stream_changes: bool,
        out: impl Write,
    ) -> io::Result<()> {
        let mut quotas = Quotas::default();
        if p.quota_cap_points.is_some() {
            quotas.refresh(&crate::store::default_root())?;
        }
        self.poll_with_quotas(dir, p, &quotas, now, stream_changes, out)
    }

    fn poll_with_quotas(
        &mut self,
        dir: &Path,
        p: &Policy,
        quotas: &Quotas,
        now: u64,
        stream_changes: bool,
        mut out: impl Write,
    ) -> io::Result<()> {
        let file = File::open(dir.join("actions.jsonl"))?;
        let meta = file.metadata()?;
        let created = meta.created().ok();
        if self.created != created || meta.len() < self.offset {
            *self = Self {
                created,
                ..Self::default()
            };
        }
        let mut reader = BufReader::new(file);
        if self.offset < meta.len() {
            reader.seek(SeekFrom::Start(self.offset))?;
        }
        let mut bytes = Vec::new();
        while self.offset < meta.len() {
            bytes.clear();
            let n = reader
                .by_ref()
                .take(log::MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut bytes)?;
            let complete = bytes.ends_with(b"\n");
            if self.skipping || n > log::MAX_LINE {
                if n == 0 {
                    break;
                }
                if !self.skipping {
                    eprintln!("Aeon: oversized action skipped");
                }
                self.skipping = !complete;
                self.offset += n as u64;
                continue;
            }
            if !complete {
                break;
            }
            self.offset += n as u64;
            let Some(Value::Object(m)) = std::str::from_utf8(&bytes).ok().and_then(parse_json)
            else {
                eprintln!("Aeon: invalid action skipped");
                continue;
            };
            let m = &m;
            if number(m, "schema") != Some(1)
                || string(m, "type").is_none()
                || string(m, "run_id").is_none()
            {
                continue;
            }
            self.events += 1;
            if self.events > 200_000 {
                return Err(io::Error::other("too many actions"));
            }
            if string(m, "type") == Some("start") {
                self.emitted = None;
                self.ledger_len = None;
                self.recorded.clear();
            }
            self.run.apply(m, p);
            if stream_changes && string(m, "type") == Some("end") && self.run.exit == Some(-1) {
                self.verdict(dir)?;
            }
            if stream_changes
                && matches!(
                    string(m, "type"),
                    Some("start" | "sample" | "end" | "verdict")
                )
                && !self.run.id.is_empty()
                && let Some(ts) = string(m, "ts").and_then(millis)
            {
                self.emit(ts, &mut out)?;
            }
        }
        if !self.run.id.is_empty() {
            self.run.evaluate(dir, p, now);
            if self.run.spend.exceeded(p) {
                self.run.flags.insert("spend_cap");
            }
            if let Some(cap) = p.quota_cap_points {
                let exceeded =
                    quotas.exceeded(&self.run.id, &self.run.agent, self.run.ended_at, cap);
                if exceeded != self.run.flags.contains("quota_cap") {
                    self.emitted = None;
                    if exceeded {
                        self.run.flags.insert("quota_cap");
                    } else {
                        self.run.flags.remove("quota_cap");
                    }
                }
            }
            if !self.run.flags.is_subset(&self.recorded) {
                super::policy::record_flags(
                    dir,
                    &self.run.id,
                    &self.run.agent,
                    &self.run.task,
                    now,
                    self.run.flags.difference(&self.recorded).copied(),
                )?;
                self.recorded.extend(&self.run.flags);
            }
            self.verdict(dir)?;
            self.emit(now, out)?;
        }
        Ok(())
    }
}

fn discover(root: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let mut stack = vec![root.to_owned()];
    let mut logs = BTreeSet::new();
    let mut count = 0;
    while let Some(dir) = stack.pop() {
        for item in super::policy::read_logs(&dir)? {
            count += 1;
            if count > 100_000 {
                return Err(io::Error::other("too many log entries"));
            }
            let item = item?;
            let ty = item.file_type()?;
            if ty.is_dir() {
                stack.push(item.path())
            } else if ty.is_file() && item.file_name() == "actions.jsonl" {
                logs.insert(dir.clone());
            }
        }
    }
    Ok(logs)
}

pub(super) fn generation() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}
pub(super) fn request_path(dir: &Path, control: u64) -> PathBuf {
    dir.join(format!(".aeon-stop-{control}"))
}

fn caller(pid: u32) -> String {
    format!("aeon stop (pid {pid})")
}

// Publish a complete marker without replacing another caller's request.
fn publish(path: &Path) -> io::Result<bool> {
    let temp = path.with_extension(format!("{}.{}", std::process::id(), generation()));
    let mut file = File::create_new(&temp)?;
    let result = file
        .write_all(&std::process::id().to_le_bytes())
        .and_then(|_| fs::hard_link(&temp, path));
    drop(file);
    fs::remove_file(temp)?;
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Who asked the run with this control to stop.
pub(super) fn stop_requester(dir: &Path, control: u64) -> Option<String> {
    requester(&request_path(dir, control))
}

pub(super) fn requester(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() == 0 {
        return Some("aeon stop".into()); // a client that names no process
    }
    if meta.len() != 4 {
        return None;
    }
    let mut bytes = [0; 4];
    File::open(path).ok()?.read_exact(&mut bytes).ok()?;
    Some(caller(u32::from_le_bytes(bytes)))
}

// Observe the actual escalation, independent of elapsed time and exit code.
struct Tracked<'a, T> {
    tree: &'a mut T,
    forced: bool,
}
impl<T: ProcessTree> ProcessTree for Tracked<'_, T> {
    fn graceful(&mut self) {
        self.tree.graceful()
    }
    fn done(&mut self) -> io::Result<bool> {
        self.tree.done()
    }
    fn force(&mut self) -> io::Result<()> {
        self.tree.force()?;
        self.forced = true;
        Ok(())
    }
}

pub(super) fn shutdown(
    tree: &mut impl ProcessTree,
    actions: &mut log::ActionLog,
    by: Option<&str>,
    elapsed: impl FnMut() -> Duration,
    pause: impl FnMut(),
) -> io::Result<bool> {
    let ended = by.is_some() && tree.done()?;
    let mut tracked = Tracked {
        tree,
        forced: false,
    };
    if !ended {
        watchdog::stop(&mut tracked, elapsed, pause)?;
    }
    if let Some(by) = by {
        let outcome = if ended {
            "already_ended"
        } else if tracked.forced {
            "forced_after_grace"
        } else {
            "graceful"
        };
        actions.line(
            "stop",
            &log::join_fields(&[
                log::field_str("requested_by", by),
                log::field_str("outcome", outcome),
            ]),
        )?;
    }
    Ok(!ended)
}

fn ended(dir: &Path, tail: &Tail) -> io::Result<()> {
    if tail.run.stop && tail.run.flags.contains("stopped") {
        return Ok(());
    }
    if tail.run.stop_outcome.as_deref() != Some("already_ended") {
        let mut file = File::options()
            .append(true)
            .open(dir.join("actions.jsonl"))?;
        let meta = file.metadata()?;
        if meta.created().ok() != tail.created || meta.len() != tail.offset || tail.skipping {
            return Err(io::Error::other("log changed or incomplete"));
        }
        let event = serde_json::json!({"schema":1,"type":"stop","run_id":tail.run.id,
            "ts":log::timestamp(SystemTime::now()),"requested_by":caller(std::process::id()),
            "outcome":"already_ended"});
        file.write_all(format!("{event}\n").as_bytes())?;
    }
    Err(io::Error::other("run already ended"))
}

/// Sends `signal` to the run's object `aeon-run-<control>` (T1483).
fn send_control(
    client: Option<crate::signals::Signals>,
    control: u64,
    signal: crate::signals::Signal,
) -> crate::signals::Outcome {
    let Some(client) = client else {
        return crate::signals::Outcome::NoSuchTarget;
    };
    let to = crate::signals::SignalTarget::Object(super::control::object_name(control));
    // One request id for every try: the run drops a repeat.
    let options = liminal_net::signals::SendOptions {
        id: Some(liminal_net::signals::SendOptions::new_id()),
        value: None,
    };
    client.send_with(&to, signal, &options)
}

fn stop_run(
    id: &str,
    signal: crate::signals::Signal,
    client: impl FnOnce() -> Option<crate::signals::Signals>,
    tails: &mut BTreeMap<PathBuf, Tail>,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    // An archived run may share an ID with the current run.
    let live = tails
        .values()
        .any(|t| t.run.id == id && t.run.duration.is_none());
    let mut matching = tails
        .iter_mut()
        .filter(|(_, t)| !id.is_empty() && t.run.id == id && (!live || t.run.duration.is_none()));
    let (dir, tail) = matching
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown run ID"))?;
    if matching.next().is_some() {
        return Err(io::Error::other("ambiguous run ID"));
    }
    if tail.run.duration.is_some() {
        return ended(dir, tail);
    }
    let control = tail.run.control;
    if control == 0 {
        return Err(io::Error::other("wrapper lacks stop support"));
    }
    if !super::control::is_stop_verb(signal) {
        // No file fallback exists for pause, checkpoint or kill.
        return match send_control(client(), control, signal) {
            crate::signals::Outcome::Delivered(_) => Ok(()),
            crate::signals::Outcome::NoSuchTarget => Err(io::Error::other(
                "this wrapper has no signal support (only TERM, INT and HUP work, by the stop file)",
            )),
            crate::signals::Outcome::Refused(why) => Err(io::Error::other(why)),
        };
    }
    // Both paths: the wrapper ORs its stop sources, so this is idempotent.
    let _ = send_control(client(), control, signal);
    // Concurrent callers share the wrapper's single acknowledgement.
    let marker = request_path(dir, control);
    let owned = !tail.run.stop && publish(&marker)?;
    let until = Instant::now() + Duration::from_secs(5);
    let result = loop {
        pause();
        if let Err(err) = tail.poll(
            dir,
            &Policy::default(),
            epoch(SystemTime::now()),
            false,
            io::sink(),
        ) {
            break Err(err);
        }
        if tail.run.control != control || tail.run.id != id {
            break Err(io::Error::other("log replaced"));
        }
        if tail.run.duration.is_some() {
            break ended(dir, tail);
        }
        if Instant::now() >= until {
            break Err(io::Error::other("stop not acknowledged"));
        }
    };
    if owned {
        fs::remove_file(marker)?;
    }
    result
}

#[derive(Debug)]
pub enum Command {
    Runs,
    Watch,
    Stop(String),
    /// `aeon signal RUN SIG`: a control signal to the run (T1483).
    Signal(String, crate::signals::Signal),
}
impl Command {
    pub fn execute(&self, root: &Path, policy: Option<&Path>) -> io::Result<()> {
        let p = policy.map(Policy::load).transpose()?.unwrap_or_default();
        let mut tails = BTreeMap::<PathBuf, Tail>::new();
        let mut quotas = Quotas::default();
        let mut initial = true;
        let mut out = io::stdout().lock();
        loop {
            let dirs = discover(root)?;
            if p.quota_cap_points.is_some() {
                quotas.refresh(&crate::store::default_root())?;
            }
            let now = epoch(SystemTime::now());
            tails.retain(|dir, _| dirs.contains(dir));
            for dir in dirs {
                let tail = tails.entry(dir.clone()).or_default();
                if !matches!(self, Self::Watch) {
                    tail.poll_with_quotas(&dir, &p, &quotas, now, false, io::sink())?
                } else {
                    tail.poll_with_quotas(&dir, &p, &quotas, now, !initial, &mut out)?
                }
            }
            match self {
                Self::Runs => {
                    let rows = tails
                        .values()
                        .filter(|t| !t.run.id.is_empty())
                        .map(|t| t.run.json(now))
                        .collect::<Vec<_>>();
                    return writeln!(out, "[{}]", rows.join(","));
                }
                Self::Stop(id) | Self::Signal(id, _) => {
                    let signal = match self {
                        Self::Signal(_, s) => *s,
                        _ => crate::signals::Signal::TERM,
                    };
                    let client = || crate::signals::client().ok();
                    return stop_run(id, signal, client, &mut tails, || {
                        std::thread::sleep(Duration::from_millis(50))
                    });
                }
                Self::Watch => {
                    initial = false;
                    out.flush()?;
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod replay_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::{GRACE, watchdog};
    use crate::signals::Signal;
    use std::cell::Cell;

    struct Tree {
        honours: bool,
        calls: Vec<&'static str>,
    }

    impl watchdog::ProcessTree for Tree {
        fn graceful(&mut self) {
            self.calls.push("graceful");
        }
        fn done(&mut self) -> io::Result<bool> {
            Ok(self.honours && !self.calls.is_empty())
        }
        fn force(&mut self) -> io::Result<()> {
            self.calls.push("forced");
            Ok(())
        }
    }

    fn assert_record(dir: &Path, outcome: &str) {
        let by = caller(std::process::id());
        let log = fs::read_to_string(dir.join("actions.jsonl")).unwrap();
        let event = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|e| e["type"] == "stop")
            .unwrap();
        assert_eq!(event["requested_by"], by);
        assert_eq!(event["outcome"], outcome);
        let policy = dir.join("policy.json");
        fs::write(&policy, r#"{"idle_minutes":1}"#).unwrap();
        let mut output = vec![];
        crate::run::policy::runs(dir, Some(&policy), &mut output).unwrap();
        let rows: serde_json::Value = serde_json::from_slice(&output).unwrap();
        let mut tail = Tail::default();
        tail.poll(dir, &Policy::load(&policy).unwrap(), 0, false, io::sink())
            .unwrap();
        let stream: serde_json::Value = serde_json::from_str(&tail.run.json(0)).unwrap();
        for row in [&rows[0], &stream] {
            assert_eq!(row["requested_by"], by);
            assert_eq!(row["stop_outcome"], outcome);
            if outcome == "already_ended" {
                assert_ne!(row["state"], "stopped");
                assert_eq!(row["flags"], serde_json::json!([]));
            } else {
                assert_eq!(row["state"], "stopped");
                assert_eq!(row["flags"], serde_json::json!(["stopped"]));
            }
        }
    }

    #[test]
    fn weekly_quota_tracks_ledger_changes_without_new_actions() {
        let root = std::env::temp_dir().join(format!("quota-{}", generation()));
        let logs = root.join("logs");
        let dir = logs.join("day/task");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir(crate::store::ledger_dir(&root)).unwrap();
        let config = root.join("policy.json");
        fs::write(&config, r#"{"quota_cap_points":2.5,"spend_cap_usd":1.25}"#).unwrap();
        let p = Policy::load(&config).unwrap();
        fs::write(
            dir.join("actions.jsonl"),
            concat!(
                "{\"schema\":1,\"type\":\"start\",\"run_id\":\"r\",\"agent\":\"codex\"}\n",
                "{\"schema\":1,\"type\":\"spend\",\"run_id\":\"r\",\"cost_usd\":1.26}\n"
            ),
        )
        .unwrap();
        let mut ledger =
            File::create(crate::store::ledger_dir(&root).join("2026-12-14.jsonl")).unwrap();
        writeln!(
            ledger,
            "{}",
            serde_json::json!({"event":"start","agent":"Codex","run_id":"r",
            "ts":"2026-12-18T10:00:00Z","window":"weekly","quota_before_pct":40,
            "quota_reset":"2026-12-19T00:00:00Z"})
        )
        .unwrap();
        let mut quotas = Quotas::default();
        let mut tail = Tail::default();
        for (agent, window, at, used, reset, breach) in [
            ("Codex", "weekly", "10:01", 42.5, 19, false),
            ("Other", "weekly", "10:02", 90., 19, false),
            ("Codex", "5h", "10:03", 99., 19, false),
            ("Codex", "weekly", "10:05", 42.51, 19, true),
            ("Codex", "weekly", "10:04", 41., 19, true),
            // Within a week of start, so only the reset mismatch rules it out.
            ("Codex", "weekly", "10:06", 50., 20, false),
            ("Codex", "weekly", "10:07", 50., 26, false),
        ] {
            writeln!(
                ledger,
                "{}",
                serde_json::json!({"event":"probe","agent":agent,"window":window,
                "ts":format!("2026-12-18T{at}:00Z"),"used_pct":used,
                "resets_at":format!("2026-12-{reset}T00:00:00Z")})
            )
            .unwrap();
            quotas.refresh(&root).unwrap();
            tail.poll_with_quotas(&dir, &p, &quotas, 0, false, io::sink())
                .unwrap();
            assert_eq!(tail.run.flags.contains("quota_cap"), breach, "{at}");
            assert!(tail.run.flags.contains("spend_cap"));
            let mut out = Vec::new();
            policy::runs_in(&logs, &root, Some(&config), &mut out).unwrap();
            let rows: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(rows[0]["flags"], serde_json::json!(tail.run.flags));
        }
        drop(ledger);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_weekly_cap_also_counts_readings_only_the_database_holds() {
        let root = std::env::temp_dir().join(format!("quota-db-{}", generation()));
        fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let start = serde_json::json!({"event":"start","agent":"Codex","run_id":"r",
            "ts":"2026-12-18T10:00:00Z","window":"weekly","quota_before_pct":40,
            "quota_reset":"2026-12-22T00:00:00Z"});
        fs::write(crate::store::records_file(&root), format!("{start}\n")).unwrap();
        let db = rusqlite::Connection::open(crate::store::ledger_db(&root)).unwrap();
        db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
        let mut quotas = Quotas::default();
        quotas.refresh(&root).unwrap();
        assert!(!quotas.exceeded("r", "Codex", None, 2.5));
        // `aeon run` stores Codex's week under its position.
        let blob = "x".repeat(8192);
        db.execute_batch(&format!(
            "INSERT INTO quota VALUES('Codex','primary','2026-12-18T10:05:00Z',43,
             '2026-12-22T00:00:00Z','{blob}')"
        ))
        .unwrap();
        quotas.refresh(&root).unwrap();
        assert!(quotas.exceeded("r", "Codex", None, 2.5));
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn policy_flags_survive_repeated_watch_and_runs() {
        let root = std::env::temp_dir().join(format!("flags-{}", generation()));
        let dir = root.join("logs/day/task");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("actions.jsonl"), concat!(
            "{\"schema\":1,\"type\":\"start\",\"run_id\":\"r\",\"agent\":\"offline\",\"task\":\"T1\",\"ts\":\"2026-01-01T00:00:00Z\"}\n",
            "{\"schema\":1,\"type\":\"net\",\"run_id\":\"r\"}\n"
        )).unwrap();
        let config = root.join("policy.json");
        fs::write(&config, r#"{"no_network_agents":["offline"]}"#).unwrap();
        let policy = Policy::load(&config).unwrap();
        let now = millis("2026-01-01T01:00:00.000Z").unwrap();
        for _ in 0..2 {
            Tail::default()
                .poll(&dir, &policy, now, true, io::sink())
                .unwrap();
        }
        let path = dir.join("flags.jsonl");
        let original = fs::read_to_string(&path).unwrap();
        super::super::policy::runs(&root, Some(&config), io::sink()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), original);
        assert_eq!(original.lines().count(), 1);
        let flag: serde_json::Value = serde_json::from_str(&original).unwrap();
        assert_eq!(flag["flag"], "network");
        assert_eq!(flag["task"], "T1");
        fs::remove_file(dir.join("actions.jsonl")).unwrap();
        let summary = crate::ledger::db::build(&root).unwrap();
        assert_eq!((summary.rows, summary.skips), (1, 0));
        use crate::report::hourly::{document, parse_time};
        let doc = document(&root, parse_time("2026-01-02T01:00:00Z").unwrap());
        assert_eq!(doc["cover"]["flags"], serde_json::json!([flag]));
        let earlier = document(&root, parse_time("2026-01-01T01:00:00.000Z").unwrap());
        assert_eq!(earlier["cover"]["flags"], serde_json::json!([]));
        fs::remove_dir_all(root).unwrap();
    }

    fn check_stop(honours: bool) {
        let dir = std::env::temp_dir().join(format!("aeon-stop-{honours}-{}", generation()));
        let path = dir.join("actions.jsonl");
        let mut actions = log::ActionLog::create(&path, "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let mut tail = Tail::default();
        tail.poll(&dir, &Policy::default(), 0, false, io::sink())
            .unwrap();
        let mut tails = BTreeMap::from([(dir.clone(), tail)]);
        let mut tree = Tree {
            honours,
            calls: vec![],
        };
        let clock = Cell::new(Duration::ZERO);
        // Advance the owning wrapper synchronously while the client waits.
        // No run object (an old wrapper): the stop goes by the marker.
        let scratch = crate::signals::testing::Scratch::new();
        stop_run(
            "r",
            Signal::TERM,
            || Some(scratch.client()),
            &mut tails,
            || {
                assert!(request_path(&dir, 42).is_file());
                let by = requester(&request_path(&dir, 42)).unwrap();
                actions.stopped = shutdown(
                    &mut tree,
                    &mut actions,
                    Some(&by),
                    || clock.get(),
                    || clock.set(clock.get() + Duration::from_millis(50)),
                )
                .unwrap();
                actions.close_with(120000).unwrap();
            },
        )
        .unwrap();
        drop(actions);
        assert!(!request_path(&dir, 42).exists());
        if honours {
            assert_eq!(tree.calls, ["graceful"]);
            assert_eq!(clock.get(), Duration::ZERO);
        } else {
            assert_eq!(tree.calls, ["graceful", "forced"]);
            assert_eq!(clock.get(), GRACE);
        }
        let before = fs::read_to_string(&path).unwrap();
        assert_record(
            &dir,
            if honours {
                "graceful"
            } else {
                "forced_after_grace"
            },
        );
        assert_eq!(before.matches(r#""type":"stop""#).count(), 1);
        Command::Stop("r".into()).execute(&dir, None).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A run reads the marker of its own control only, and the sender is
    /// named when the marker holds a process ID.
    #[test]
    fn a_stop_marker_names_its_sender() {
        let dir = std::env::temp_dir().join(format!("aeon-marker-{}", generation()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(stop_requester(&dir, 42), None);
        File::create(request_path(&dir, 42)).unwrap();
        assert_eq!(stop_requester(&dir, 42).as_deref(), Some("aeon stop"));
        // Another control's marker is not ours.
        assert_eq!(stop_requester(&dir, 43), None);
        assert!(publish(&request_path(&dir, 43)).unwrap());
        let by = stop_requester(&dir, 43).unwrap();
        assert!(by.starts_with("aeon stop (pid "), "{by}");
        fs::remove_dir_all(dir).unwrap();
    }

    fn live_run(name: &str) -> (PathBuf, log::ActionLog, BTreeMap<PathBuf, Tail>) {
        let dir = std::env::temp_dir().join(format!("aeon-{name}-{}", generation()));
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let mut tail = Tail::default();
        tail.poll(&dir, &Policy::default(), 0, false, io::sink())
            .unwrap();
        (dir.clone(), actions, BTreeMap::from([(dir, tail)]))
    }

    /// Study test 5: no run object (an old wrapper): a control signal other
    /// than a stop fails clearly and writes no marker.
    #[test]
    fn a_control_signal_needs_the_run_object() {
        let (dir, actions, mut tails) = live_run("noobj");
        let scratch = crate::signals::testing::Scratch::new();
        for name in ["USR1", "TSTP", "CONT", "QUIT", "KILL", "USR2"] {
            let s = crate::signals::by_name(name).unwrap();
            let err = stop_run(
                "r",
                s,
                || Some(scratch.client()),
                &mut tails,
                || panic!("no wait"),
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("no signal support"),
                "{name}: {err}"
            );
        }
        assert!(!request_path(&dir, 42).exists());
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    /// `aeon signal RUN SIG` reaches the run's object `aeon-run-<control>`.
    #[test]
    fn a_control_signal_goes_to_the_run_object() {
        let (dir, actions, mut tails) = live_run("obj");
        let scratch = crate::signals::testing::Scratch::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let _object = crate::signals::Listener::object(
            scratch.client(),
            &super::super::control::object_name(42),
            |_| Ok(()),
            move |f| {
                let _ = tx.send(f);
            },
        )
        .unwrap();
        stop_run(
            "r",
            Signal::USR1,
            || Some(scratch.client()),
            &mut tails,
            || panic!("no wait"),
        )
        .unwrap();
        let fire = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(fire.signal, Signal::USR1);
        assert_eq!(fire.sender, std::process::id());
        assert!(
            fire.id.as_deref().is_some_and(|id| !id.is_empty()),
            "a request id"
        );
        let req =
            super::super::control::Request::from_fire(&fire, super::super::control::Via::Object);
        assert_eq!(req.id, fire.id, "the run keeps the request id");
        assert!(!request_path(&dir, 42).exists());
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A paused run shows `paused` in `aeon runs`/`watch`, and its pause
    /// counts against no clock.
    #[test]
    fn a_paused_run_shows_paused() {
        let (dir, mut actions, mut tails) = live_run("paused");
        actions
            .line(
                "signal",
                r#""signal":"TSTP","action":"pause","outcome":"paused""#,
            )
            .unwrap();
        let tail = tails.get_mut(&dir).unwrap();
        tail.poll(&dir, &Policy::default(), 0, false, io::sink())
            .unwrap();
        assert!(tail.run.paused);
        assert_eq!(tail.run.state_name(epoch(SystemTime::now())), "paused");
        let row: serde_json::Value =
            serde_json::from_str(&tail.run.json(epoch(SystemTime::now()))).unwrap();
        assert_eq!(row["state"], "paused");
        actions
            .line(
                "signal",
                r#""signal":"CONT","action":"resume","outcome":"resumed","paused_ms":5000"#,
            )
            .unwrap();
        tail.poll(&dir, &Policy::default(), 0, false, io::sink())
            .unwrap();
        assert!(!tail.run.paused);
        assert_eq!(tail.run.paused_ms, 5000);
        assert_ne!(tail.run.state_name(epoch(SystemTime::now())), "paused");
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn completed_tree_is_not_signalled_when_request_races_exit() {
        let dir = std::env::temp_dir().join(format!("aeon-race-{}", generation()));
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let mut tail = Tail::default();
        tail.poll(&dir, &Policy::default(), 0, false, io::sink())
            .unwrap();
        let mut tails = BTreeMap::from([(dir.clone(), tail)]);
        let mut tree = Tree {
            honours: true,
            calls: vec!["exited"],
        };
        let err = stop_run(
            "r",
            Signal::TERM,
            || None,
            &mut tails,
            || {
                let path = request_path(&dir, 42);
                assert!(!publish(&path).unwrap());
                let by = requester(&path).unwrap();
                actions.stopped = shutdown(
                    &mut tree,
                    &mut actions,
                    Some(&by),
                    || Duration::ZERO,
                    || panic!("unexpected wait"),
                )
                .unwrap();
                actions.close_with(100).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "run already ended");
        assert_eq!(tree.calls, ["exited"]);
        drop(actions);
        assert_record(&dir, "already_ended");
        assert_eq!(
            fs::read_to_string(dir.join("actions.jsonl"))
                .unwrap()
                .matches(r#""type":"stop""#)
                .count(),
            1
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn graceful_stop_is_idempotent() {
        check_stop(true);
    }

    #[test]
    fn ignored_stop_forces_after_grace_once() {
        check_stop(false);
    }

    #[test]
    fn unknown_and_ended_runs_do_not_request_a_stop() {
        let dir = std::env::temp_dir().join(format!("aeon-ended-{}", generation()));
        let mut actions = log::ActionLog::create(&dir.join("actions.jsonl"), "r").unwrap();
        actions
            .line("start", &log::field_u64("control", 42))
            .unwrap();
        let stop = |id: &str| Command::Stop(id.into()).execute(&dir, None);
        assert_eq!(stop("unknown").unwrap_err().kind(), io::ErrorKind::NotFound);
        actions.close_with(100).unwrap();
        assert_eq!(stop("r").unwrap_err().to_string(), "run already ended");
        assert_record(&dir, "already_ended");
        assert!(!request_path(&dir, 42).exists());
        drop(actions);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn watch_recovers_loop_stop_from_matching_ledger_end() {
        let dir = std::env::temp_dir().join(format!("loop-end-{}", generation()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("actions.jsonl"), concat!(
            "{\"schema\":1,\"type\":\"start\",\"run_id\":\"r\",\"ts\":\"2026-01-01T00:00:00.000Z\"}\n",
            "{\"schema\":1,\"type\":\"end\",\"run_id\":\"r\",\"ts\":\"2026-01-01T00:02:00.000Z\",\"exit_code\":-1,\"stopped\":true}\n"
        )).unwrap();
        let end = serde_json::json!({"event":"end","run_id":"r","exit":-1,
            "reason":"looping: retry x121","last_progress":"2026-01-01T00:01:00.000Z"});
        fs::write(dir.join("ledger.jsonl"), format!("{end}\n")).unwrap();
        let mut out = Vec::new();
        Tail::default()
            .poll(
                &dir,
                &Policy::default(),
                millis("2026-01-01T00:03:00.000Z").unwrap(),
                true,
                &mut out,
            )
            .unwrap();
        let rows: Vec<Value> = serde_json::Deserializer::from_slice(&out)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["state"], "stalled");
        assert_eq!(rows[1]["last_progress"], end["last_progress"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn watchdog_end_preserves_progress_without_a_final_sample() {
        for reason in ["stall", "stalled: no progress", "looping: retry x121"] {
            let mut run = Run::default();
            let start = "2026-01-01T00:00:00.000Z";
            for event in [
                serde_json::json!({"type":"start","run_id":"r","ts":start}),
                serde_json::json!({"type":"end","run_id":"r","exit_code":-1,
                    "reason":reason,"stopped":true,"last_progress":"2026-01-01T00:01:00.000Z"}),
            ] {
                run.apply(event.as_object().unwrap(), &Policy::default());
            }
            assert_eq!(run.state_name(run.start + 31 * 60_000), "stalled");
            assert_eq!(run.last(), run.start + 60_000);
        }
    }

    #[test]
    fn probation_watch_uses_recorded_limits_and_review_flag() {
        let start = serde_json::json!({"type":"start","run_id":"id","probation":true});
        let mut run = Run::default();
        run.apply(start.as_object().unwrap(), &Policy::default());
        assert_eq!(run.state_name(run.start + 900_000), "stalled");
        assert!(run.flags.contains("review_required"));
    }

    #[test]
    fn output_resets_idle_without_resetting_duration() {
        let dir = std::env::temp_dir().join(format!("aeon-idle-{}", generation()));
        let p = Policy {
            idle_minutes: Some(1),
            max_duration_minutes: Some(2),
            ..Policy::default()
        };
        let mut run = Run {
            start: millis("2024-02-29T00:00:00.000Z").unwrap(),
            ..Run::default()
        };
        assert_eq!(run.start, 1709164800000);
        run.evaluate(&dir, &p, run.start + 59999);
        assert!(run.flags.is_empty());
        run.evaluate(&dir, &p, run.start + 120000);
        assert_eq!(run.flags, BTreeSet::from(["no_output"]));
        run.last_output = run.start + 120000;
        run.evaluate(&dir, &p, run.start + 120001);
        assert_eq!(run.flags, BTreeSet::from(["duration_cap"]));
    }

    #[test]
    fn check_path_components_and_executable_position() {
        let root = Path::new("repo");
        assert!(inside(root, Path::new("src/../file")));
        assert!(!inside(root, Path::new("../repo2/file")));
        let policy = Policy {
            forbidden_commands: vec!["tool".into()],
            ..Policy::default()
        };
        let event = serde_json::json!({"command":"dir with spaces/tool.exe a","argv":["dir with spaces/tool.exe","a"]});
        assert!(policy::forbidden(
            event.as_object().unwrap(),
            &policy.forbidden_commands
        ));
        assert!(!policy::forbidden(
            serde_json::json!({"command":"toolbox tool"})
                .as_object()
                .unwrap(),
            &policy.forbidden_commands
        ));
    }

    #[test]
    fn a_missing_run_log_folder_is_named() {
        let root = std::env::temp_dir().join(format!("aeon-no-runs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // The commands as main.rs runs them.
        use crate::run::supervise::Command;
        for command in [Command::Runs, Command::Watch, Command::Stop("r1".into())] {
            let err = command.execute(&root, None).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::NotFound);
            let text = err.to_string();
            assert!(text.contains(root.to_str().unwrap()), "{text}");
            assert!(text.contains("--root"), "{text}");
        }
    }
}
