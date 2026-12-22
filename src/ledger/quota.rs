// SPDX-License-Identifier: BSD-3-Clause
//! Persist local plan observations independently of dispatch records.
use super::newest::{Newest, newest};
use crate::sessions::Quota;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::path::Path;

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
    open(root)?.query_row(
        "INSERT INTO quota_error(agent,run_id,window,resets_at,matched_text)
         VALUES(?,?,?,?,?) RETURNING error_id",
        params![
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
    read_at(root, std::time::SystemTime::now().into())
}

pub(crate) fn read_at(root: &Path, now: DateTime<Utc>) -> Vec<Quota> {
    let rows = newest(&crate::history::storage::read_ledger_lossy(root), now);
    rows.into_iter()
        .filter_map(|((agent, window), row)| reading(agent, window, &row))
        .collect()
}

fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn reading(agent: String, window: String, row: &Newest) -> Option<Quota> {
    let good = row.good.as_ref()?;
    Some(Quota {
        agent,
        window,
        used_pct: good.used_pct,
        resets_at: good.reset.map(stamp),
        observed_at: stamp(good.at),
        source: good.source.clone(),
        unavailable_since: row.unknown_since().map(stamp),
        probe_failed_at: row.failed.map(stamp),
    })
}

pub fn report(root: &Path, as_json: bool) -> Result<String, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let rows = local(root);
    refresh(root, &rows, as_json, std::time::SystemTime::now().into())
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
    for ((agent, window), row) in newest(&ledger, now) {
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
        let mut json = serde_json::json!(v);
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
        let root = std::env::temp_dir().join(format!(
            "aeon-quota-{:?}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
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
    fn the_report_says_why_a_reading_is_not_current() {
        let root = std::env::temp_dir().join(format!("aeon-quota-why-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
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

    #[test]
    fn a_report_before_anything_was_recorded_makes_the_state_dir() {
        let root = std::env::temp_dir().join(format!("aeon-quota-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        report(&root.join("state"), true).unwrap();
        assert!(crate::store::ledger_db(root.join("state")).is_file());
        fs::remove_dir_all(&root).unwrap();
    }
}
