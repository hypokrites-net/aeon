// SPDX-License-Identifier: BSD-3-Clause
//! The transaction database. `ledger build` regenerates
//! ROOT/records.db from ROOT/records/*.jsonl (the write-ahead log): every
//! record becomes a row in one of [`TABLES`], in `skip` when it is not kept;
//! `src` names the file and line of every record that became a row, so
//! `ledger archive` can confirm a file is fully in the database. Closed
//! files packed into records/archive/*.jsonl.gz are read like live ones.
//! The runs in Aeon's own event log are added to them ([`super::own`]).
//! Rebuilds carry previous quota observations and sample local logs before
//! replacing the target with the completed database.

use rusqlite::{Connection, params, types::ValueRef};
use serde_json::Value;
use std::fs;
use std::path::Path;

macro_rules! quota_schema { () => { "
CREATE TABLE IF NOT EXISTS quota (agent TEXT NOT NULL, window TEXT NOT NULL, observed_at TEXT NOT NULL,
  used_pct REAL NOT NULL, resets_at TEXT, source TEXT NOT NULL, PRIMARY KEY(agent, window, observed_at));
CREATE TABLE IF NOT EXISTS quota_dispatch (agent TEXT NOT NULL, window TEXT NOT NULL, observed_at TEXT NOT NULL,
  run_id TEXT NOT NULL, phase TEXT NOT NULL, source TEXT NOT NULL, missing_reason TEXT, reading_id TEXT,
  PRIMARY KEY(agent, window, observed_at));
CREATE VIEW IF NOT EXISTS quota_reading AS
  SELECT agent || ':' || window || ':' || observed_at AS reading_id, quota.*, NULL AS missing_reason FROM quota
  UNION ALL SELECT reading_id, agent, window, observed_at, NULL, NULL, source, missing_reason
    FROM quota_dispatch WHERE missing_reason IS NOT NULL;
CREATE TABLE IF NOT EXISTS quota_error (error_id TEXT PRIMARY KEY DEFAULT (lower(hex(randomblob(16)))),
  agent TEXT NOT NULL, run_id TEXT NOT NULL, window TEXT, resets_at TEXT, matched_text TEXT NOT NULL);
" }; }
pub(super) const QUOTA_SCHEMA: &str = quota_schema!();

// Older ledgers linked only by the observation time. A saved observation
// can be cited by several boundaries without changing the original time.
pub(super) fn ensure_quota(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(QUOTA_SCHEMA)?;
    if !conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('quota_dispatch') WHERE name='reading_id')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        conn.execute_batch(
            "ALTER TABLE quota_dispatch ADD COLUMN reading_id TEXT;
             UPDATE quota_dispatch SET reading_id =
               CASE WHEN missing_reason IS NULL THEN '' ELSE 'missing:' END
               || agent || ':' || window || ':' || observed_at;",
        )?;
    }
    Ok(())
}
pub const SCHEMA: &str = concat!(quota_schema!(), "
CREATE TABLE IF NOT EXISTS dispatch (run_id TEXT PRIMARY KEY, task TEXT, agent TEXT, model TEXT,
  objective TEXT, branch TEXT, brief TEXT, sent TEXT, queue_wait_s REAL, reason TEXT, project TEXT);
CREATE TABLE IF NOT EXISTS run (run_id TEXT PRIMARY KEY, start TEXT, end TEXT, exit INTEGER,
  duration_s REAL, tokens_in INTEGER, tokens_out INTEGER, token_source TEXT,
  usd REAL, usd_source TEXT, fix_round INTEGER, tokens_fresh_in INTEGER,
  finish_reason TEXT, request_id TEXT, prompt_class TEXT, tier TEXT, template_version TEXT,
  model TEXT, cli_version TEXT, effort TEXT, effort_class TEXT, difficulty REAL,
  temperature REAL, top_p REAL, top_k INTEGER, seed INTEGER, cutoffs_source TEXT, params_unsupported TEXT);
CREATE TABLE IF NOT EXISTS output (run_id TEXT PRIMARY KEY, smf TEXT, status TEXT, files INTEGER,
  lines_added INTEGER, lines_deleted INTEGER, checks TEXT, log_path TEXT, decided TEXT);
CREATE TABLE IF NOT EXISTS review (run_id TEXT, seq INTEGER, ts TEXT, verdict TEXT, outcome TEXT,
  check_id TEXT, rating REAL, undo_caught INTEGER, findings TEXT, PRIMARY KEY (run_id, seq));
CREATE TABLE IF NOT EXISTS orchestration (run_id TEXT PRIMARY KEY, task TEXT, role TEXT, start TEXT,
  end TEXT, tokens_in INTEGER, tokens_out INTEGER, usd REAL, serves TEXT,
  kind TEXT, sub TEXT, agent TEXT, model TEXT, effort TEXT, cache_in INTEGER,
  est INTEGER, usd_source TEXT, backfilled INTEGER, duration_s REAL, total_tokens INTEGER);
CREATE TABLE IF NOT EXISTS landing (run_id TEXT PRIMARY KEY, repo TEXT, commit_id TEXT, ts TEXT,
  lines_added INTEGER, lines_removed INTEGER, test_lines INTEGER, code_lines INTEGER,
  skipped INTEGER);
CREATE TABLE IF NOT EXISTS survival (commit_id TEXT, check_date TEXT, lines_alive INTEGER,
  PRIMARY KEY (commit_id, check_date));
CREATE TABLE IF NOT EXISTS price (agent TEXT, date TEXT, plan_usd REAL, market_avg REAL,
  PRIMARY KEY (agent, date));
CREATE TABLE IF NOT EXISTS skip (file TEXT, line INTEGER, reason TEXT, PRIMARY KEY (file, line));
CREATE TABLE IF NOT EXISTS src (file TEXT, line INTEGER, PRIMARY KEY (file, line));
CREATE TABLE IF NOT EXISTS flag (run_id TEXT, flag TEXT, ts TEXT, agent TEXT, task TEXT, PRIMARY KEY (run_id, flag));
");

pub const TABLES: [&str; 10] = [
    "flag",
    "dispatch",
    "run",
    "output",
    "review",
    "orchestration",
    "landing",
    "survival",
    "price",
    "skip",
];

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub records: usize,
    pub rows: usize,
    pub skips: usize,
}

/// Build ROOT/records.db from ROOT/records/*.jsonl, replacing any earlier file.
pub fn build(root: &Path) -> Result<Summary, String> {
    build_with(root, super::quota::local(root))
}

pub(super) fn build_with(
    root: &Path,
    readings: Vec<crate::sessions::Quota>,
) -> Result<Summary, String> {
    build_after(root, readings, std::time::Duration::from_secs(60))
}

/// Build once the writer is done, or give up after `wait`.
pub(super) fn build_after(
    root: &Path,
    readings: Vec<crate::sessions::Quota>,
    wait: std::time::Duration,
) -> Result<Summary, String> {
    let _held = super::own::lock(root, wait)
        .map_err(|e| format!("{}: {e}", root.display()))?
        .ok_or("another Aeon is writing records.db")?;
    build_locked(root, readings)
}

/// [`build_with`] for a caller that holds [`super::own::lock`].
pub(super) fn build_locked(
    root: &Path,
    readings: Vec<crate::sessions::Quota>,
) -> Result<Summary, String> {
    let target = crate::store::ledger_db(root);
    let tmp = crate::store::ledger_db_building(root);
    let _ = fs::remove_file(&tmp);
    let fill = || {
        let mut conn = Connection::open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let records = crate::store::ledger_dir(root);
        if root.is_dir() {
            // Nothing has to be recorded first: its own runs are enough, and
            // a new state dir holds none.
            fs::create_dir_all(&records).map_err(|e| format!("{}: {e}", records.display()))?;
        }
        let s = import(&mut conn, &records)?;
        super::own::rebuild(&mut conn, root, &target)
            .map_err(|e| format!("{}: {e}", target.display()))?;
        if target.is_file() {
            carry(&conn, &target).map_err(|e| {
                format!(
                    "{}: {e}; a build keeps this file's quota history and survival rows, so \
                     repair it, or move it away to build without them",
                    target.display()
                )
            })?;
        }
        super::quota::insert(&mut conn, &readings).map_err(|e| e.to_string())?;
        crate::chain::remember(&conn, root).map_err(|e| e.to_string())?;
        conn.close().map_err(|(_, e)| e.to_string())?;
        Ok(s)
    };
    let summary = fill().inspect_err(|_: &String| {
        let _ = fs::remove_file(&tmp);
    })?;
    replace(&tmp, &target).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(summary)
}

/// Rename over the old file. The live view reads it every two seconds, and
/// Windows refuses to replace a file that is open; wait for the reader.
fn replace(tmp: &Path, target: &Path) -> std::io::Result<()> {
    crate::files::while_held(|| fs::rename(tmp, target))
}

/// Carry quota history, survival rows and landing splits from
/// the old records.db into the new one, so nightly survival stays incremental.
/// Git-derived rows are not in the jsonl, so a rebuild must not drop them.
pub fn carry(conn: &Connection, old: &Path) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    {
        let prev = Connection::open(old).map_err(e)?;
        ensure_quota(&prev).map_err(e)?;
        super::survival::ensure_columns(&prev).map_err(e)?;
    }
    super::survival::ensure_columns(conn).map_err(e)?;
    conn.execute("ATTACH DATABASE ?1 AS old", params![old.to_string_lossy()])
        .map_err(e)?;
    let r = conn.execute_batch(
        "INSERT OR IGNORE INTO quota SELECT * FROM old.quota;
         INSERT OR IGNORE INTO quota_dispatch SELECT * FROM old.quota_dispatch;
         INSERT OR IGNORE INTO quota_error SELECT * FROM old.quota_error;
         INSERT OR IGNORE INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive)
           SELECT commit_id, check_date, lines_alive, days, test_alive, code_alive FROM old.survival;
         INSERT OR IGNORE INTO repo_index SELECT repo, head FROM old.repo_index;
         INSERT OR IGNORE INTO repo_commit SELECT commit_id, repo FROM old.repo_commit;
         INSERT OR IGNORE INTO survival_attempt SELECT commit_id, run_id, tried FROM old.survival_attempt;
         UPDATE landing SET repo = o.repo, commit_id = o.commit_id, lines_added = o.lines_added,
           lines_removed = o.lines_removed, test_lines = o.test_lines, code_lines = o.code_lines,
           skipped = o.skipped
           FROM old.landing AS o WHERE o.run_id = landing.run_id AND o.test_lines IS NOT NULL;",
    );
    conn.execute_batch("DETACH DATABASE old").map_err(e)?;
    r.map_err(e)
}

/// Create the schema on `conn` and import every record under `dir`.
pub fn import(conn: &mut Connection, dir: &Path) -> Result<Summary, String> {
    import_only(conn, dir, |_, _| true)
}

/// [`import`] for the lines, by file name and number, that `wanted` takes.
pub(super) fn import_only(
    conn: &mut Connection,
    dir: &Path,
    wanted: impl Fn(&str, i64) -> bool,
) -> Result<Summary, String> {
    let e = |e: rusqlite::Error| e.to_string();
    conn.execute_batch(SCHEMA).map_err(e)?;
    let tx = conn.transaction().map_err(e)?;
    let mut summary = Summary::default();
    let flags =
        crate::run::policy::flag_sources(dir.parent().unwrap_or(dir)).map_err(|e| e.to_string())?;
    let sources = if !flags.is_empty() && !dir.exists() {
        Vec::new()
    } else {
        super::archive::sources(dir)?
    };
    for (name, text) in sources.into_iter().chain(flags) {
        let local = Path::new(&name).starts_with("logs");
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() || !wanted(&name, (i + 1) as i64) {
                continue;
            }
            summary.records += 1;
            let outcome = match serde_json::from_str::<Value>(line) {
                Ok(v) if local && v["event"] != "flag" => Err("invalid flag record".into()),
                Ok(v) => record(&tx, &v).map_err(e)?,
                Err(_) => Err("malformed".to_string()),
            };
            match outcome {
                Ok(()) => {
                    summary.rows += 1;
                    tx.execute(
                        "INSERT INTO src VALUES (?1, ?2)",
                        params![name, (i + 1) as i64],
                    )
                    .map_err(e)?;
                }
                Err(reason) => {
                    summary.skips += 1;
                    tx.execute(
                        "INSERT INTO skip VALUES (?1, ?2, ?3)",
                        params![name, (i + 1) as i64, reason],
                    )
                    .map_err(e)?;
                }
            }
        }
    }
    tx.commit().map_err(e)?;
    Ok(summary)
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}
fn i(v: &Value, k: &str) -> Option<i64> {
    v.get(k).and_then(Value::as_i64)
}
fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}
fn tok(v: &Value, k: &str) -> Option<i64> {
    v.get("tokens")
        .and_then(|t| t.get(k))
        .and_then(Value::as_i64)
}

/// Map one record. The outer error is a database failure; the inner one a skip reason.
fn record(tx: &rusqlite::Transaction, v: &Value) -> rusqlite::Result<Result<(), String>> {
    let event = s(v, "event").unwrap_or_default();
    let Some(run) = s(v, "run_id") else {
        return Ok(Err(format!(
            "no run_id: {}",
            if event.is_empty() { "-" } else { &event }
        )));
    };
    let changed = match event.as_str() {
        "flag" if s(v, "flag").is_some() => tx.execute(
            "INSERT OR IGNORE INTO flag VALUES (?1,?2,?3,?4,?5)",
            params![run, s(v, "flag"), s(v, "ts"), s(v, "agent"), s(v, "task")],
        )?,
        "start" => tx.execute(
            "INSERT OR IGNORE INTO dispatch (run_id, task, agent, model, objective, branch, sent, reason, project)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                run,
                s(v, "task"),
                s(v, "agent"),
                s(v, "model"),
                s(v, "objective"),
                s(v, "branch"),
                s(v, "ts"),
                s(v, "reason"),
                s(v, "project")
            ],
        )? + tx.execute(
            "INSERT INTO run (run_id, start, model, cli_version, effort, effort_class, difficulty,
                 temperature, top_p, top_k, seed, cutoffs_source, params_unsupported)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
                 ON CONFLICT(run_id) DO UPDATE SET start = excluded.start,
                 model = excluded.model,
                 cli_version = excluded.cli_version,
                 effort = excluded.effort,
                 effort_class = excluded.effort_class,
                 difficulty = excluded.difficulty,
                 temperature = excluded.temperature,
                 top_p = excluded.top_p,
                 top_k = excluded.top_k,
                 seed = excluded.seed,
                 cutoffs_source = excluded.cutoffs_source,
                 params_unsupported = excluded.params_unsupported WHERE start IS NULL",
            params![
                run,
                s(v, "ts"),
                s(v, "model"),
                s(v, "cli_version"),
                s(v, "effort"),
                s(v, "effort_class"),
                f(v, "difficulty"),
                f(v, "temperature"),
                f(v, "top_p"),
                i(v, "top_k"),
                i(v, "seed"),
                s(v, "cutoffs_source"),
                v.get("params_unsupported")
                    .filter(|p| !p.is_null())
                    .map(Value::to_string)
            ],
        )?,
        "end" => {
            let src = v
                .get("tokens")
                .and_then(|t| t.get("source"))
                .and_then(Value::as_str);
            tx.execute(
                "INSERT INTO output (run_id, status, files, lines_added, lines_deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(run_id) DO NOTHING",
                params![
                    run,
                    i(v, "exit").map(|x| format!("exit={x}")),
                    i(v, "files"),
                    i(v, "lines_added"),
                    i(v, "lines_deleted")
                ],
            )?;
            tx.execute(
                "INSERT INTO run (run_id, end, exit, duration_s, tokens_in, tokens_out, token_source,
                 tokens_fresh_in, finish_reason, request_id, prompt_class, tier, template_version)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) ON CONFLICT(run_id) DO UPDATE SET
                 end = excluded.end,
                 exit = excluded.exit, duration_s = excluded.duration_s, tokens_in = excluded.tokens_in,
                 tokens_out = excluded.tokens_out, token_source = excluded.token_source,
                 tokens_fresh_in = excluded.tokens_fresh_in, finish_reason = excluded.finish_reason,
                 request_id = excluded.request_id, prompt_class = excluded.prompt_class,
                 tier = excluded.tier, template_version = excluded.template_version
                 WHERE run.end IS NULL",
                params![run, s(v, "ts"), i(v, "exit"), f(v, "duration_s"), tok(v, "in"),
                        tok(v, "out"), src, tok(v, "fresh_in"), s(v, "finish_reason"),
                        s(v, "request_id"), s(v, "prompt_class"), s(v, "tier"),
                        s(v, "template_version")],
            )?
        }
        "verdict" => {
            let findings = v
                .get("reasons")
                .filter(|r| !r.is_null())
                .map(Value::to_string);
            tx.execute(
                "INSERT INTO review SELECT ?1, COUNT(*), ?2, ?3, ?4, ?5, NULL, NULL, ?6
                 FROM review WHERE run_id = ?1",
                params![
                    run,
                    s(v, "ts"),
                    s(v, "verdict"),
                    s(v, "outcome"),
                    s(v, "check"),
                    findings
                ],
            )?
        }
        "outcome" => {
            let mut n = tx.execute(
                "INSERT INTO output (run_id, status, decided) VALUES (?1, ?2, ?3)
                 ON CONFLICT(run_id) DO UPDATE SET status = COALESCE(excluded.status, output.status),
                 decided = CASE WHEN excluded.status IS NULL THEN output.decided ELSE excluded.decided END",
                params![run, s(v, "result"), s(v, "ts")],
            )?;
            if let Some(r) = i(v, "rework_rounds") {
                tx.execute(
                    "INSERT INTO run (run_id, fix_round) VALUES (?1, ?2)
                     ON CONFLICT(run_id) DO UPDATE SET fix_round = excluded.fix_round",
                    params![run, r],
                )?;
            }
            if let Some(caught) = v.get("undo_survived").and_then(Value::as_bool) {
                tx.execute(
                    "UPDATE review SET undo_caught = ?2 WHERE run_id = ?1
                     AND seq = (SELECT MAX(seq) FROM review WHERE run_id = ?1)",
                    params![run, !caught],
                )?;
            }
            if s(v, "result").as_deref() == Some("landed") {
                n += tx.execute(
                    "INSERT OR REPLACE INTO landing (run_id, repo, commit_id, ts, lines_added, lines_removed, test_lines, code_lines) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        run,
                        s(v, "repo"),
                        s(v, "commit"),
                        s(v, "ts"),
                        i(v, "landed_added"),
                        i(v, "landed_removed"),
                        i(v, "test_lines"),
                        i(v, "code_lines")
                    ],
                )?;
            }
            n
        }
        "orch" => {
            let mut serves: Vec<_> = v["serves"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            serves.sort_unstable();
            serves.dedup();
            let total = tok(v, "total").filter(|n| *n > 0);
            let input = ["fresh_in", "cache_write", "cached_in"]
                .into_iter()
                .filter_map(|k| tok(v, k))
                .fold(0_i64, i64::saturating_add);
            tx.execute(
                "INSERT OR IGNORE INTO orchestration (run_id, task, role, start, end, tokens_in,
                 tokens_out, serves, kind, sub, agent, model, effort, cache_in, est, backfilled,
                 duration_s, total_tokens) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
                params![run, serves.first(),s(v,"role"),s(v,"ts"),s(v,"end"),total.or((input>0).then_some(input)),
                tok(v,"out"),serde_json::json!(serves).to_string(),s(v,"kind"),s(v,"sub"),s(v,"agent"),
                s(v,"model"),s(v,"effort"),tok(v,"cached_in"),v["est"]==true,v["backfilled"]==true,
                f(v,"duration_s"),total],
            )?
        }
        "task-start" => tx.execute(
            "INSERT OR IGNORE INTO orchestration (run_id, task, role, start, serves)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                run,
                s(v, "task"),
                s(v, "role"),
                s(v, "ts"),
                v.get("serves").map(Value::to_string)
            ],
        )?,
        "task-end" => tx.execute(
            "INSERT INTO orchestration (run_id, task, role, end, tokens_in, tokens_out, serves)
             VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(run_id) DO UPDATE SET end = excluded.end,
             tokens_in = excluded.tokens_in, tokens_out = excluded.tokens_out,
             serves = excluded.serves",
            params![
                run,
                s(v, "task"),
                s(v, "role"),
                s(v, "ts"),
                tok(v, "in"),
                tok(v, "out"),
                v.get("serves").map(Value::to_string)
            ],
        )?,
        super::quota::EVENT | super::quota::ERROR => usize::from(super::quota::import(tx, v)?),
        "" => return Ok(Err("no event".into())),
        other => return Ok(Err(format!("not a transaction: {other}"))),
    };
    Ok(if changed > 0 {
        Ok(())
    } else {
        Err(format!("duplicate {event}"))
    })
}

/// Every row of the ledger's tables as text, for the tests that compare
/// builds. Local quota samples vary independently.
#[doc(hidden)]
pub fn dump(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut out = Vec::new();
    for t in TABLES {
        // Keep the original positional export stable as optional metadata grows.
        let columns = match t {
            "run" => "run_id,start,end,exit,duration_s,tokens_in,tokens_out,token_source,usd,usd_source,
                      fix_round,tokens_fresh_in,finish_reason,request_id,prompt_class,tier,template_version",
            "dispatch" => "run_id,task,agent,model,objective,branch,brief,sent,queue_wait_s,reason",
            "output" => "run_id,smf,status,files,lines_added,lines_deleted,checks,log_path",
            "orchestration" => "run_id,task,role,start,end,tokens_in,tokens_out,usd,serves",
            _ => "*",
        };
        let mut st = conn.prepare(&format!("SELECT {columns} FROM {t} ORDER BY 1, 2"))?;
        let n = st.column_count();
        let rows = st.query_map([], |r| {
            let mut cells = Vec::with_capacity(n);
            for c in 0..n {
                cells.push(match r.get_ref(c)? {
                    ValueRef::Text(b) => format!("Text({:?})", String::from_utf8_lossy(b)),
                    other => format!("{other:?}"),
                });
            }
            Ok(format!("{t}|{}", cells.join("|")))
        })?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
