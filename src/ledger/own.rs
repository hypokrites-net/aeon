// SPDX-License-Identifier: BSD-3-Clause
//! The runs in Aeon's own event log (`events.jsonl`), as rows of
//! records.db and as ledger records for the reports that replay them.
//!
//! Each run is one [`Run`], folded from its events; folding an event twice
//! changes nothing. `own_run` keeps the folded runs and `own_cursor` how far
//! the log was read, both inside records.db, so every copy of it fills itself.
//! [`catch_up`] reads only what is new and commits the rows together with the
//! cursor: an interrupted pass leaves nothing half done. A run that is also in
//! the imported records keeps every value the records gave it; the events fill
//! in what is missing. What no event says (a landing, an exit code, a cost)
//! stays unknown.

mod day;
mod run;
mod tables;

pub(crate) use day::{At, Fact, Facts, Outcome, Split, between, facts, facts_of};
pub(crate) use run::{Begun, END, LOST, Run, runs};
pub use tables::VERSION;
pub(crate) use tables::{index_again, load, migrate, rebuild, stored};

use crate::names::agent_name;
use run::fold;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tables::{CHUNK, Cursor, cursor, later, read_new, step};

pub fn log(root: &Path) -> PathBuf {
    root.join("events.jsonl")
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
/// stopped. Returns the events added (a first build reads its own), or None
/// when another Aeon was writing for all of `wait`: it, or the next pass,
/// does the work.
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
    let strikes = crate::strike::Strikes::load(root)?;
    loop {
        // Aeons from before the lock write quota rows: wait for them too.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(e)?;
        migrate(&tx)?;
        let read = step(&tx, &log(root), chunk)?;
        // Also with nothing new: a build ended by its process is not priced.
        let touched = read.as_ref().map(|r| &r.0);
        super::cost::refresh(&tx, root, touched.unwrap_or(&BTreeSet::new()), &strikes)?;
        crate::chain::remember(&tx, root).map_err(e)?;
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
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(busy) = crate::Busy::take(&BUSY) else {
        return;
    };
    let root = root.to_owned();
    // Without a thread the work is dropped, and `busy` with it.
    let _ = std::thread::Builder::new()
        .name("aeon-records".into())
        .spawn(move || {
            let _busy = busy;
            let _ = catch_up(&root, Duration::ZERO);
        });
}

/// The runs of ROOT: those records.db holds, and what the log says since.
fn known(root: &Path) -> BTreeMap<String, Run> {
    known_of(root, stored)
}

/// The same with only the runs that `stored` takes from the database.
fn known_of(
    root: &Path,
    stored: impl Fn(&Connection) -> rusqlite::Result<BTreeMap<String, Run>>,
) -> BTreeMap<String, Run> {
    let read = || -> rusqlite::Result<_> {
        let conn = read_only(&crate::store::ledger_db(root))?;
        Ok((stored(&conn)?, cursor(&conn)?))
    };
    let (mut runs, mut at) = read().unwrap_or_default();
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

/// The folder the event log names for the logs of the run `id`.
pub(crate) fn log_folder(root: &Path, id: &str) -> Option<std::path::PathBuf> {
    let one = |conn: &Connection| {
        let run = load(conn, id)?;
        Ok(run.map(|run| (id.to_owned(), run)).into_iter().collect())
    };
    known_of(root, one).remove(id)?.log.map(Into::into)
}

/// The log folder of every run known under ROOT.
pub(crate) fn log_folders(root: &Path) -> Vec<std::path::PathBuf> {
    let logs = known(root).into_values().filter_map(|run| run.log);
    logs.map(Into::into).collect()
}

/// Every record of ROOT's own runs beside the imported ones, for a reader
/// that joins them by run ID itself.
pub(crate) fn add_records(records: &mut Vec<Value>, root: &Path) {
    for (id, run) in known(root) {
        records.extend(run.records(&id));
    }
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
                own["agent"] = agent_name(agent).into();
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
                own["agent"] = agent_name(agent).into();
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
        // The newest word counts, whatever time it tells of.
        let said = own["reported"].as_str().or(own["ts"].as_str());
        return !(stated && later(said.unwrap_or_default(), have["ts"].as_str()));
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

#[cfg(test)]
#[path = "own_tests.rs"]
mod tests;
