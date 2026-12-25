// SPDX-License-Identifier: BSD-3-Clause
//! records.db is an index of the records: made from them, and never the other
//! way round. Here it is compared with them.

use super::check::Witness;
use super::follow::Note;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::BTreeMap;
use std::path::Path;

/// Keep in records.db how far the chain went when it was brought up to date.
pub(crate) fn remember(conn: &Connection, root: &Path) -> rusqlite::Result<()> {
    let Some(note) = Note::load(root) else {
        return Ok(());
    };
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS chain_head (id INTEGER PRIMARY KEY CHECK (id = 1),
           number INTEGER NOT NULL, hash TEXT NOT NULL)",
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO chain_head VALUES (1, ?1, ?2)",
        (note.number as i64, note.hash),
    )?;
    Ok(())
}

fn open(root: &Path) -> Option<Connection> {
    let db = crate::store::ledger_db(root);
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(db, flags).ok()
}

/// The last record records.db knows of.
pub(super) fn witness(root: &Path) -> Option<Witness> {
    let row = open(root)?
        .query_row("SELECT number, hash FROM chain_head", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?))
        })
        .optional()
        .ok()??;
    Some(Witness {
        who: "records.db".into(),
        number: u64::try_from(row.0).ok()?,
        hash: row.1,
    })
}

/// What figures are read from, without what is measured in Git or priced.
const FACTS: [(&str, &str); 5] = [
    ("dispatch", "task, agent, model, sent"),
    (
        "run",
        "start, \"end\", exit, duration_s, tokens_in, tokens_out",
    ),
    ("output", "status, files"),
    ("landing", "ts"),
    ("flag", "flag"),
];

type Rows = BTreeMap<(String, String), usize>;

fn rows(conn: &Connection, table: &str, columns: &str) -> rusqlite::Result<Rows> {
    let count = columns.split(", ").count();
    let mut query = conn.prepare(&format!("SELECT run_id, {columns} FROM {table}"))?;
    let read = query.query_map([], |r| {
        let mut all = String::new();
        for i in 1..=count {
            all.push_str(&format!("{:?}|", r.get_ref(i)?));
        }
        Ok((r.get::<_, String>(0)?, all))
    })?;
    let mut out = Rows::new();
    for row in read {
        *out.entry(row?).or_default() += 1;
    }
    Ok(out)
}

/// Make the index again, in memory, from the lines that records.db says it
/// has read, and compare. None when they say the same, when there is no
/// records.db, or when it has not read all events yet.
pub(super) fn compare(root: &Path) -> Option<String> {
    let old = open(root)?;
    let advice = "aeon ledger build makes it anew from the records";
    let again = match crate::ledger::own::index_again(root, &old) {
        Ok(again) => again?,
        Err(e) => return Some(format!("records.db cannot be compared ({e}); {advice}")),
    };
    let mut wrong = 0;
    let mut first = None;
    for (table, columns) in FACTS {
        let (Ok(is), Ok(should)) = (rows(&old, table, columns), rows(&again, table, columns))
        else {
            return Some(format!("records.db has no whole table {table}; {advice}"));
        };
        let differ = is
            .iter()
            .filter(|(k, n)| should.get(*k) != Some(n))
            .chain(should.iter().filter(|(k, _)| !is.contains_key(*k)));
        for ((run, _), _) in differ {
            wrong += 1;
            first.get_or_insert_with(|| format!("{table} of run {run}"));
        }
    }
    let first = first?;
    Some(format!(
        "records.db says something else than the records in {wrong} rows, the first is {first}; {advice}"
    ))
}
