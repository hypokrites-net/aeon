// SPDX-License-Identifier: BSD-3-Clause
//! The `weekly` report (A1-REPORTS, T606, T814): the ISO week (Monday, Pacific)
//! ending on DAY, per agent: landed tasks, landed lines, value, cost, $ per landed
//! task and line, and pace against the even line. Built on the hourly
//! report's helpers ([`super::hourly::window`], [`super::pace::probes`]).

use super::Report;
use super::hourly::{agent_name, end_of_day, ledger_figures, read_records, when, window};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

type Time = DateTime<Utc>;

pub const SCHEMA_VERSION: u64 = 1;

pub struct Weekly;

impl Report for Weekly {
    fn name(&self) -> &'static str {
        "weekly"
    }
    fn about(&self) -> &'static str {
        "the ISO week to DAY: landed tasks, lines, value, cost, $ per task and line, pace per agent"
    }
    fn data(&self, root: &Path, day: Option<NaiveDate>) -> Result<Value, String> {
        let day = day.unwrap_or_else(|| crate::brief::pacific(std::time::SystemTime::now().into()));
        Ok(document(root, day))
    }
    fn html(&self, data: &Value) -> Option<String> {
        Some(html(data))
    }
}

/// The Monday starting DAY's ISO week.
pub fn monday(day: NaiveDate) -> NaiveDate {
    day - Duration::days(day.weekday().num_days_from_monday() as i64)
}

/// The even line: the share of the week used by an even pace at t days.
pub fn even(t: f64) -> f64 {
    100.0 * t.clamp(0.0, 7.0) / 7.0
}

fn iso(t: Time) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn ratio(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) if b != 0.0 => Some(a / b),
        _ => None,
    }
}

/// Landed lines (landed_added + landed_removed of `outcome` landed records)
/// per agent, the agent found by run_id when the record names none.
pub fn landed_lines(records: &[Value], since: Time, until: Time) -> BTreeMap<String, f64> {
    let agent_of: BTreeMap<&str, &str> = records
        .iter()
        .filter_map(|r| Some((r.get("run_id")?.as_str()?, r.get("agent")?.as_str()?)))
        .collect();
    let mut out = BTreeMap::new();
    for r in records {
        if r.get("event").and_then(Value::as_str) != Some("outcome")
            || r.get("result").and_then(Value::as_str) != Some("landed")
            || !when(r).is_some_and(|t| since <= t && t < until)
        {
            continue;
        }
        let n = |k: &str| r.get(k).and_then(Value::as_f64);
        let (a, d) = (n("landed_added"), n("landed_removed"));
        if a.is_none() && d.is_none() {
            continue;
        }
        let who = r
            .get("agent")
            .and_then(Value::as_str)
            .or_else(|| {
                r.get("run_id")
                    .and_then(Value::as_str)
                    .and_then(|id| agent_of.get(id).copied())
            })
            .map_or("?".into(), agent_name);
        *out.entry(who).or_insert(0.0) += a.unwrap_or(0.0) + d.unwrap_or(0.0);
    }
    out
}

/// Keep the latest sample per service week, even when the ISO week spans a reset.
/// Older task-end readings only carry elapsed days. A drop in t starts a new cycle.
fn weekly_pacing(records: &[Value], since: Time, until: Time) -> Vec<Value> {
    let mut samples = Vec::new();
    for (agent, seen, reset, pct) in super::pace::probes(records) {
        if since <= seen
            && seen < until
            && let Some(pct) = pct.as_f64()
        {
            samples.push((
                agent,
                seen,
                Some(reset),
                pct,
                super::pace::days_since(reset, seen),
            ));
        }
    }
    for r in records {
        if r["event"] == "task-end"
            && let Some(seen) = when(r).filter(|t| since <= *t && *t < until)
            && let Some(agent) = r["agent"].as_str()
            && let Some(t) = r["pacing"]["t"].as_f64()
            && let Some(pct) = r["pacing"]["pct"].as_f64()
        {
            samples.push((agent, seen, None, pct, t));
        }
    }
    samples.sort_by_key(|&(a, seen, reset, ..)| (a, seen, reset));
    let mut rows = Vec::new();
    let mut previous = None;
    for (agent, seen, reset, pct, t) in samples {
        let mut end = reset;
        if let Some((last_agent, last_reset, last_t)) = previous
            && agent == last_agent
            && match (last_reset, reset) {
                (Some(old), Some(new)) => old == new,
                (Some(old), None) => seen < old,
                (None, _) => t >= last_t,
            }
        {
            rows.pop();
            end = reset.or(last_reset);
        }
        let line = even(t);
        rows.push(
            json!({"agent": agent, "ts": iso(seen), "resets_at": end.map(iso),
                         "pct": pct, "t": t, "even": line, "gap": pct - line}),
        );
        previous = Some((agent, end, t));
    }
    rows
}

/// The weekly document for the ISO week ending on DAY.
pub fn document(root: &Path, day: NaiveDate) -> Value {
    let since = end_of_day(monday(day) - Duration::days(1));
    let until = end_of_day(day);
    let records = read_records(root);
    let have = records.is_some();
    let records = records.unwrap_or_default();
    let w = window(&records, since, until);
    let lines = landed_lines(&records, since, until);
    let pace_rows = weekly_pacing(&records, since, until);
    // Use the ledger's market benchmark, but only this week's lines and spend.
    let figures = crate::ledger::report::report(root)
        .ok()
        .as_ref()
        .and_then(ledger_figures);
    let mpl = figures.as_ref().and_then(|f| f["market_per_line"].as_f64());

    let names: BTreeSet<String> = w["agents"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .chain(lines.keys().cloned())
        .chain(
            pace_rows
                .iter()
                .filter_map(|r| r["agent"].as_str().map(str::to_owned)),
        )
        .collect();
    let mut total_lines = None;
    let rows: Vec<Value> = names
        .iter()
        .map(|a| {
            let t = &w["agents"][a];
            let landed = t["landed"].as_u64().unwrap_or(0);
            let usd = t["usd"].as_f64();
            let l = lines.get(a).copied();
            if let Some(l) = l {
                total_lines = Some(total_lines.unwrap_or(0.0) + l);
            }
            json!({"agent": a, "landed": landed,
                   "failed": t["failed"].as_u64().unwrap_or(0),
                   "lines": l, "usd": usd,
                   "usd_per_task": ratio(usd, Some(landed as f64)),
                   "usd_per_line": ratio(usd, l)})
        })
        .collect();
    let stale = |mut v: Value| {
        v["stale_since"] = if have { Value::Null } else { json!(iso(until)) };
        if !have {
            v["missing"] = json!("records/*.jsonl");
        }
        v
    };
    let landed = w["landed"].as_u64().unwrap_or(0);
    let usd = w["usd"].as_f64();
    let week = stale(json!({
        "iso_week": format!("{}-W{:02}", day.iso_week().year(), day.iso_week().week()),
        "since": iso(since), "until": iso(until),
        "landed": landed, "failed": w["failed"], "lines": total_lines, "usd": usd,
        "usd_per_task": ratio(usd, Some(landed as f64)),
        "usd_per_line": ratio(usd, total_lines)}));
    let mut value = json!({"market_per_line": mpl, "stale_since": null});
    if figures.is_none() {
        value["missing"] = json!("records.db");
    } else if mpl.is_none() && crate::ledger::cost::market(root).is_none() {
        value["missing"] = json!("market/prices.json");
    }
    if !value["missing"].is_null() {
        value["stale_since"] = json!(iso(until));
    }
    let mut doc = Map::new();
    doc.insert("schema_version".into(), json!(SCHEMA_VERSION));
    doc.insert("report".into(), json!("weekly"));
    doc.insert("date".into(), json!(day.to_string()));
    doc.insert("week".into(), week);
    doc.insert("value".into(), value);
    doc.insert("by_agent".into(), stale(json!({"rows": rows})));
    doc.insert("pacing".into(), stale(json!({"rows": pace_rows})));
    Value::Object(doc)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn cell(v: &Value) -> String {
    match v {
        Value::Null => "&ndash;".into(),
        Value::Number(n) => match n.as_f64() {
            Some(x) if x.fract() != 0.0 => format!("{x:.2}"),
            _ => n.to_string(),
        },
        Value::String(s) => esc(s),
        other => esc(&other.to_string()),
    }
}

fn table(rows: &Value, cols: &[&str]) -> String {
    let mut h = String::from("<table><tr>");
    for c in cols {
        h += &format!("<th>{c}</th>");
    }
    h += "</tr>";
    for r in rows.as_array().into_iter().flatten() {
        h += "<tr>";
        for c in cols {
            h += &format!("<td>{}</td>", cell(&r[*c]));
        }
        h += "</tr>";
    }
    h + "</table>"
}

/// A static page (no JavaScript) of a weekly data document.
pub fn html(d: &Value) -> String {
    let w = &d["week"];
    let mut h = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Weekly {}</title></head><body><h1>Week {} (to {})</h1>",
        cell(&w["iso_week"]),
        cell(&w["iso_week"]),
        cell(&d["date"])
    );
    for key in ["week", "by_agent", "value", "pacing"] {
        let section = &d[key];
        if !section["stale_since"].is_null() {
            h += &format!(
                "<p>{key} stale since {} (missing {})</p>",
                cell(&section["stale_since"]),
                cell(&section["missing"])
            );
        }
    }
    h += &table(
        &json!([w]),
        &[
            "landed",
            "failed",
            "lines",
            "usd",
            "usd_per_task",
            "usd_per_line",
        ],
    );
    h += "<h2>By agent</h2>";
    h += &table(
        &d["by_agent"]["rows"],
        &[
            "agent",
            "landed",
            "failed",
            "lines",
            "usd",
            "usd_per_task",
            "usd_per_line",
        ],
    );
    h += "<h2>Pace against the even line</h2>";
    h += &table(
        &d["pacing"]["rows"],
        &["agent", "resets_at", "pct", "t", "even", "gap"],
    );
    h + "</body></html>\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str, log: &str) -> Self {
            let root = std::env::temp_dir().join(format!("weekly-{tag}-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let fixture = Self(root);
            fs::create_dir(crate::store::ledger_dir(&fixture.0)).unwrap();
            fs::write(crate::store::ledger_dir(&fixture.0).join("week.jsonl"), log).unwrap();
            fixture
        }

        fn data(&self) -> Value {
            Weekly
                .data(&self.0, Some("2026-12-17".parse().unwrap()))
                .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn empty_week() {
        let f = Fixture::new("empty", "");
        let d = f.data();
        assert_eq!(d["week"]["landed"], 0);
        assert!(d["week"]["usd_per_task"].is_null());
        for section in ["by_agent", "pacing"] {
            assert_eq!(d[section]["rows"], json!([]));
            assert!(d[section]["stale_since"].is_null());
        }
        assert_eq!(d["value"]["missing"], "records.db");
    }

    #[test]
    fn across_reset() {
        let f = Fixture::new(
            "reset",
            r#"
{"event":"probe","agent":"Codex","window":"weekly","ts":"2026-12-16T20:00:00Z","resets_at":"2026-12-23T08:00:00Z","used_pct":8}
{"event":"probe","agent":"Codex","window":"weekly","ts":"2026-12-15T20:00:00Z","resets_at":"2026-12-16T08:00:00Z","used_pct":95}
{"event":"probe","agent":"Codex","window":"weekly","ts":"2026-12-14T20:00:00Z","resets_at":"2026-12-16T08:00:00Z","used_pct":70}
"#,
        );
        let d = f.data();
        let rows = d["pacing"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["pct"], 95.0);
        assert_eq!(rows[0]["t"], 6.5);
        assert_eq!(rows[1]["t"], 0.5);
        assert_eq!(rows[1]["gap"], 8.0 - even(0.5));
        let html = Weekly.html(&d).unwrap();
        assert!(html.contains("2026-12-23T08:00:00Z") && !html.contains("<script"));
    }

    #[test]
    fn task_readings_restart_at_reset() {
        let f = Fixture::new(
            "tasks",
            r#"
{"event":"task-end","agent":"Claude","ts":"2026-12-15T20:00:00Z","pacing":{"pct":95,"t":6.5}}
{"event":"task-end","agent":"Claude","ts":"2026-12-16T20:00:00Z","pacing":{"pct":8,"t":0.5}}
"#,
        );
        let d = f.data();
        assert_eq!(d["pacing"]["rows"][0]["pct"], 95.0);
        assert_eq!(d["pacing"]["rows"][1]["pct"], 8.0);
    }

    #[test]
    fn weekly_value_uses_landed_lines_and_market_price() {
        let f = Fixture::new(
            "value",
            r#"
{"event":"end","ts":"2026-12-14T09:00:00Z","run_id":"a","agent":"Codex","cost_usd":2,"tokens":{"in":100,"out":50}}
{"event":"outcome","ts":"2026-12-14T10:00:00Z","run_id":"a","result":"landed","landed_added":10}
{"event":"end","ts":"2026-12-18T08:00:00Z","run_id":"b","agent":"Codex","cost_usd":10}
"#,
        );
        crate::ledger::db::build(&f.0).unwrap();
        assert_eq!(f.data()["value"]["missing"], "market/prices.json");
        fs::create_dir(crate::store::market_dir(&f.0)).unwrap();
        fs::write(
            crate::store::market_prices(&f.0),
            r#"{"date":"2026-12-17","in":0.01,"out":0.04}"#,
        )
        .unwrap();
        let d = f.data();
        assert!(d["value"]["stale_since"].is_null());
        assert_eq!(d["value"]["market_per_line"], 0.3);
        assert!(d["by_agent"]["rows"][0].get("value").is_none());
    }

    #[test]
    fn missing_db_keeps_weekly_counts() {
        let f = Fixture::new("missing", include_str!("fixtures/weekly-ledger.jsonl"));
        let d = f.data();
        assert_eq!(d["value"]["stale_since"], "2026-12-18T08:00:00Z");
        assert_eq!(d["value"]["missing"], "records.db");
        assert_eq!(d["by_agent"]["rows"][1]["usd_per_task"], 2.0);
        assert_eq!(d["week"]["lines"], 400.0);
        assert!(Weekly.html(&d).unwrap().contains("records.db"));
        assert!(!crate::store::ledger_db(&f.0).exists());
    }
}
