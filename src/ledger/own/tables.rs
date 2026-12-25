// SPDX-License-Identifier: BSD-3-Clause
//! The folded runs in records.db: how far the log was read, and the rows
//! each run gives.

use super::log;
use super::run::{LOST, Run, fold, key};
use crate::report::hourly::parse_time;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// `PRAGMA user_version` of a records.db with the tables and columns below.
pub const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS own_run (run_id TEXT PRIMARY KEY, state TEXT NOT NULL, kept TEXT);
CREATE TABLE IF NOT EXISTS own_cursor (id INTEGER PRIMARY KEY CHECK (id = 1),
  offset INTEGER NOT NULL, tail BLOB NOT NULL);
";

/// Bytes of the log taken in one transaction.
pub(super) const CHUNK: u64 = 4 * 1024 * 1024;
/// Bytes before the cursor that tell this log from another one.
const TAIL: u64 = 64;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Cursor {
    pub(super) offset: u64,
    tail: Vec<u8>,
}

/// The complete lines after `from`, at most about [`CHUNK`] bytes of them, and
/// the cursor behind them. A log that is not the one `from` was taken from
/// (cut, replaced) is read from its start. A half-written last line waits.
pub(super) fn read_new(path: &Path, from: &Cursor, chunk: u64) -> io::Result<(Vec<Value>, Cursor)> {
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
pub(crate) fn migrate(conn: &Connection) -> Result<(), String> {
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
    conn.execute_batch(crate::ledger::db::SCHEMA).map_err(e)?;
    crate::ledger::db::ensure_quota(conn).map_err(e)?;
    crate::ledger::survival::ensure_columns(conn).map_err(e)?;
    crate::ledger::cost::ensure_schema(conn).map_err(e)?;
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

pub(super) fn later(a: &str, b: Option<&str>) -> bool {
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
                        .filter(|s| matches!(*s, "canceled" | "interrupted" | LOST))),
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
    let landing = run.landing();
    if outcome.is_some() || kept.outcome.is_none() && (status.is_some() || !was) {
        let decided = outcome.map(|(word, said)| match &landing {
            Some(s) if word == "landed" => s.when(),
            _ => said,
        });
        fields.push(("status", t(status)));
        fields.push(("decided", t(decided)));
    }
    write(tx, "output", id, rights, false, &fields)?;
    if let Some(s) = &landing {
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
                    ("ts", t(Some(s.when()))),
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

pub(super) fn cursor(conn: &Connection) -> rusqlite::Result<Cursor> {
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
pub(crate) fn load(conn: &Connection, id: &str) -> rusqlite::Result<Option<Run>> {
    let state: Option<String> = conn
        .prepare_cached("SELECT state FROM own_run WHERE run_id = ?1")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    Ok(state.and_then(|s| serde_json::from_str(&s).ok()))
}

/// Take the next part of the log into `tx`. Returns the runs it touched and
/// how many events were read, or None at the end of the log.
pub(super) fn step(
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
pub(crate) fn rebuild(conn: &mut Connection, root: &Path, old: &Path) -> Result<(), String> {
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

/// The index made again in memory, from the lines that `db`, the records.db
/// of `root`, says it has read. None when it has not read every event yet or
/// was made by another version.
pub(crate) fn index_again(root: &Path, db: &Connection) -> Result<Option<Connection>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(e)?;
    let size = std::fs::metadata(log(root)).map_or(0, |m| m.len());
    if version != VERSION || cursor(db).map_err(e)?.offset != size {
        return Ok(None);
    }
    let mut known: HashMap<String, BTreeSet<i64>> = HashMap::new();
    for table in ["src", "skip"] {
        let mut st = db
            .prepare(&format!("SELECT file, line FROM {table}"))
            .map_err(e)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))
            .map_err(e)?;
        for row in rows {
            let (file, line) = row.map_err(e)?;
            known.entry(file).or_default().insert(line);
        }
    }
    let mut again = Connection::open_in_memory().map_err(e)?;
    let dir = crate::store::ledger_dir(root);
    crate::ledger::db::import_only(&mut again, &dir, |file, line| {
        known.get(file).is_some_and(|lines| lines.contains(&line))
    })?;
    migrate(&again)?;
    let tx = again.transaction().map_err(e)?;
    while step(&tx, &log(root), CHUNK)?.is_some() {}
    // Runs whose events are gone from the log, as a build takes them over.
    for (id, run) in stored(db).map_err(e)? {
        if load(&tx, &id).map_err(e)?.is_none() {
            save(&tx, &id, &run)?;
        }
    }
    tx.commit().map_err(e)?;
    Ok(Some(again))
}
