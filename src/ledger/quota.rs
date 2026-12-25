// SPDX-License-Identifier: BSD-3-Clause
//! Persist local plan observations independently of dispatch records.
use super::newest::{Newest, newest};
use crate::sessions::Quota;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// The records of what a run used of its plan, and of a plan that refused it.
/// records.db keeps them in tables, made again from these.
pub(crate) const EVENT: &str = "quota";
pub(crate) const ERROR: &str = "quota-error";

/// Write one of them to the ledger. The tables are filled also when that
/// fails: a run goes on without either.
fn log(root: &Path, event: Value) {
    let Value::Object(event) = event else { return };
    let fields: Map<_, _> = event.into_iter().filter(|(_, v)| !v.is_null()).collect();
    if let Err(e) = crate::chain::append(root, crate::chain::Log::Records, fields) {
        eprintln!("quota record: {e}");
    }
}

/// Bring one of them into the tables. False when it is there already.
pub(super) fn import(tx: &rusqlite::Transaction<'_>, v: &Value) -> rusqlite::Result<bool> {
    let text = |v: &Value, k: &str| v[k].as_str().map(str::to_owned);
    if v["event"] == ERROR {
        return Ok(tx.execute(
            "INSERT OR IGNORE INTO quota_error(error_id,agent,run_id,window,resets_at,matched_text)
             VALUES(?,?,?,?,?,?)",
            params![
                text(v, "error_id"),
                text(v, "agent"),
                text(v, "run_id"),
                text(v, "window"),
                text(v, "resets_at"),
                text(v, "matched_text")
            ],
        )? > 0);
    }
    let mut rows = 0;
    for w in v["windows"].as_array().into_iter().flatten() {
        rows += tx.execute(
            "INSERT OR IGNORE INTO quota_dispatch(agent,window,observed_at,run_id,phase,source,missing_reason,reading_id)
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                text(v, "agent"),
                text(w, "window"),
                text(v, "ts"),
                text(v, "run_id"),
                text(v, "phase"),
                text(w, "source"),
                text(w, "missing"),
                text(w, "reading_id")
            ],
        )?;
        if let Some(used) = w["used_pct"].as_f64() {
            tx.execute(
                "INSERT OR IGNORE INTO quota(agent,window,observed_at,used_pct,resets_at,source)
                 VALUES(?,?,?,?,?,?)",
                params![
                    text(w, "agent"),
                    text(w, "window"),
                    text(w, "observed_at"),
                    used,
                    text(w, "resets_at"),
                    text(w, "source")
                ],
            )?;
        }
    }
    Ok(rows > 0)
}

pub(super) fn local(root: &Path) -> Vec<Quota> {
    let mut rows = Vec::new();
    for agent in ["Grok", "Codex", "Claude", "Gemini-AG"]
        .into_iter()
        .filter_map(crate::agents::get)
    {
        let result = match agent.name() {
            "Claude" | "Gemini-AG" => agent.quota(root),
            _ => agent.home().and_then(|home| agent.quota(&home)),
        };
        match result {
            Ok(found) => rows.extend(found),
            Err(err) => eprintln!("quota scan: {err}"),
        }
    }
    rows
}

pub(super) fn insert(conn: &mut Connection, rows: &[Quota]) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let count = insert_rows(&tx, rows)?;
    tx.commit()?;
    Ok(count)
}

fn insert_rows(tx: &rusqlite::Transaction<'_>, rows: &[Quota]) -> rusqlite::Result<usize> {
    let mut count = 0;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO quota(agent,window,observed_at,used_pct,resets_at,source)
            VALUES(?,?,?,?,?,?) ON CONFLICT(agent,window,observed_at) DO NOTHING",
        )?;
        for q in rows {
            count += stmt.execute(params![
                q.agent,
                q.window,
                q.observed_at,
                q.used_pct,
                q.resets_at,
                q.source
            ])?;
        }
    }
    Ok(count)
}

/// The quota table feeds numeric gauges. Keep the dispatch association and
/// failures separately so an unavailable reading can never look like 0% used.
pub(crate) struct Dispatch<'a> {
    pub agent: &'a str,
    pub run_id: &'a str,
    pub phase: &'a str,
    pub observed_at: &'a str,
    pub source: &'a str,
}

impl Dispatch<'_> {
    pub fn record(
        &self,
        root: &Path,
        windows: BTreeMap<&'static str, Result<Quota, &'static str>>,
    ) -> rusqlite::Result<BTreeMap<&'static str, String>> {
        let kept: Vec<_> = windows
            .iter()
            .map(|(window, reading)| match reading {
                Ok(q) => json!({"window": window, "agent": q.agent, "used_pct": q.used_pct,
                    "resets_at": q.resets_at, "observed_at": q.observed_at, "source": q.source,
                    "reading_id": q.reading_id()}),
                Err(why) => json!({"window": window, "missing": why, "source": self.source,
                    "reading_id": format!("missing:{}:{window}:{}", self.agent, self.observed_at)}),
            })
            .collect();
        log(
            root,
            json!({"event": EVENT, "ts": self.observed_at, "agent": self.agent,
                "run_id": self.run_id, "phase": self.phase, "windows": kept}),
        );
        let mut conn = open(root)?;
        let tx = conn.transaction()?;
        let mut ids = BTreeMap::new();
        let mut rows = Vec::new();
        for (window, reading) in windows {
            let (id, source) = match &reading {
                Ok(q) => (q.reading_id(), q.source.as_str()),
                Err(_) => (
                    format!("missing:{}:{window}:{}", self.agent, self.observed_at),
                    self.source,
                ),
            };
            tx.execute(
                "INSERT INTO quota_dispatch(agent,window,observed_at,run_id,phase,source,missing_reason,reading_id)
                 VALUES(?,?,?,?,?,?,?,?)",
                params![self.agent, window, self.observed_at, self.run_id, self.phase,
                        source, reading.as_ref().err(), id],
            )?;
            ids.insert(window, id);
            if let Ok(q) = reading {
                rows.push(q);
            }
        }
        insert_rows(&tx, &rows)?;
        tx.commit()?;
        Ok(ids)
    }
}

pub(crate) fn record_error(
    root: &Path,
    error: &crate::agents::QuotaError,
) -> rusqlite::Result<String> {
    let id = crate::chain::name();
    log(
        root,
        json!({"event": ERROR, "error_id": id, "agent": error.agent, "run_id": error.run_id,
            "window": error.window, "resets_at": error.resets_at,
            "matched_text": error.matched_text,
            "ts": crate::clock::millis(crate::clock::now())}),
    );
    open(root)?.query_row(
        "INSERT INTO quota_error(error_id,agent,run_id,window,resets_at,matched_text)
         VALUES(?,?,?,?,?,?) RETURNING error_id",
        params![
            id,
            error.agent,
            error.run_id,
            error.window,
            error.resets_at,
            error.matched_text
        ],
        |r| r.get(0),
    )
}

/// The newest reading per provider and window from every store in `root`,
/// never creating a database or running a scan. A row whose window is over
/// carries `unavailable_since`, one with a later failed probe `probe_failed_at`.
pub(crate) fn read(root: &Path) -> Vec<Quota> {
    read_at(root, crate::clock::now())
}

pub(crate) fn read_at(root: &Path, now: DateTime<Utc>) -> Vec<Quota> {
    let rows = newest(&crate::history::storage::read_ledger_lossy(root), now);
    rows.into_iter()
        .filter_map(|((agent, window), row)| reading(agent, window, &row))
        .collect()
}

fn reading(agent: String, window: String, row: &Newest) -> Option<Quota> {
    let good = row.good.as_ref()?;
    Some(Quota {
        agent,
        window,
        used_pct: good.used_pct,
        resets_at: good.reset.map(crate::clock::nanos),
        observed_at: crate::clock::nanos(good.at),
        source: good.source.clone(),
        unavailable_since: row.unknown_since().map(crate::clock::nanos),
        probe_failed_at: row.failed.map(crate::clock::nanos),
    })
}

pub fn report(root: &Path, as_json: bool) -> Result<String, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let rows = local(root);
    refresh(root, &rows, as_json, crate::clock::now())
        .map_err(|e| format!("{}: {e}", crate::store::ledger_db(root).display()))
}

fn open(root: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(crate::store::ledger_db(root))?;
    if conn.table_exists(None, "dispatch")? {
        super::db::ensure_quota(&conn)?;
    } else {
        conn.execute_batch(super::db::SCHEMA)?;
    }
    Ok(conn)
}

fn refresh(
    root: &Path,
    rows: &[Quota],
    as_json: bool,
    now: DateTime<Utc>,
) -> rusqlite::Result<String> {
    insert(&mut open(root)?, rows)?;
    let ledger = crate::history::storage::read_ledger_lossy(root);
    let mut data = Vec::new();
    let mut lines = Vec::new();
    let targets = crate::target::holding(&ledger, now);
    for ((agent, window), row) in newest(&ledger, now) {
        // A target counts to the week, or to its own end before that.
        let target = targets.get(&agent).filter(|_| window == "weekly");
        let Some(v) = reading(agent, window, &row) else {
            continue;
        };
        let used = crate::agents::usage::percent(v.used_pct);
        let failed = v.probe_failed_at.as_ref();
        let failed = failed.map_or_else(String::new, |t| format!("; probe failed {t}"));
        lines.push(match &v.unavailable_since {
            Some(end) => format!(
                "{} {} unknown (window ended {end}{failed}); last good {}% observed {} ({})",
                v.agent, v.window, used, v.observed_at, v.source
            ),
            None => format!(
                "{} {} {}% used, resets {}, observed {} ({}){failed}",
                v.agent,
                v.window,
                used,
                v.resets_at.as_deref().unwrap_or("unknown"),
                v.observed_at,
                v.source
            ),
        });
        if let (Some(target), Some(line)) = (target, lines.last_mut()) {
            *line += &format!("; target {}", target.say(now));
        }
        let mut json = serde_json::json!(v);
        if let Some(target) = target {
            json["target"] = target.json();
        }
        let id = row.good.and_then(|g| g.id);
        json["reading_id"] = id.unwrap_or_else(|| v.reading_id()).into();
        data.push(json);
    }
    Ok(if as_json {
        serde_json::Value::Array(data).to_string()
    } else {
        lines.join("\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{Codex, Grok, SessionAdapter};
    use serde_json::Value;
    use std::fs;

    #[test]
    fn quota_from_agent_logs_survives_rebuild() {
        let root = crate::scratch::test_dir("quota");
        let now = "2026-12-18T03:00:00Z".parse().unwrap();
        for dir in ["logs", "sessions/2026/12/18", "records"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let billing = r#"{"ts":"2026-12-18T01:00:00Z","msg":"billing: fetched credits config","ctx":{"sid":"discard-me","auth":"discard-me","config":{"key":"discard-me","expiry":"discard-me","creditUsagePercent":96,"currentPeriod":{"type":"weekly","start":"2026-12-14T00:00:00Z","end":"2026-12-21T00:00:00Z"}}}}"#;
        let exhausted = r#"{"ts":"2026-12-18T02:00:00Z","msg":"HTTP 402 Usage balance exhausted"}"#;
        let path = root.join("logs/unified.jsonl");
        fs::write(
            &path,
            format!(
                "{billing}\n{}\n{billing}\n{exhausted}\n",
                "x".repeat(300_000)
            ),
        )
        .unwrap();
        let mut rows = Grok.quota(&root).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].used_pct, 96.);
        assert_eq!(
            rows[0].resets_at.as_deref(),
            Some("2026-12-21T00:00:00.000000000Z")
        );
        assert_eq!(rows[1].used_pct, 100.);
        assert_eq!(rows[1].resets_at, rows[0].resets_at);
        let nested = r#"{"ts":"2026-12-18T02:00:00Z","msg":"request failed","ctx":{"error":{"status":402,"message":"usage balance exhausted"}}}"#;
        fs::write(&path, format!("{nested}\n{}", nested.replace("402", "400"))).unwrap();
        let alone = Grok.quota(&root).unwrap();
        assert_eq!(alone.len(), 1);
        assert_eq!(alone[0].used_pct, 100.);
        assert!(alone[0].resets_at.is_none());
        fs::write(root.join("sessions/2026/12/18/rollout-test.jsonl"),r#"{"timestamp":"2026-12-18T01:00:00Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":12.5,"resets_at":1800000000},"secondary":{"used_percent":42,"resets_at":1800003600}}}}"#).unwrap();
        rows.extend(Codex.quota(&root).unwrap());
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[2].resets_at.as_deref(),
            Some("2027-01-15T08:00:00.000000000Z")
        );
        assert_eq!(
            rows[3].resets_at.as_deref(),
            Some("2027-01-15T09:00:00.000000000Z")
        );
        let standalone = root.join("standalone");
        fs::create_dir(&standalone).unwrap();
        assert!(
            refresh(&standalone, &rows, true, now)
                .unwrap()
                .contains("secondary")
        );
        super::super::db::build_with(&root, rows).unwrap();
        let db = crate::store::ledger_db(&root);
        let mut conn = Connection::open(&db).unwrap();
        assert_eq!(insert(&mut conn, &Codex.quota(&root).unwrap()).unwrap(), 0);
        assert_eq!(insert(&mut conn, &alone).unwrap(), 0);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM quota", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            4
        );
        drop(conn);
        assert!(
            !fs::read(&db)
                .unwrap()
                .windows(10)
                .any(|w| w == b"discard-me")
        );
        super::super::db::build_with(&root, vec![]).unwrap();
        let out: Value = serde_json::from_str(&refresh(&root, &[], true, now).unwrap()).unwrap();
        assert_eq!(out.as_array().unwrap().len(), 3);
        assert_eq!(out[0]["window"], "primary");
        assert_eq!(out[0]["used_pct"], 12.5);
        assert_eq!(out[1]["window"], "secondary");
        assert_eq!(out[1]["used_pct"], 42.);
        assert_eq!(out[2]["agent"], "Grok");
        assert_eq!(out[2]["used_pct"], 100.);
        assert!(
            refresh(&root, &[], false, now)
                .unwrap()
                .contains("Grok weekly 100%")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_week_of_an_agent_with_a_target_names_it() {
        let root = crate::scratch::test_dir("quota-target");
        let records = [
            r#"{"event":"probe","agent":"Codex","window":"weekly","used_pct":36,"resets_at":"2026-12-26T00:00:00Z","ts":"2026-12-22T03:00:00Z"}"#,
            r#"{"event":"probe","agent":"Codex","window":"5h","used_pct":9,"resets_at":"2026-12-22T06:00:00Z","ts":"2026-12-22T03:00:00Z"}"#,
            r#"{"event":"target","agent":"Codex","ends":"2026-12-23T00:00:00Z","use":99,"why":"pressed then","by":"planner","lmsig":"x y","ts":"2026-12-22T03:00:00Z"}"#,
        ];
        let file = crate::store::records_file(&root);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, records.join("\n") + "\n").unwrap();
        let now = "2026-12-22T04:00:00Z".parse().unwrap();
        let text = refresh(&root, &[], false, now).unwrap();
        let of = |window: &str| {
            text.lines()
                .find(|l| l.contains(window))
                .unwrap()
                .to_owned()
        };
        assert!(of("weekly").contains("; target 99% until "), "{text}");
        assert!(of("weekly").ends_with(", set by planner: pressed then"));
        assert!(!of("5h").contains("target"));
        let rows: Value = serde_json::from_str(&refresh(&root, &[], true, now).unwrap()).unwrap();
        let of = |window: &str| {
            let mut rows = rows.as_array().unwrap().iter();
            rows.find(|r| r["window"] == window).unwrap()["target"].clone()
        };
        assert_eq!(of("5h"), Value::Null);
        assert_eq!(of("weekly")["ends_effective"], "2026-12-23T00:00:00Z");
        assert_eq!(
            (&of("weekly")["use"], &of("weekly")["by"]),
            (&json!(99), &json!("planner"))
        );
    }

    #[test]
    fn the_report_says_why_a_reading_is_not_current() {
        let root = crate::scratch::test_dir("quota-why");
        let row = Quota {
            agent: "Codex".into(),
            window: "primary".into(),
            used_pct: 36.,
            resets_at: Some("2026-12-26T21:58:26.000000000Z".into()),
            observed_at: "2026-12-22T03:00:00.266000000Z".into(),
            source: "rollout".into(),
            unavailable_since: None,
            probe_failed_at: None,
        };
        let text = |rows: &[Quota], json, now: &str| {
            refresh(&root, rows, json, now.parse().unwrap()).unwrap()
        };
        let seen = "observed 2026-12-22T03:00:00.266000000Z (rollout)";
        assert_eq!(
            text(&[row], false, "2026-12-22T04:00:00Z"),
            format!("Codex weekly 36% used, resets 2026-12-26T21:58:26.000000000Z, {seen}")
        );
        // The ID names the stored row, under the name it was stored with.
        let json: Value = serde_json::from_str(&text(&[], true, "2026-12-22T04:00:00Z")).unwrap();
        let id = "Codex:primary:2026-12-22T03:00:00.266000000Z";
        assert_eq!(json[0]["reading_id"], id);
        assert_eq!(
            text(&[], false, "2026-12-27T00:00:00Z"),
            format!(
                "Codex weekly unknown (window ended 2026-12-26T21:58:26.000000000Z); \
                 last good 36% {seen}"
            )
        );
        // A failure after the reading is named on both lines.
        open(&root)
            .unwrap()
            .execute_batch(
                "INSERT INTO quota_dispatch VALUES
                 ('Codex','primary','2026-12-22T03:30:00Z','r','end','s','none','m')",
            )
            .unwrap();
        let failed = "probe failed 2026-12-22T03:30:00.000000000Z";
        let grok = Quota {
            agent: "Grok".into(),
            window: "weekly".into(),
            used_pct: 3.401950162513543,
            resets_at: Some("2026-12-28T18:04:11.000000000Z".into()),
            observed_at: "2026-12-22T03:00:00.000000000Z".into(),
            source: "scan".into(),
            unavailable_since: None,
            probe_failed_at: None,
        };
        let both = text(&[grok], false, "2026-12-22T04:00:00Z");
        assert!(both.contains("Grok weekly 3.4% used"), "{both}");
        let later = text(&[], false, "2026-12-29T00:00:00Z");
        assert!(later.contains("last good 3.4% observed"), "{later}");
        open(&root)
            .unwrap()
            .execute_batch("DELETE FROM quota WHERE agent='Grok'")
            .unwrap();
        assert_eq!(
            text(&[], false, "2026-12-22T04:00:00Z"),
            format!(
                "Codex weekly 36% used, resets 2026-12-26T21:58:26.000000000Z, {seen}; {failed}"
            )
        );
        assert_eq!(
            text(&[], false, "2026-12-27T00:00:00Z"),
            format!(
                "Codex weekly unknown (window ended 2026-12-26T21:58:26.000000000Z; {failed}); \
                 last good 36% {seen}"
            )
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// Whoever runs them: what their own tools left is in no test's records.db.
    #[test]
    fn no_test_reads_the_logs_of_the_account_that_runs_it() {
        for agent in ["Codex", "Claude", "Grok", "Gemini-CLI"] {
            let home = crate::agents::get(agent).unwrap().home().unwrap();
            assert_eq!(home, crate::scratch::nowhere(), "{agent}");
            assert!(!home.exists());
        }
        let root = crate::scratch::test_dir("quota-nowhere");
        crate::ledger::db::build(&root).unwrap();
        assert_eq!(local(&root).len(), 0);
    }

    #[test]
    fn a_report_before_anything_was_recorded_makes_the_state_dir() {
        let root = crate::scratch::test_dir("quota-new");
        report(&root.join("state"), true).unwrap();
        assert!(crate::store::ledger_db(root.join("state")).is_file());
        fs::remove_dir_all(&root).unwrap();
    }
}
