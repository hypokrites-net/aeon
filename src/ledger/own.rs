// SPDX-License-Identifier: BSD-3-Clause
//! T1745: the runs in Aeon's own event log (`events.jsonl`), as rows of
//! records.db and as ledger records for the reports that replay them.
//!
//! Each run is one [`Run`], folded from its events; folding an event twice
//! changes nothing. `own_run` keeps the folded runs and `own_cursor` how far
//! the log was read, both inside records.db, so every copy of it fills itself.
//! [`catch_up`] reads only what is new and commits the rows together with the
//! cursor: an interrupted pass leaves nothing half done. A run that is also in
//! the imported records keeps every value the records gave it; the events fill
//! in what is missing. What no event says
//! (a landing, an exit code, a cost) stays unknown.

use crate::protocol::{a2a, cdevents};
use crate::report::hourly::parse_time;
use chrono::{DateTime, Utc};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Time = DateTime<Utc>;

/// `PRAGMA user_version` of a records.db with the tables and columns below.
pub const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS own_run (run_id TEXT PRIMARY KEY, state TEXT NOT NULL, kept TEXT);
CREATE TABLE IF NOT EXISTS own_cursor (id INTEGER PRIMARY KEY CHECK (id = 1),
  offset INTEGER NOT NULL, tail BLOB NOT NULL);
";

/// Bytes of the log taken in one transaction.
const CHUNK: u64 = 4 * 1024 * 1024;
/// Bytes before the cursor that tell this log from another one.
const TAIL: u64 = 64;

pub fn log(root: &Path) -> PathBuf {
    root.join("events.jsonl")
}

/// One start of a run. A dispatcher may start the same run ID again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Attempt {
    /// False when only the end was seen: the key is then no start time.
    started: bool,
    end: Option<String>,
    state: Option<String>,
    exit: Option<i64>,
    input: Option<i64>,
    output: Option<i64>,
    cached: Option<i64>,
    usd: Option<(f64, String)>,
}

/// A delivery stage: a landing, a rejection, a review or a test run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stage {
    ts: String,
    /// landed, rejected or superseded; None for a review, which decides nothing.
    result: Option<String>,
    /// What a review reported: reviewed, or a test run's outcome.
    review: Option<String>,
    reason: Option<String>,
    repo: Option<String>,
    commit: Option<String>,
    added: Option<i64>,
    removed: Option<i64>,
    test_lines: Option<i64>,
    code_lines: Option<i64>,
    usd: Option<(f64, String)>,
}

/// Files and lines of a run, from its `change` artifact or its SMF/1 result.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Lines {
    ts: String,
    files: Option<i64>,
    added: Option<i64>,
    removed: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Run {
    task: Option<String>,
    project: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    log: Option<String>,
    smf: Option<String>,
    change: Option<Lines>,
    reported: Option<Lines>,
    /// By start time.
    attempts: BTreeMap<String, Attempt>,
    /// By event ID.
    stages: BTreeMap<String, Stage>,
}

/// UTC with milliseconds, so times compare as text.
fn stamp(raw: &str) -> Option<String> {
    let t = DateTime::parse_from_rfc3339(raw).ok()?;
    Some(
        t.to_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    )
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn cost(v: &Value) -> Option<(f64, String)> {
    let usd = v["liminal.cost.usd"]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.)?;
    let kind = v["liminal.cost.kind"].as_str()?;
    crate::protocol::COST_KINDS
        .contains(&kind)
        .then(|| (usd, kind.to_owned()))
}

/// `N +A -R`, the SMF/1 `files` line; anything else is no figure.
fn smf_lines(raw: &str) -> Option<(i64, i64, i64)> {
    let mut words = raw.split_whitespace();
    let files = words.next()?.parse().ok()?;
    let added = words.next()?.strip_prefix('+')?.parse().ok()?;
    let removed = words.next()?.strip_prefix('-')?.parse().ok()?;
    words.next().is_none().then_some((files, added, removed))
}

/// The folder of a `file://` URL.
fn folder(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let drive = path.as_bytes().get(2) == Some(&b':');
    let path = if drive { &path[1..] } else { path };
    path.rsplit_once('/').map(|(dir, _)| dir.to_owned())
}

/// The run an event belongs to. An event sent without a run ID is kept under
/// its task: which run it meant is not known.
fn key(event: &Value) -> Option<String> {
    text(&event["lmrun"]).or_else(|| text(&event["lmtask"]).map(|t| format!("task:{t}")))
}

/// Add one event; None when it says nothing about a run.
fn fold(runs: &mut BTreeMap<String, Run>, event: &Value) -> Option<String> {
    let kind = event["type"].as_str()?;
    if kind != a2a::STATUS_TYPE && kind != a2a::ARTIFACT_TYPE && !cdevents::TYPES.contains(&kind) {
        return None;
    }
    let id = key(event)?;
    let ts = stamp(event["time"].as_str()?)?;
    let run = runs.entry(id.clone()).or_default();
    for (field, name) in [
        (&mut run.task, "lmtask"),
        (&mut run.project, "lmproject"),
        (&mut run.agent, "lmagent"),
        (&mut run.model, "lmmodel"),
        (&mut run.effort, "lmeffort"),
    ] {
        if field.is_none() {
            *field = text(&event[name]);
        }
    }
    let data = &event["data"];
    if kind == a2a::STATUS_TYPE {
        run.status(ts, data);
    } else if kind == a2a::ARTIFACT_TYPE {
        run.artifact(ts, &data["artifact"]);
    } else {
        run.stage(ts, kind, event);
    }
    Some(id)
}

impl Run {
    fn status(&mut self, ts: String, data: &Value) {
        let Some(state) = data["status"]["state"].as_str() else {
            return;
        };
        let word = match state {
            "TASK_STATE_COMPLETED" => Some("completed"),
            "TASK_STATE_FAILED" => Some("failed"),
            "TASK_STATE_CANCELED" => Some("canceled"),
            _ => None,
        };
        let current = self.attempts.range(..=ts.clone()).next_back();
        let at = match (state, current) {
            // The state that opens a run: a start of its own each time.
            ("TASK_STATE_SUBMITTED", _) => ts.clone(),
            (_, Some((at, _))) => at.clone(),
            (_, None) => ts.clone(),
        };
        let attempt = self.attempts.entry(at).or_default();
        attempt.started |= matches!(state, "TASK_STATE_SUBMITTED" | "TASK_STATE_WORKING");
        let usage = &data["metadata"];
        let n = |k: &str| usage[k].as_i64().filter(|n| *n >= 0);
        attempt.input = n("gen_ai.usage.input_tokens").or(attempt.input);
        attempt.output = n("gen_ai.usage.output_tokens").or(attempt.output);
        attempt.cached = n("gen_ai.usage.cache_read.input_tokens").or(attempt.cached);
        attempt.usd = cost(usage).or(attempt.usd.take());
        if let Some(word) = word {
            // Aeon says completed only when the command exited 0.
            attempt.exit = usage["liminal.exit"]
                .as_i64()
                .or((word == "completed").then_some(0));
            attempt.end = Some(ts);
            attempt.state = Some(word.into());
        }
        if self.model.is_none() {
            self.model = text(&usage["gen_ai.request.model"]);
        }
    }

    fn artifact(&mut self, ts: String, artifact: &Value) {
        let part = &artifact["parts"][0];
        let newer = |old: &Option<Lines>| old.as_ref().is_none_or(|l| l.ts <= ts);
        match artifact["name"].as_str() {
            Some("logs") => {
                if let Some(dir) = part["url"].as_str().and_then(folder) {
                    self.log = Some(dir);
                }
            }
            Some("change") if newer(&self.change) => {
                let c = &part["data"];
                self.change = Some(Lines {
                    files: c["files"].as_array().map(|f| f.len() as i64),
                    added: c["added"].as_i64(),
                    removed: c["removed"].as_i64(),
                    ts,
                });
            }
            Some("result") if newer(&self.reported) => {
                let c = &part["data"];
                self.smf = text(&c["text"]);
                let found = c["fields"]["files"].as_str().and_then(smf_lines);
                self.reported = found.map(|(files, added, removed)| Lines {
                    ts,
                    files: Some(files),
                    added: Some(added),
                    removed: Some(removed),
                });
            }
            _ => {}
        }
    }

    fn stage(&mut self, ts: String, kind: &str, event: &Value) {
        let data = &event["data"];
        let custom = &data["customData"];
        let content = &data["subject"]["content"];
        let (result, review) = match kind {
            cdevents::CHANGE_MERGED => (Some("landed".into()), None),
            cdevents::CHANGE_ABANDONED => match custom["liminal.reason"].as_str() {
                Some(r) if cdevents::REASONS.contains(&r) => (Some(r.to_owned()), None),
                _ => return,
            },
            cdevents::CHANGE_REVIEWED => (None, Some("reviewed".into())),
            cdevents::TEST_FINISHED => match text(&content["outcome"]) {
                Some(outcome) => (None, Some(outcome)),
                None => return,
            },
            _ => return,
        };
        let change = &custom["liminal.change"];
        let n = |k: &str| change[k].as_i64().filter(|n| *n >= 0);
        let id = text(&event["id"]).unwrap_or_else(|| ts.clone());
        self.stages.insert(
            id,
            Stage {
                result,
                review,
                reason: text(&content["reason"]),
                repo: text(&content["repository"]["id"]).filter(|r| r != "unknown"),
                commit: text(&change["commit"]),
                added: n("added"),
                removed: n("removed"),
                test_lines: n("test_lines"),
                code_lines: n("code_lines"),
                usd: cost(custom),
                ts,
            },
        );
    }

    /// The newest start, with its time when that was seen.
    fn last(&self) -> Option<(Option<&str>, &Attempt)> {
        let (at, a) = self.attempts.last_key_value()?;
        Some((a.started.then_some(at.as_str()), a))
    }

    fn start(&self) -> Option<&str> {
        let (at, a) = self.attempts.first_key_value()?;
        a.started.then_some(at)
    }

    /// The end, once the newest start has ended.
    fn end(&self) -> Option<&Attempt> {
        self.last().map(|l| l.1).filter(|a| a.end.is_some())
    }

    /// Seconds worked, over every start; None while one is open or unknown.
    fn seconds(&self) -> Option<f64> {
        self.end()?;
        let mut ms = 0;
        for (at, a) in &self.attempts {
            // A start that never ended (a killed dispatcher) has no length.
            let Some(end) = &a.end else { continue };
            if !a.started {
                return None;
            }
            ms += (parse_time(end)? - parse_time(at)?).num_milliseconds();
        }
        Some(ms as f64 / 1000.)
    }

    fn sum(&self, field: impl Fn(&Attempt) -> Option<i64>) -> Option<i64> {
        self.attempts
            .values()
            .filter_map(field)
            .reduce(i64::saturating_add)
    }

    fn tokens(&self) -> (Option<i64>, Option<i64>, Option<i64>) {
        let input = self.sum(|a| a.input);
        let fresh = input.zip(self.sum(|a| a.cached)).map(|(i, c)| i - c);
        (
            input,
            self.sum(|a| a.output),
            fresh.filter(|fresh| *fresh >= 0),
        )
    }

    /// The cost an outcome event gave, else the sum the run reported.
    pub(crate) fn usd(&self) -> Option<(f64, String)> {
        let stated = self.stages.values().filter(|s| s.usd.is_some());
        if let Some(s) = stated.max_by(|a, b| a.ts.cmp(&b.ts)) {
            return s.usd.clone();
        }
        let mut all = self.attempts.values().filter_map(|a| a.usd.clone());
        let (first, kind) = all.next()?;
        // Costs of different kinds do not add up to one of either.
        all.try_fold((first, kind), |(sum, kind), (usd, k)| {
            (k == kind).then_some((sum + usd, kind))
        })
    }

    fn landing(&self) -> Option<&Stage> {
        self.stages
            .values()
            .filter(|s| s.result.as_deref() == Some("landed"))
            .max_by(|a, b| a.ts.cmp(&b.ts))
    }

    /// The run's result and when it was decided: the newest outcome event,
    /// else failed when Aeon saw the run fail or be canceled. A run started
    /// again after a rejection is undecided again; a landing stands.
    fn outcome(&self) -> Option<(&str, &str)> {
        let last = self.last();
        let decided = self
            .stages
            .values()
            .filter(|s| s.result.is_some())
            .max_by(|a, b| a.ts.cmp(&b.ts));
        if let Some(s) = decided {
            let result = s.result.as_deref()?;
            let again = last.is_some_and(|(at, _)| at.is_some_and(|at| at > s.ts.as_str()));
            if !again || result == "landed" {
                return Some((result, &s.ts));
            }
        }
        let a = self.end()?;
        matches!(a.state.as_deref(), Some("failed" | "canceled"))
            .then_some(("failed", a.end.as_deref()?))
    }

    fn lines(&self) -> Option<&Lines> {
        self.change.as_ref().or(self.reported.as_ref())
    }

    /// This run as the ledger records the reports read.
    fn records(&self, id: &str) -> Vec<Value> {
        let record = |event: &str, ts: &str, fields: Value| {
            let mut r = Map::new();
            let base = json!({"event": event, "run_id": id, "ts": ts, "agent": self.agent,
                "task": self.task, "project": self.project, "model": self.model,
                "effort": self.effort, "source": "events"});
            for part in [base, fields] {
                if let Value::Object(part) = part {
                    r.extend(part.into_iter().filter(|(_, v)| !v.is_null()));
                }
            }
            Value::Object(r)
        };
        let mut out = Vec::new();
        if let Some(at) = self.start() {
            out.push(record("start", at, json!({})));
        }
        // Only an exact cost is money spent; a share or an estimate is not.
        let mut usd = self.usd().filter(|u| u.1 == "exact").map(|u| u.0);
        if let Some(a) = self.end() {
            let (input, output, fresh) = self.tokens();
            let tokens = (input.is_some() || output.is_some()).then(|| {
                let mut t = Map::new();
                for (k, v) in [("in", input), ("out", output), ("fresh_in", fresh)] {
                    if let Some(v) = v {
                        t.insert(k.into(), v.into());
                    }
                }
                Value::Object(t)
            });
            let lines = self.lines();
            out.push(record(
                "end",
                a.end.as_deref().unwrap_or_default(),
                json!({"exit": a.exit, "duration_s": self.seconds(), "tokens": tokens,
                    "files": lines.and_then(|l| l.files),
                    "lines_added": lines.and_then(|l| l.added),
                    "lines_deleted": lines.and_then(|l| l.removed),
                    "cost_usd": usd.take()}),
            ));
        }
        for s in self.stages.values().filter(|s| s.review.is_some()) {
            out.push(record(
                "verdict",
                &s.ts,
                json!({"verdict": "reviewed", "outcome": s.review,
                    "reasons": s.reason.as_ref().map(|r| [r])}),
            ));
        }
        if let Some(s) = self.landing() {
            out.push(record(
                "outcome",
                &s.ts,
                json!({"result": "landed", "repo": s.repo, "commit": s.commit,
                    "landed_added": s.added, "landed_removed": s.removed,
                    "test_lines": s.test_lines, "code_lines": s.code_lines,
                    "cost_usd": usd.take()}),
            ));
        }
        if let Some((result, ts)) = self.outcome().filter(|o| o.0 != "landed") {
            out.push(record(
                "outcome",
                ts,
                json!({"result": result, "cost_usd": usd.take()}),
            ));
        }
        out
    }
}

/// Fold a whole log.
pub(crate) fn runs(events: &[Value]) -> BTreeMap<String, Run> {
    let mut runs = BTreeMap::new();
    for e in events {
        fold(&mut runs, e);
    }
    runs
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Cursor {
    offset: u64,
    tail: Vec<u8>,
}

/// The complete lines after `from`, at most about [`CHUNK`] bytes of them, and
/// the cursor behind them. A log that is not the one `from` was taken from
/// (cut, replaced) is read from its start. A half-written last line waits.
fn read_new(path: &Path, from: &Cursor, chunk: u64) -> io::Result<(Vec<Value>, Cursor)> {
    let mut file = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), from.clone())),
        opened => opened?,
    };
    let mut start = from.offset;
    let mut before = vec![0; from.tail.len()];
    file.seek(SeekFrom::Start(start - before.len() as u64))?;
    if file.read_exact(&mut before).is_err() || before != from.tail {
        start = 0;
    }
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    // One line may be longer than a chunk.
    while (&mut file).take(chunk).read_to_end(&mut bytes)? > 0 && !bytes.contains(&b'\n') {}
    let done = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let events = bytes[..done]
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .collect();
    let offset = start + done as u64;
    let mut tail = vec![0; offset.min(TAIL) as usize];
    file.seek(SeekFrom::Start(offset - tail.len() as u64))?;
    file.read_exact(&mut tail)?;
    Ok((events, Cursor { offset, tail }))
}

/// Bring a records.db to [`VERSION`]: only tables and columns are added.
pub(super) fn migrate(conn: &Connection) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(e)?;
    if version > VERSION {
        return Err(format!(
            "records.db has version {version}, newer than this Aeon's {VERSION}"
        ));
    }
    if version == VERSION {
        return Ok(());
    }
    conn.execute_batch(super::db::SCHEMA).map_err(e)?;
    super::db::ensure_quota(conn).map_err(e)?;
    super::survival::ensure_columns(conn).map_err(e)?;
    super::cost::ensure_schema(conn).map_err(e)?;
    for (table, column) in [
        ("dispatch", "project"),
        ("output", "decided"),
        ("run", "model"),
        ("run", "effort"),
    ] {
        if !conn.column_exists(None, table, column).map_err(e)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))
                .map_err(e)?;
        }
    }
    conn.execute_batch(SCHEMA).map_err(e)?;
    conn.pragma_update(None, "user_version", VERSION).map_err(e)
}

/// What the imported records already said about a run, taken before the first
/// event row is written: those values are never replaced.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// `table.column` of every value there.
    values: BTreeSet<String>,
    outcome: Option<String>,
    decided: Option<String>,
}

const TABLES: [&str; 4] = ["dispatch", "run", "output", "landing"];

fn kept(tx: &Transaction, id: &str) -> rusqlite::Result<Kept> {
    let mut kept = Kept::default();
    let mut times = HashMap::new();
    for table in TABLES {
        let mut st = tx.prepare_cached(&format!("SELECT * FROM {table} WHERE run_id = ?1"))?;
        let names: Vec<String> = st.column_names().map(str::to_owned).collect();
        let mut rows = st.query([id])?;
        let Some(row) = rows.next()? else { continue };
        for (i, name) in names.iter().enumerate() {
            let value: Sql = row.get(i)?;
            let name = format!("{table}.{name}");
            // Costs are the pricing step's, never written from here.
            if value == Sql::Null || name.starts_with("run.usd") {
                continue;
            }
            if let Sql::Text(value) = value {
                times.insert(name.clone(), value);
            }
            kept.values.insert(name);
        }
    }
    // `exit=N` is how the run ended, not what was decided about it.
    let result = times.remove("output.status");
    kept.outcome = result.filter(|s| !s.starts_with("exit="));
    if kept.outcome.is_none() {
        kept.values.remove("output.status");
    } else {
        // Databases from before `decided`: the outcome came after the end.
        kept.decided = ["output.decided", "landing.ts", "run.end", "dispatch.sent"]
            .iter()
            .find_map(|k| times.remove(*k));
    }
    Ok(kept)
}

fn later(a: &str, b: Option<&str>) -> bool {
    match (parse_time(a), b.and_then(parse_time)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Write one row, except the values the records gave. `fill` also leaves a
/// value alone that the event does not state (landings measured in git).
fn write(
    tx: &Transaction,
    table: &str,
    id: &str,
    kept: &Kept,
    fill: bool,
    fields: &[(&str, Sql)],
) -> rusqlite::Result<()> {
    let names: Vec<_> = fields.iter().map(|f| f.0).collect();
    let marks: Vec<_> = (2..fields.len() + 2).map(|n| format!("?{n}")).collect();
    let set: Vec<_> = names
        .iter()
        .filter(|n| !kept.values.contains(&format!("{table}.{n}")))
        .map(|n| match fill {
            true => format!("{n} = COALESCE(excluded.{n}, {table}.{n})"),
            false => format!("{n} = excluded.{n}"),
        })
        .collect();
    let action = match set.is_empty() {
        true => "NOTHING".into(),
        false => format!("UPDATE SET {}", set.join(", ")),
    };
    let sql = format!(
        "INSERT INTO {table} (run_id, {}) VALUES (?1, {}) ON CONFLICT(run_id) DO {action}",
        names.join(", "),
        marks.join(", ")
    );
    let id = Sql::Text(id.into());
    let values = std::iter::once(&id).chain(fields.iter().map(|f| &f.1));
    tx.prepare_cached(&sql)?
        .execute(rusqlite::params_from_iter(values))?;
    Ok(())
}

/// Write a run's rows. Doing it again writes the same rows.
fn project(tx: &Transaction, id: &str, run: &Run, kept: &Kept) -> rusqlite::Result<()> {
    if run.attempts.is_empty() && run.stages.is_empty() {
        // Only an announcement (a review began, a change exists): no row yet.
        return Ok(());
    }
    let t = |v: Option<&str>| v.map_or(Sql::Null, |s| Sql::Text(s.into()));
    let n = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    write(
        tx,
        "dispatch",
        id,
        kept,
        false,
        &[
            ("task", t(run.task.as_deref())),
            ("agent", t(run.agent.as_deref())),
            ("model", t(run.model.as_deref())),
            ("sent", t(run.start())),
            ("project", t(run.project.as_deref())),
        ],
    )?;
    // A landing of a run no event started says nothing about the run itself.
    let imported = kept.values.contains("run.run_id");
    if !run.attempts.is_empty() || run.usd().is_some() || imported {
        let end = run.end();
        let (input, output, fresh) = run.tokens();
        let known = input.is_some() || output.is_some();
        write(
            tx,
            "run",
            id,
            kept,
            false,
            &[
                ("start", t(run.start())),
                ("end", t(end.and_then(|a| a.end.as_deref()))),
                ("exit", n(end.and_then(|a| a.exit))),
                ("duration_s", run.seconds().map_or(Sql::Null, Sql::Real)),
                ("tokens_in", n(input)),
                ("tokens_out", n(output)),
                ("tokens_fresh_in", n(fresh)),
                ("token_source", t(known.then_some("event"))),
                (
                    "finish_reason",
                    t(end
                        .and_then(|a| a.state.as_deref())
                        .filter(|s| *s == "canceled")),
                ),
                ("model", t(run.model.as_deref())),
                ("effort", t(run.effort.as_deref())),
            ],
        )?;
    }
    let mut outcome = run.outcome();
    let mut open = Kept::default();
    let mut rights = kept;
    if let Some(was) = &kept.outcome {
        // The records decided first; only a later, different event says more.
        // A failed end is no outcome event, so it never does.
        let stated = run.stages.values().any(|s| {
            outcome.is_some_and(|(result, ts)| s.result.as_deref() == Some(result) && s.ts == ts)
        });
        outcome =
            outcome.filter(|(r, ts)| stated && r != was && later(ts, kept.decided.as_deref()));
        if outcome.is_some() {
            open.values = kept.values.clone();
            open.values.remove("output.status");
            open.values.remove("output.decided");
            rights = &open;
        }
    }
    let exit = run.end().and_then(|a| a.exit).map(|x| format!("exit={x}"));
    let lines = run.lines();
    let mut fields = vec![
        ("smf", t(run.smf.as_deref())),
        ("files", n(lines.and_then(|l| l.files))),
        ("lines_added", n(lines.and_then(|l| l.added))),
        ("lines_deleted", n(lines.and_then(|l| l.removed))),
        ("log_path", t(run.log.as_deref())),
    ];
    let status = outcome.map(|o| o.0).or(exit.as_deref());
    // A run the events leave open keeps the status the records gave it.
    let was = kept.values.contains("output.run_id");
    if outcome.is_some() || kept.outcome.is_none() && (status.is_some() || !was) {
        fields.push(("status", t(status)));
        fields.push(("decided", t(outcome.map(|o| o.1))));
    }
    write(tx, "output", id, rights, false, &fields)?;
    if let Some(s) = run.landing() {
        let known = kept.values.contains("landing.run_id");
        if known || kept.outcome.is_none() || later(&s.ts, kept.decided.as_deref()) {
            write(
                tx,
                "landing",
                id,
                kept,
                true,
                &[
                    ("repo", t(s.repo.as_deref())),
                    ("commit_id", t(s.commit.as_deref())),
                    ("ts", t(Some(&s.ts))),
                    ("lines_added", n(s.added)),
                    ("lines_removed", n(s.removed)),
                    ("test_lines", n(s.test_lines)),
                    ("code_lines", n(s.code_lines)),
                ],
            )?;
        }
    }
    let mut stages: Vec<_> = run.stages.values().collect();
    stages.sort_by(|a, b| a.ts.cmp(&b.ts));
    for s in stages {
        if s.result.is_some() && s.result == kept.outcome {
            continue;
        }
        let word = s.result.as_deref().or(s.review.as_deref());
        let findings = s.reason.as_ref().map(|r| json!([r]).to_string());
        tx.prepare_cached(
            "INSERT INTO review (run_id, seq, ts, outcome, findings)
             SELECT ?1, (SELECT COALESCE(MAX(seq) + 1, 0) FROM review WHERE run_id = ?1), ?2, ?3, ?4
             WHERE NOT EXISTS
               (SELECT 1 FROM review WHERE run_id = ?1 AND ts = ?2 AND outcome = ?3)",
        )?
        .execute(params![id, s.ts, word, findings])?;
    }
    Ok(())
}

fn cursor(conn: &Connection) -> rusqlite::Result<Cursor> {
    Ok(conn
        .query_row("SELECT offset, tail FROM own_cursor", [], |r| {
            Ok(Cursor {
                offset: r.get::<_, i64>(0)? as u64,
                tail: r.get(1)?,
            })
        })
        .optional()?
        // A cursor that cannot be right reads the log again.
        .filter(|c| c.offset >= c.tail.len() as u64)
        .unwrap_or_default())
}

/// Every folded run `conn` holds.
pub(crate) fn stored(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Run>> {
    if !conn.table_exists(None, "own_run")? {
        return Ok(BTreeMap::new());
    }
    conn.prepare("SELECT run_id, state FROM own_run")?
        .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?
        .map(|row| row.map(|(id, state)| (id, serde_json::from_str(&state).unwrap_or_default())))
        .collect()
}

/// One folded run.
pub(super) fn load(conn: &Connection, id: &str) -> rusqlite::Result<Option<Run>> {
    let state: Option<String> = conn
        .prepare_cached("SELECT state FROM own_run WHERE run_id = ?1")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    Ok(state.and_then(|s| serde_json::from_str(&s).ok()))
}

/// Take the next part of the log into `tx`. Returns the runs it touched and
/// how many events were read, or None at the end of the log.
fn step(
    tx: &Transaction,
    path: &Path,
    chunk: u64,
) -> Result<Option<(BTreeSet<String>, usize)>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let from = cursor(tx).map_err(e)?;
    let (events, to) =
        read_new(path, &from, chunk).map_err(|e| format!("{}: {e}", path.display()))?;
    if from == to {
        return Ok(None);
    }
    let mut runs = BTreeMap::new();
    let mut touched = BTreeSet::new();
    for event in &events {
        if let Some(id) = key(event)
            && !runs.contains_key(&id)
            && let Some(run) = load(tx, &id).map_err(e)?
        {
            runs.insert(id, run);
        }
        touched.extend(fold(&mut runs, event));
    }
    for id in &touched {
        save(tx, id, &runs[id])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO own_cursor VALUES (1, ?1, ?2)",
        params![to.offset as i64, to.tail],
    )
    .map_err(e)?;
    Ok(Some((touched, events.len())))
}

/// Keep a folded run and write its rows.
fn save(tx: &Transaction, id: &str, run: &Run) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let seen: Option<Option<String>> = tx
        .prepare_cached("SELECT kept FROM own_run WHERE run_id = ?1")
        .and_then(|mut st| st.query_row([id], |r| r.get(0)).optional())
        .map_err(e)?;
    let known = match seen.flatten().and_then(|k| serde_json::from_str(&k).ok()) {
        Some(known) => known,
        None => kept(tx, id).map_err(e)?,
    };
    let state = serde_json::to_string(run).map_err(|e| e.to_string())?;
    let was = serde_json::to_string(&known).map_err(|e| e.to_string())?;
    tx.prepare_cached("INSERT OR REPLACE INTO own_run VALUES (?1, ?2, ?3)")
        .and_then(|mut st| st.execute(params![id, state, was]))
        .map_err(e)?;
    project(tx, id, run, &known).map_err(e)
}

/// For a build: the runs the replaced database `old` had folded (their events
/// may be gone from the log), then the whole log, over the imported rows.
pub(super) fn rebuild(conn: &mut Connection, root: &Path, old: &Path) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut runs = BTreeMap::new();
    if old.is_file() {
        let prev = Connection::open(old).map_err(e)?;
        migrate(&prev)?;
        runs = stored(&prev).map_err(e)?;
    }
    migrate(conn)?;
    let tx = conn.transaction().map_err(e)?;
    for (id, run) in &runs {
        save(&tx, id, run)?;
    }
    while step(&tx, &log(root), CHUNK)?.is_some() {}
    tx.commit().map_err(e)
}

/// The one writer at a time of a records.db, across every Aeon: the lock lies
/// beside the database, so an app that sees a private copy of the one sees
/// its own of the other, or shares it and waits. A build that replaces the
/// file and a pass that adds to it must not meet.
pub(super) fn lock(root: &Path, wait: Duration) -> io::Result<Option<crate::HeldLock>> {
    let until = Instant::now() + wait;
    loop {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("records.lock"))?;
        if let Some(held) = crate::HeldLock::try_new(file)? {
            return Ok(Some(held));
        }
        if Instant::now() >= until {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether records.db holds everything the log says, priced, told without writing.
fn current(root: &Path) -> bool {
    let size = std::fs::metadata(log(root)).map(|m| m.len());
    let read = || -> rusqlite::Result<(i64, bool, Cursor)> {
        let conn = read_only(&crate::store::ledger_db(root))?;
        let version = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok((
            version,
            conn.table_exists(None, "run_task")?,
            cursor(&conn)?,
        ))
    };
    match (size, read()) {
        (Ok(size), Ok((version, priced, cursor))) => {
            version == VERSION && priced && cursor.offset == size
        }
        // No log: nothing to add.
        (Err(e), _) => e.kind() == io::ErrorKind::NotFound,
        _ => false,
    }
}

fn read_only(db: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(200))?;
    Ok(conn)
}

/// Whether the first pass over this records.db has to build it: ROOT/records
/// holds lines it never read. One state dir can have several such databases
/// (Windows gives a packaged app a private copy), and each fills itself. A
/// database that read files which are gone now is never built anew.
fn unbuilt(conn: &Connection, root: &Path) -> rusqlite::Result<bool> {
    if cursor_known(conn)? {
        return Ok(false);
    }
    let dir = crate::store::ledger_dir(root);
    let files = match super::archive::sources(&dir) {
        Ok(files) if !files.is_empty() => files,
        _ => return Ok(false),
    };
    let mut have: HashMap<String, usize> = HashMap::new();
    for table in ["src", "skip"] {
        if !conn.table_exists(None, table)? {
            continue;
        }
        let mut st = conn.prepare(&format!(
            "SELECT file, MAX(line) FROM {table} GROUP BY file"
        ))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let (file, line) = (r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize);
            // Run flags are read from ROOT/logs, not from the records.
            if !Path::new(&file).starts_with("logs") {
                let last = have.entry(file).or_default();
                *last = line.max(*last);
            }
        }
    }
    if have
        .keys()
        .any(|f| !files.iter().any(|(name, _)| name == f))
    {
        return Ok(false);
    }
    Ok(files.iter().any(|(name, text)| {
        let lines = text.lines().enumerate();
        let last = lines.filter(|(_, l)| !l.trim().is_empty()).last();
        last.is_some_and(|(i, _)| have.get(name).is_none_or(|read| i + 1 > *read))
    }))
}

fn cursor_known(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(conn.table_exists(None, "own_cursor")?
        && conn.query_row("SELECT EXISTS(SELECT 1 FROM own_cursor)", [], |r| r.get(0))?)
}

/// Bring records.db up to date with the event log, from where the last pass
/// stopped. Returns the events added (a first build reads its own), or None when another Aeon was writing
/// for all of `wait`: it, or the next pass, does the work.
pub fn catch_up(root: &Path, wait: Duration) -> Result<Option<usize>, String> {
    catch_up_by(root, wait, CHUNK)
}

fn catch_up_by(root: &Path, wait: Duration, chunk: u64) -> Result<Option<usize>, String> {
    if current(root) {
        return Ok(Some(0));
    }
    let e = |e: rusqlite::Error| e.to_string();
    let Some(_held) = lock(root, wait).map_err(|e| format!("records.lock: {e}"))? else {
        return Ok(None);
    };
    let path = crate::store::ledger_db(root);
    let mut conn = Connection::open(&path).map_err(e)?;
    if unbuilt(&conn, root).map_err(e)? {
        drop(conn);
        super::db::build_locked(root, Vec::new())?;
        conn = Connection::open(&path).map_err(e)?;
    }
    let mut total = 0;
    loop {
        // Aeons from before the lock write quota rows: wait for them too.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(e)?;
        migrate(&tx)?;
        let read = step(&tx, &log(root), chunk)?;
        // Also with nothing new: a build ended by its process is not priced.
        let touched = read.as_ref().map(|r| &r.0);
        super::cost::refresh(&tx, root, touched.unwrap_or(&BTreeSet::new()))?;
        tx.commit().map_err(e)?;
        match read {
            Some((_, events)) => total += events,
            None => return Ok(Some(total)),
        }
    }
}

/// [`catch_up`] on a thread, one at a time in this process. What goes wrong
/// is left for the next pass; the log keeps every event.
pub fn catch_up_in_background(root: &Path) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let root = root.to_owned();
    let spawned = std::thread::Builder::new()
        .name("aeon-records".into())
        .spawn(move || {
            let _ = catch_up(&root, Duration::ZERO);
            BUSY.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Release);
    }
}

/// The runs of ROOT: those records.db holds, and what the log says since.
fn known(root: &Path) -> BTreeMap<String, Run> {
    let stored = || -> rusqlite::Result<_> {
        let conn = read_only(&crate::store::ledger_db(root))?;
        let runs = stored(&conn)?;
        Ok((runs, cursor(&conn)?))
    };
    let (mut runs, mut at) = stored().unwrap_or_default();
    while let Ok((events, to)) = read_new(&log(root), &at, CHUNK) {
        if to == at {
            break;
        }
        for event in &events {
            fold(&mut runs, event);
        }
        at = to;
    }
    runs
}

/// Add ROOT's own runs to imported records, each run once: a stage the
/// records already have keeps their values and only gains missing ones.
pub(crate) fn merge(records: &mut Vec<Value>, root: &Path) {
    let runs = known(root);
    if runs.is_empty() {
        return;
    }
    let mut have = HashMap::new();
    for (i, r) in records.iter().enumerate() {
        if let (Some(id), Some(event)) = (r["run_id"].as_str(), r["event"].as_str())
            && runs.contains_key(id)
        {
            have.insert((id.to_owned(), event.to_owned()), i);
        }
    }
    for (id, run) in &runs {
        for mut own in run.records(id) {
            if let Some(agent) = own["agent"].as_str() {
                own["agent"] = crate::report::hourly::agent_name(agent).into();
            }
            let event = own["event"].as_str().unwrap_or_default().to_owned();
            match have.get(&(id.clone(), event)) {
                Some(&i) => {
                    if !join(&mut records[i], &own) {
                        records.push(own);
                    }
                }
                None => records.push(own),
            }
        }
    }
}

/// The same for a replayed ledger.
pub(crate) fn merge_ledger(ledger: &mut super::Ledger, root: &Path) {
    for (id, run) in known(root) {
        for mut own in run.records(&id) {
            if let Some(agent) = own["agent"].as_str() {
                own["agent"] = crate::agent_name(agent).into();
            }
            let event = own["event"].as_str().unwrap_or_default().to_owned();
            let stages = ledger.runs.entry(id.clone()).or_default();
            let done = stages.get_mut(&event).is_some_and(|have| {
                // One verdict per run here: the records' own judgment stays.
                event == "verdict" && have["source"] != "events" || join(have, &own)
            });
            if !done {
                stages.insert(event, own);
            }
        }
    }
}

/// Give an imported record what only the event knows. False when the event
/// is a different, later outcome: that one stands beside it.
fn join(have: &mut Value, own: &Value) -> bool {
    if have["event"] == "outcome" && have["result"] != own["result"] {
        let stated = own["result"] != "failed";
        return !(stated && later(own["ts"].as_str().unwrap_or_default(), have["ts"].as_str()));
    }
    if have["event"] == "verdict" && have["ts"] != own["ts"] {
        return false;
    }
    if let (Some(have), Some(own)) = (have.as_object_mut(), own.as_object()) {
        for (k, v) in own {
            if k != "source" && have.get(k).is_none_or(Value::is_null) {
                have.insert(k.clone(), v.clone());
            }
        }
    }
    true
}

/// Runs landed and failed on one Pacific day; None when nothing ever
/// reported a landing, or a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Day {
    pub landed: Option<usize>,
    pub failed: Option<usize>,
}

impl Day {
    pub fn show(self) -> String {
        let n = |v: Option<usize>| v.map_or("not reported".into(), |n| n.to_string());
        format!("landed {}  failed {}", n(self.landed), n(self.failed))
    }
}

/// The day's counts from ROOT's tables, or None when they cannot be read or
/// were not brought up to date yet.
pub(crate) fn day(root: &Path, now: Time) -> Option<Day> {
    let count = || -> rusqlite::Result<Option<Day>> {
        let conn = read_only(&crate::store::ledger_db(root))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != VERSION
            || conn.query_row("SELECT COUNT(*) FROM own_cursor", [], |r| {
                r.get::<_, i64>(0)
            })? == 0
        {
            return Ok(None);
        }
        let today = crate::brief::pacific(now);
        // A Pacific day lies within two days of its UTC date.
        let since = (now - chrono::Duration::days(2)).to_rfc3339();
        let on = |sql: &str| -> rusqlite::Result<usize> {
            let mut st = conn.prepare(sql)?;
            let times = st.query_map([&since], |r| r.get::<_, String>(0))?;
            let mut n = 0;
            for t in times {
                n +=
                    usize::from(parse_time(&t?).is_some_and(|t| crate::brief::pacific(t) == today));
            }
            Ok(n)
        };
        let any = |table: &str| {
            conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |r| {
                r.get::<_, bool>(0)
            })
        };
        let landed = on("SELECT ts FROM landing WHERE ts >= ?1")?;
        let failed = on("SELECT COALESCE(o.decided, r.end) AS at FROM output o
             LEFT JOIN run r USING (run_id) WHERE o.status IN ('failed', 'dropped') AND at >= ?1")?;
        Ok(Some(Day {
            landed: any("landing")?.then_some(landed),
            failed: any("run")?.then_some(failed),
        }))
    };
    count().ok().flatten()
}

/// The same counts from events alone.
pub(crate) fn day_of(runs: &BTreeMap<String, Run>, now: Time) -> Day {
    let today = crate::brief::pacific(now);
    let on = |t: &str| parse_time(t).is_some_and(|t| crate::brief::pacific(t) == today);
    let count = |f: &dyn Fn(&Run) -> bool| runs.values().filter(|r| f(r)).count();
    let landings = runs.values().any(|r| r.landing().is_some());
    let started = runs.values().any(|r| !r.attempts.is_empty());
    Day {
        landed: landings.then(|| count(&|r| r.landing().is_some_and(|s| on(&s.ts)))),
        failed: started
            .then(|| count(&|r| r.outcome().is_some_and(|(w, t)| w == "failed" && on(t)))),
    }
}

#[cfg(test)]
#[path = "own_tests.rs"]
mod tests;
