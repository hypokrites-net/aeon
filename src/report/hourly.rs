// SPDX-License-Identifier: BSD-3-Clause
//! The `hourly` report, the Productivity Monitor (formerly the hourly brief;
//! A1-REPORTS, T596). One JSON document, schema_version 1, sections cover,
//! weekly, by_agent (24 h), by_agent_7d, value, pacing, ledger and needs_you; each section carries
//! `stale_since` (null when its source was read, else the report time) and,
//! when stale, `missing` (the source it could not read).
//!
//! The figures are planning tools/brief.py's, ported unchanged:
//! - [`read_records`] = ledger.py `read` over sorted ROOT/records/*.jsonl
//!   (agent names through [`agent_name`], ledger.py `agent_name`);
//! - [`window`] = brief.py `ledger_window` (cover: 24 h, weekly: 7 days);
//! - [`ledger_figures`] = brief.py `ledger_figures` over the `ledger` report;
//! - [`pacing`] = ledger.py `readings`, the last reading per agent in the week;
//! - [`needs_you`] = brief.py `parse_notes` + `split_row` of reports/notes.md.
//!
//! - [`super::gitlines`] = brief.py `last_window`'s git half and `daily_coded`
//!   (commits and lines per agent, Coded-By; section `git`, cover/weekly/by_agent);
//! - [`super::value`] = value.py committed dollars per agent (no ranking: that is the brief's);
//! - [`super::pace`] = pacing.py `current_week` + `line` (pacing.chart).
//!
//! `not_ported` stays in the document, empty: everything brief.py renders is here.

use super::Report;
use crate::agents::{metered, usage};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

type Time = DateTime<Utc>;

pub const SCHEMA_VERSION: u64 = 1;
pub const WEEK_HOURS: i64 = 24 * 7;

pub struct Hourly;

impl Report for Hourly {
    fn name(&self) -> &'static str {
        "hourly"
    }
    fn about(&self) -> &'static str {
        "the Productivity Monitor: cover, weekly, by agent, value, pacing, ledger, needs you"
    }
    fn data(&self, root: &Path, day: Option<NaiveDate>) -> Result<Value, String> {
        let until = match day {
            Some(d) => end_of_day(d),
            None => {
                let now = Time::from(std::time::SystemTime::now());
                now.with_nanosecond(0)
                    .and_then(|t| t.with_second(0))
                    .and_then(|t| t.with_minute(0))
                    .unwrap_or(now)
            }
        };
        Ok(document(root, until))
    }

    fn html(&self, data: &Value) -> Option<String> {
        html(data)
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn cell(row: &Value, key: &str) -> String {
    match &row[key] {
        Value::String(text) if !matches!(text.trim(), "" | "-") => return escape(text),
        Value::Number(n) if key == "balance_usd" => {
            return format!("${:.2}", n.as_f64().unwrap().max(0.));
        }
        Value::Number(n) => return n.to_string(),
        Value::Bool(b) => return b.to_string(),
        _ => {}
    }
    let reason = match key {
        "rating" => "no scored verdicts",
        "balance_usd" => "no balance reading",
        "usd" => "no recorded cost",
        "headline" => "no headline in reports/notes.md",
        "commits" | "lines_added" | "lines_removed" | "coded_lines" => "no git figures",
        "per_task" => "requires spend and landed tasks",
        "usd_per_line" => "requires cost and landed lines",
        _ => "not recorded in the report",
    };
    format!("not available ({reason})")
}

fn fields(h: &mut String, row: &Value, keys: &[&str]) {
    h.push_str("<dl>");
    for key in keys {
        h.push_str(&format!("<dt>{key}</dt><dd>{}</dd>", cell(row, key)));
    }
    h.push_str("</dl>");
}

/// Rows are either an array of records or a map keyed by agent.
fn table(h: &mut String, rows: &Value, keys: &[&str], empty: &str) {
    if !truthy(rows) {
        h.push_str(&format!("<p>{empty}</p>"));
        return;
    }
    h.push_str("<table><tr>");
    for key in keys {
        h.push_str(&format!("<th>{key}</th>"));
    }
    h.push_str("</tr>");
    let mut render = |agent: Option<&str>, row: &Value| {
        h.push_str("<tr>");
        for &key in keys {
            let text = match (key, agent) {
                ("agent", Some(name)) if !matches!(name.trim(), "" | "-") => escape(name),
                _ => cell(row, key),
            };
            h.push_str(&format!("<td>{text}</td>"));
        }
        h.push_str("</tr>");
    };
    if let Some(map) = rows.as_object() {
        for (name, row) in map {
            render(Some(name), row);
        }
    } else if let Some(list) = rows.as_array() {
        for row in list {
            render(None, row);
        }
    }
    h.push_str("</table>");
}

fn usage_table(h: &mut String, agents: &Value) {
    let Some(rows) = agents.as_object().filter(|m| !m.is_empty()) else {
        h.push_str("<p>not available (no pacing readings this week)</p>");
        return;
    };
    h.push_str("<table><tr><th>Agent provider</th><th>Balance</th><th>Pace</th><th>Spend/day</th><th>ETA</th><th>Use</th><th>ts</th><th>pct</th><th>t</th></tr>");
    for (name, row) in rows {
        // Pay as you go has no week to keep pace with; the JSON keeps its rating.
        let paid = metered(name);
        h.push_str(&format!("<tr><td>{}</td>", escape(name)));
        for key in ["balance", "pace", "daily", "eta", "spend", "ts", "pct", "t"] {
            let value = if row[key].is_null() || paid && key == "pace" {
                "–".into()
            } else {
                cell(row, key)
            };
            h.push_str(&format!("<td>{value}</td>"));
        }
        h.push_str("</tr>");
        if let Some(models) = row["models"].as_object() {
            for (model, m) in models {
                h.push_str(&format!(
                    "<tr><td>&emsp;{}</td><td>–</td><td>{}</td><td>{}</td>\
                     <td>–</td><td>{}</td><td colspan=\"3\"></td></tr>",
                    escape(model),
                    if paid { "–".into() } else { cell(m, "pace") },
                    cell(m, "daily"),
                    cell(m, "spend")
                ));
            }
        }
    }
    h.push_str("</table>");
}

fn html(d: &Value) -> Option<String> {
    let mut h = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Productivity Monitor</title></head>\
         <body><h1>Productivity Monitor</h1><p>{}</p>",
        cell(d, "generated_for")
    );
    for (key, title) in [
        ("cover", "Cover (24 hours)"),
        ("weekly", "Weekly"),
        ("by_agent", "By agent (24 hours)"),
        ("value", "Value"),
        ("pacing", "Pacing"),
        ("ledger", "Ledger"),
        ("needs_you", "Needs you"),
    ] {
        let section = d.get(key).filter(|v| v.is_object())?;
        h += &format!("<section id=\"{key}\"><h2>{title}</h2>");
        if !section["stale_since"].is_null() {
            h += &format!(
                "<p>stale_since: {}. Data not available (missing {}).</p>",
                cell(section, "stale_since"),
                cell(section, "missing")
            );
            // Unread sources can leave zero-filled summaries. Value combines
            // independent sources, so its committed costs may still be known.
            if key != "value" {
                h += "</section>";
                continue;
            }
        }
        match key {
            "cover" | "weekly" => {
                if key == "cover" {
                    fields(&mut h, section, &["date", "headline"]);
                    if truthy(&section["flags"]) {
                        table(&mut h, &section["flags"], &["ts", "agent", "flag"], "");
                    }
                    if truthy(&section["unreviewed"]) {
                        h += "<h3 class=\"red\">Finished, unreviewed</h3>";
                        table(
                            &mut h,
                            &section["unreviewed"],
                            &["ts", "agent", "task", "run_id", "hours"],
                            "",
                        );
                    }
                }
                fields(
                    &mut h,
                    section,
                    &[
                        "since",
                        "until",
                        "tasks_landed",
                        "tasks_failed",
                        "rating",
                        "rating_count",
                        "usd",
                        "balance_usd",
                        "agent_s",
                        "commits",
                        "lines_added",
                        "lines_removed",
                    ],
                );
            }
            "by_agent" => table(
                &mut h,
                &section["rows"],
                &[
                    "agent",
                    "runs",
                    "landed",
                    "failed",
                    "blocked",
                    "rating",
                    "usd",
                    "agent_s",
                    "commits",
                    "lines_added",
                    "lines_removed",
                    "coded_lines",
                ],
                "not available (no agent activity recorded)",
            ),
            "value" => {
                fields(&mut h, section, &["market_l_per_10c", "market_per_line"]);
                fields(
                    &mut h,
                    &section["committed"],
                    &["used", "budget", "per_task"],
                );
            }
            "pacing" => usage_table(&mut h, &section["agents"]),
            "ledger" => {
                let figures = &section["figures"];
                fields(&mut h, figures, &["market_l_per_10c", "market_per_line"]);
                table(
                    &mut h,
                    &figures["agents"],
                    &[
                        "agent",
                        "landings",
                        "usd",
                        "lines",
                        "usd_per_line",
                        "l_per_10c",
                        "value",
                    ],
                    "not available (no ledger entries)",
                );
            }
            "needs_you" => table(
                &mut h,
                &section["items"],
                &["code", "repo", "item"],
                "No items need your attention.",
            ),
            _ => unreachable!(),
        }
        h += "</section>";
    }
    Some(h + "</body></html>\n")
}

/// The end of a Pacific calendar day (its next midnight), as brief.rs counts days.
pub(crate) fn end_of_day(d: NaiveDate) -> Time {
    let next = d.succ_opt().unwrap_or(d);
    let early = next.and_hms_opt(7, 0, 0).unwrap().and_utc();
    if crate::brief::pacific(early) == next {
        early
    } else {
        early + Duration::hours(1)
    }
}

/// ledger.py AGENTS + OR_TRIAL + OR_DROPPED + Cursor, matched without case.
const KNOWN: &[&str] = &[
    "Claude",
    "Codex",
    "Grok",
    "Gemini-AG",
    "DeepSeek-OR",
    "GLM-OR",
    "Flint-OR",
    "Ember-OR",
    "Gemma-OR",
    "Qwen-OR",
    "Nemotron-OR",
    "NemotronVL-OR",
    "Cursor",
];
/// ledger.py AGENT_ALIASES.
const ALIASES: &[(&str, &str)] = &[
    ("deepseek", "DeepSeek-OR"),
    ("glm", "GLM-OR"),
    ("nemotron", "Nemotron-OR"),
    ("gemma", "Gemma-OR"),
    ("flint", "Flint-OR"),
    ("nemotronvl", "NemotronVL-OR"),
    ("ember", "Ember-OR"),
    ("qwen", "Qwen-OR"),
    ("grok cli", "Grok"),
    ("gemini cli", "Gemini-AG"),
    ("gemini", "Gemini-AG"),
    ("grokbot", "Cursor"),
    ("grok bot", "Cursor"),
    ("grok bot (cursor)", "Cursor"),
];

/// ledger.py `agent_name`: an agent's current name for any name it carried.
/// The one place agent aliases are normalised (T618): case ignored ("codex" =
/// "Codex"), "Grok CLI" = "Grok", "DeepSeek" = "DeepSeek-OR", as value.py
/// `_base`/`pool_key` do; the ledger cost and L/10¢ report, profile and the
/// reports all group by it.
pub fn agent_name(name: &str) -> String {
    let n = name.trim();
    let low = n.to_lowercase();
    if let Some((_, a)) = ALIASES.iter().find(|(k, _)| *k == low) {
        return a.to_string();
    }
    KNOWN
        .iter()
        .find(|a| a.to_lowercase() == low)
        .map_or_else(|| n.to_string(), |a| a.to_string())
}

/// Agents dropped from the roster (ledger.py OR_DROPPED). Their names still
/// resolve through [`agent_name`] so past weeks stay readable, but the profile
/// export, its routing and the brief's Profiles slide leave them out (T635).
pub const RETIRED: &[&str] = &["Nemotron-OR", "NemotronVL-OR"];

/// Whether `name` (any alias, any case) is on the `retired` roster.
pub fn is_retired(name: &str, retired: &[&str]) -> bool {
    let a = agent_name(name);
    retired.iter().any(|r| agent_name(r) == a)
}

/// ledger.py `read` over ROOT/records/*.jsonl in path order, then the runs in
/// Aeon's own event log and the plan readings only records.db holds. None when neither store can be read.
pub fn read_records(root: &Path) -> Option<Vec<Value>> {
    let Ok(dir) = fs::read_dir(crate::store::ledger_dir(root)) else {
        let mut out = Vec::new();
        crate::ledger::own::merge(&mut out, root);
        crate::ledger::newest::merge(&mut out, root);
        return (!out.is_empty()).then_some(out);
    };
    let mut paths: Vec<_> = dir
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        let Ok(text) = crate::bounded::read_text(&p, crate::bounded::JSONL_MAX) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(Value::Object(mut r)) = serde_json::from_str::<Value>(line) {
                if let Some(Value::String(a)) = r.get("agent") {
                    let a = agent_name(a);
                    r.insert("agent".into(), Value::String(a));
                }
                out.push(Value::Object(r));
            }
        }
    }
    crate::ledger::own::merge(&mut out, root);
    crate::ledger::newest::merge(&mut out, root);
    Some(out)
}

/// brief.py `_when`: ISO time of `ts` (naive = UTC); None otherwise.
pub fn when(r: &Value) -> Option<Time> {
    parse_time(r.get("ts")?.as_str()?)
}

/// Python `datetime.fromisoformat(s.replace('Z', '+00:00'))`, naive = UTC.
pub fn parse_time(s: &str) -> Option<Time> {
    let s = s.replace('Z', "+00:00");
    if let Ok(t) = DateTime::parse_from_rfc3339(&s) {
        return Some(t.with_timezone(&Utc));
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(t) = NaiveDateTime::parse_from_str(&s, f) {
            return Some(t.and_utc());
        }
    }
    NaiveDate::parse_from_str(&s, "%Y-%m-%d")
        .ok()
        .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc())
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}
fn s<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    r.get(k)?.as_str()
}

const BLOCKED_MARKS: &[&str] = &[
    "429 on every call",
    "no endpoints",
    "privacy-policy 404",
    "privacy setting",
    "provider blocked",
];

/// brief.py `blocked_runs`.
fn blocked_runs(records: &[Value]) -> HashSet<String> {
    let mut out = HashSet::new();
    for r in records {
        let Some(rid) = s(r, "run_id").filter(|x| !x.is_empty()) else {
            continue;
        };
        let ev = s(r, "event");
        if ev == Some("end") && num(r.get("exit")) == Some(4.0) {
            out.insert(rid.to_string());
        }
        if ev == Some("verdict") {
            let hit = r
                .get("reasons")
                .and_then(Value::as_array)
                .is_some_and(|xs| {
                    xs.iter().any(|x| {
                        let t = match x {
                            Value::String(t) => t.to_lowercase(),
                            other => other.to_string().to_lowercase(),
                        };
                        BLOCKED_MARKS.iter().any(|m| t.contains(m))
                    })
                });
            if hit {
                out.insert(rid.to_string());
            }
        }
    }
    out
}

/// A1-WATCHDOG: runs that ended with exit 0 inside the week before `until`
/// and still have no verdict or outcome two hours or more after their end
/// (the watchdog's finished-unreviewed state), oldest first.
pub fn unreviewed(records: &[Value], until: Time) -> Vec<Value> {
    let since = until - Duration::hours(WEEK_HOURS);
    let reviewed: HashSet<&str> = records
        .iter()
        .filter(|r| matches!(s(r, "event"), Some("verdict" | "outcome")))
        .filter_map(|r| s(r, "run_id"))
        .collect();
    let mut out: Vec<Value> = records
        .iter()
        .filter(|r| s(r, "event") == Some("end"))
        .filter_map(|r| {
            let rid = s(r, "run_id").filter(|x| !x.is_empty())?;
            let t = when(r).filter(|t| since <= *t && *t < until)?;
            let age = u64::try_from((until - t).num_milliseconds()).ok()?;
            let exit = num(r.get("exit")).map(|v| v as i64);
            let state = crate::run::watchdog::State::ended(exit, reviewed.contains(rid), age);
            (state == crate::run::watchdog::State::FinishedUnreviewed).then(|| {
                json!({"ts": r["ts"], "agent": r["agent"], "task": r["task"], "run_id": rid,
                       "hours": (until - t).num_minutes() / 60})
            })
        })
        .collect();
    out.sort_by_cached_key(when);
    let mut seen = HashSet::new();
    out.retain(|r| seen.insert(r["run_id"].clone()));
    out
}

#[derive(Default)]
struct Tally {
    landed: u64,
    failed: u64,
    scores: Vec<u64>,
    usd: Option<f64>,
    agent_s: f64,
    blocked: u64,
}

impl Tally {
    fn rating(&self) -> Option<f64> {
        (!self.scores.is_empty())
            .then(|| self.scores.iter().sum::<u64>() as f64 / self.scores.len() as f64)
    }
    fn to_json(&self, blocked: bool) -> Value {
        let mut m = Map::new();
        m.insert("landed".into(), json!(self.landed));
        m.insert("failed".into(), json!(self.failed));
        m.insert("scores".into(), json!(self.scores));
        m.insert("rating".into(), json!(self.rating()));
        m.insert("usd".into(), json!(self.usd));
        m.insert("agent_s".into(), json!(self.agent_s));
        if blocked {
            m.insert("blocked".into(), json!(self.blocked));
        }
        Value::Object(m)
    }
}

fn score(v: &str) -> Option<u64> {
    match v {
        "done" => Some(10),
        "partial" => Some(5),
        "not_done" => Some(0),
        _ => None,
    }
}

/// brief.py `ledger_window` for since <= ts < until: landed, failed, scores,
/// rating, usd, agent_s, balance and `agents` (the same per agent, plus blocked).
pub fn window(records: &[Value], since: Time, until: Time) -> Value {
    let mut f = Tally::default();
    let mut balance: Option<(Time, Value)> = None;
    let mut agent_of: BTreeMap<String, Value> = BTreeMap::new();
    for r in records {
        if let (Some(rid), Some(a)) = (s(r, "run_id").filter(|x| !x.is_empty()), r.get("agent"))
            && truthy(a)
        {
            agent_of.insert(rid.to_string(), a.clone());
        }
    }
    let blocked = blocked_runs(records);
    let mut per: BTreeMap<String, Tally> = BTreeMap::new();
    let key = |r: &Value| -> String {
        let a = r
            .get("agent")
            .filter(|a| truthy(a))
            .or_else(|| s(r, "run_id").and_then(|id| agent_of.get(id)));
        match a {
            Some(Value::String(a)) => {
                let n = agent_name(a);
                if n.is_empty() { "?".into() } else { n }
            }
            Some(other) => other.to_string(),
            None => "?".into(),
        }
    };
    for r in records {
        if s(r, "event") == Some("balance")
            && r["usd_remaining"].is_number()
            && s(r, "agent").is_none_or(|name| metered(&agent_name(name)))
            && let Some(t) = when(r).filter(|t| *t < until)
            && balance.as_ref().is_none_or(|(b, _)| t >= *b)
        {
            balance = Some((t, json!(r["usd_remaining"].as_f64().unwrap().max(0.))));
        }
    }
    let mut blocked_seen = HashSet::new();
    for r in records {
        let Some(t) = when(r) else { continue };
        if !(since <= t && t < until) {
            continue;
        }
        let ev = s(r, "event");
        match ev {
            Some("outcome") => {
                let res = s(r, "result");
                let a = per.entry(key(r)).or_default();
                for d in [&mut f, a] {
                    d.landed += (res == Some("landed")) as u64;
                    d.failed += matches!(res, Some("failed" | "dropped")) as u64;
                }
            }
            Some("task-end") => {
                let res = s(r, "result");
                let a = per.entry(key(r)).or_default();
                for d in [&mut f, a] {
                    d.landed += matches!(res, Some("done" | "landed")) as u64;
                    d.failed += (res == Some("failed")) as u64;
                }
            }
            Some("verdict") if s(r, "run_id").is_some_and(|id| blocked.contains(id)) => {
                let id = s(r, "run_id").unwrap().to_string();
                if blocked_seen.insert(id) {
                    per.entry(key(r)).or_default().blocked += 1;
                }
            }
            Some("verdict") => {
                let a = per.entry(key(r)).or_default();
                let sc = s(r, "verdict").and_then(score);
                for d in [&mut f, a] {
                    d.failed += (s(r, "outcome") == Some("failed")) as u64;
                    if let Some(x) = sc {
                        d.scores.push(x);
                    }
                }
            }
            _ => {}
        }
        if matches!(ev, Some("end" | "task-end")) {
            let wall = r.get("wall_s").filter(|v| !v.is_null());
            let mut secs = num(wall.or(r.get("duration_s")));
            if num(r.get("exit")) == Some(-1.0) {
                secs = None; // closed by a sweep after it died: not work
            }
            if let Some(x) = secs.filter(|x| *x > 0.0) {
                f.agent_s += x;
                if ev == Some("end") || s(r, "role") == Some("code") {
                    per.entry(key(r)).or_default().agent_s += x;
                }
            }
        }
        if let Some(c) = num(r.get("cost_usd")) {
            let a = per.entry(key(r)).or_default();
            for d in [&mut f, a] {
                d.usd = Some(d.usd.unwrap_or(0.0) + c);
            }
        }
    }
    let mut out = f.to_json(false);
    out["agents"] = Value::Object(
        per.iter()
            .map(|(k, v)| (k.clone(), v.to_json(true)))
            .collect(),
    );
    out["balance"] = balance.map_or(Value::Null, |(_, v)| v);
    out
}

/// Python truthiness for a JSON value.
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// brief.py `ledger_figures`: market L/10¢, $ and tokens per line, and per
/// agent (landings, usd, lines, usd_per_line, l_per_10c, value) at landing.
pub fn ledger_figures(rep: &Value) -> Option<Value> {
    let m = rep.get("market").filter(|m| m.is_object())?;
    let rows = rep.get("agents").and_then(Value::as_array)?;
    let fin = |v: Option<&Value>| num(v).filter(|x| x.is_finite());
    let mut agents = Map::new();
    for row in rows {
        let Some(name) = row.get("agent").and_then(Value::as_str) else {
            continue;
        };
        let d0 = row
            .get("days")
            .and_then(|d| d.get("0"))
            .filter(|d| d.is_object());
        let lines = fin(d0.and_then(|d| d.get("lines")));
        let usd = fin(row.get("usd"));
        let per_line = match (usd, lines) {
            (Some(u), Some(l)) if l != 0.0 => Some(u / l),
            _ => None,
        };
        agents.insert(
            agent_name(name),
            json!({"landings": row.get("landings").cloned().unwrap_or(Value::Null),
                   "usd": usd, "lines": lines, "usd_per_line": per_line,
                   "l_per_10c": fin(d0.and_then(|d| d.get("l_per_10c"))),
                   "value": fin(d0.and_then(|d| d.get("value")))}),
        );
    }
    let tpl = m
        .get("tokens_per_line")
        .filter(|t| t.as_object().is_some_and(|o| !o.is_empty()))
        .map(|t| {
            json!({"in": fin(t.get("in")), "out": fin(t.get("out")),
               "runs": t.get("runs").cloned().unwrap_or(Value::Null)})
        });
    Some(json!({"market_l_per_10c": fin(m.get("l_per_10c")),
                "market_per_line": fin(m.get("market_per_line")),
                "tokens_per_line": tpl, "agents": agents}))
}

/// ledger.py `readings` (task-end records with pacing pct and t), the last per
/// agent with since <= ts < until.
pub fn pacing(records: &[Value], since: Time, until: Time) -> Map<String, Value> {
    let mut out = Map::new();
    for r in records {
        if s(r, "event") != Some("task-end") {
            continue;
        }
        let Some(pc) = r.get("pacing").and_then(Value::as_object) else {
            continue;
        };
        if pc.get("pct").is_none_or(Value::is_null) || pc.get("t").is_none_or(Value::is_null) {
            continue;
        }
        if !when(r).is_some_and(|t| since <= t && t < until) {
            continue;
        }
        let agent = r.get("agent").cloned().unwrap_or(Value::Null);
        let mut row = Map::new();
        row.insert("agent".into(), agent.clone());
        row.insert("ts".into(), r.get("ts").cloned().unwrap_or(Value::Null));
        row.extend(pc.clone());
        let k = match agent {
            Value::String(a) => a,
            Value::Null => "null".into(),
            other => other.to_string(),
        };
        out.insert(k, Value::Object(row));
    }
    out
}

// Replay the same stages and corrections as live mode, cutting off future
// observations before they can overwrite the historical state.
fn usage_rows(records: &[Value], since: Time, until: Time) -> Map<String, Value> {
    let mut replay = crate::ledger::Replay::default();
    for (i, record) in records.iter().enumerate() {
        let Some(fields) = record.as_object() else {
            continue;
        };
        if when(record).is_some_and(|t| t >= until) {
            continue;
        }
        let mut fields = fields.clone();
        // Legacy task ends are independent measurements with no join key.
        if record["event"] == "task-end" && record["run_id"].is_null() {
            fields.insert("run_id".into(), json!(format!("legacy:{i}")));
        }
        replay.accept(fields);
    }
    let mut out = pacing(records, since, until);
    out.retain(|a, _| !metered(a) && !is_retired(a, RETIRED));
    for (name, usage) in usage::rows(&replay.finish(), until) {
        let row = out.entry(&name).or_insert_with(|| json!({"agent":name}));
        if let Value::Object(fields) = json!(&usage) {
            row.as_object_mut().unwrap().extend(fields);
        }
        // The report has no second line: a failed probe is said right here.
        let failed = usage.probe_failed_at.as_ref();
        row["balance"] = json!(match failed.and_then(|_| usage.note(until)) {
            Some(note) => format!("{} ({note})", usage.balance()),
            None => usage.balance(),
        });
        if metered(&name) {
            row["daily"] = json!(usage.daily());
            row["eta"] = json!(usage.eta.as_deref().unwrap_or("unknown"));
        }
        for (label, model) in usage.models {
            row["models"][&label]["daily"] = json!(model.daily());
            row["models"][&label]["spend"] = json!(model.spend());
        }
    }
    out
}

/// brief.py `parse_notes`: (headline, the "Needs you" items).
pub fn parse_notes(text: &str) -> (String, BTreeMap<String, Vec<String>>) {
    let (mut title, mut headline) = (false, String::new());
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.starts_with("# ") && !title {
            title = !line[2..].trim().is_empty();
        } else if line.to_lowercase().starts_with("headline:") {
            headline = line.split_once(':').map_or("", |x| x.1).trim().to_string();
        } else if let Some(h) = line.strip_prefix("## ") {
            let h = h.trim().to_string();
            sections.insert(h.clone(), Vec::new());
            cur = Some(h);
        } else if let Some(c) = &cur {
            let items = sections.get_mut(c).unwrap();
            if let Some(item) = list_item(line) {
                items.push(item.trim().to_string());
            } else if !line.trim().is_empty()
                && let Some(last) = items.last_mut()
            {
                last.push(' ');
                last.push_str(line.trim());
            }
        }
    }
    (headline, sections)
}

/// `^\s*(?:[-*]|\d+[.)])\s+(.*)$` -> the item text.
fn list_item(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = if let Some(r) = t.strip_prefix(['-', '*']) {
        r
    } else {
        let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 {
            return None;
        }
        t[digits..].strip_prefix(['.', ')'])?
    };
    let body = rest.trim_start();
    (body.len() < rest.len()).then_some(body)
}

/// brief.py `split_row` padded to three cells: code, repo, item.
pub fn needs_you(items: &[String]) -> Vec<[String; 3]> {
    items
        .iter()
        .map(|x| {
            let mut c = x.splitn(3, '|').map(|p| p.trim().to_string());
            [
                c.next().unwrap_or_default(),
                c.next().unwrap_or_default(),
                c.next().unwrap_or_default(),
            ]
        })
        .collect()
}

fn stale(v: &mut Value, fresh: bool, until: Time, missing: &str) {
    v["stale_since"] = if fresh {
        Value::Null
    } else {
        json!(iso(until))
    };
    if !fresh {
        v["missing"] = json!(missing);
    }
}

fn iso(t: Time) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn summary(w: &Value, since: Time, until: Time) -> Value {
    json!({"since": iso(since), "until": iso(until),
           "tasks_landed": w["landed"], "tasks_failed": w["failed"],
           "rating": w["rating"], "rating_scale": "0-10",
           "rating_count": w["scores"].as_array().map_or(0, Vec::len),
           "usd": w["usd"], "agent_s": w["agent_s"], "balance_usd": w["balance"]})
}

/// Names that are no agent: a ledger record whose run has no agent anywhere
/// (brief.py files it under "?"), and the ledger report's old "(unknown)".
pub fn unattributed_name(a: &str) -> bool {
    a.is_empty() || a == "?" || a == "(unknown)"
}

/// The by_agent rows for one window (`w` = [`window`] over since..until,
/// `g` = its git figures): runs = `end` records of the agent, the run's agent
/// taken from any record of the same run_id (its start or dispatch) when the
/// record has none. Records of runs with no agent anywhere are never a row:
/// they are counted under `unattributed` (T616).
fn agent_rows(
    records: &[Value],
    w: &Value,
    g: &Value,
    have_git: bool,
    fig_agents: Option<&Map<String, Value>>,
    since: Time,
    until: Time,
) -> Value {
    let mut runs: BTreeMap<String, u64> = BTreeMap::new();
    let agent_of: BTreeMap<&str, &str> = records
        .iter()
        .filter_map(|r| Some((s(r, "run_id")?, s(r, "agent").filter(|a| !a.is_empty())?)))
        .collect();
    for r in records {
        if s(r, "event") == Some("end") && when(r).is_some_and(|t| since <= t && t < until) {
            let a = s(r, "agent")
                .filter(|a| !a.is_empty())
                .or_else(|| s(r, "run_id").and_then(|id| agent_of.get(id).copied()))
                .map_or("?".into(), agent_name);
            *runs.entry(a).or_default() += 1;
        }
    }
    let names: BTreeSet<String> = w["agents"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .chain(runs.keys().cloned())
        .chain(fig_agents.into_iter().flat_map(|m| m.keys().cloned()))
        .chain(
            g["git_agents"]
                .as_object()
                .filter(|_| have_git)
                .into_iter()
                .flat_map(|m| m.keys().cloned()),
        )
        .collect();
    let mut un = json!({"runs": 0, "landed": 0, "failed": 0, "blocked": 0, "usd": null,
                        "agent_s": 0.0, "landings": 0});
    let mut rows = Vec::new();
    for a in &names {
        let t = &w["agents"][a];
        let n = |k: &str| t[k].as_u64().unwrap_or(0);
        if unattributed_name(a) {
            for k in ["landed", "failed", "blocked"] {
                un[k] = json!(un[k].as_u64().unwrap_or(0) + n(k));
            }
            un["runs"] =
                json!(un["runs"].as_u64().unwrap_or(0) + runs.get(a).copied().unwrap_or(0));
            un["agent_s"] =
                json!(un["agent_s"].as_f64().unwrap_or(0.0) + t["agent_s"].as_f64().unwrap_or(0.0));
            if let Some(u) = t["usd"].as_f64() {
                un["usd"] = json!(un["usd"].as_f64().unwrap_or(0.0) + u);
            }
            if let Some(l) = fig_agents.and_then(|m| m.get(a)) {
                un["landings"] = json!(
                    un["landings"].as_u64().unwrap_or(0) + l["landings"].as_u64().unwrap_or(0)
                );
            }
            continue;
        }
        let l = fig_agents.and_then(|m| m.get(a));
        let gr = g["git_agents"].get(a).filter(|_| have_git);
        let gi = |i: usize| gr.map_or(Value::Null, |g| g[i].clone());
        rows.push(json!({"commits": gi(0), "lines_added": gi(1), "lines_removed": gi(2),
               "coded_lines": if have_git { g["coded_lines"].get(a).cloned().unwrap_or(json!(0)) } else { Value::Null },
               "agent": a, "runs": runs.get(a).copied().unwrap_or(0),
               "landed": n("landed"), "failed": n("failed"), "blocked": n("blocked"),
               "rating": t["rating"], "usd": t["usd"],
               "agent_s": t["agent_s"].as_f64().unwrap_or(0.0),
               "lines": l.map_or(Value::Null, |l| l["lines"].clone()),
               "ledger_usd": l.map_or(Value::Null, |l| l["usd"].clone()),
               "usd_per_line": l.map_or(Value::Null, |l| l["usd_per_line"].clone()),
               "l_per_10c": l.map_or(Value::Null, |l| l["l_per_10c"].clone()),
               "value": l.map_or(Value::Null, |l| l["value"].clone())}));
    }
    json!({"since": iso(since), "until": iso(until), "rows": rows, "unattributed": un})
}

/// The hourly document for the hour ending at `until`, git read from
/// [`super::gitlines::line_repos`].
pub fn document(root: &Path, until: Time) -> Value {
    document_with(root, until, &super::gitlines::line_repos(root))
}

/// [`document`] over the given git repos (none: the git figures are stale).
pub fn document_with(root: &Path, until: Time, repos: &[std::path::PathBuf]) -> Value {
    let records = read_records(root);
    let have = records.is_some();
    let records = records.unwrap_or_default();
    let day_since = until - Duration::hours(24);
    let week_since = until - Duration::hours(WEEK_HOURS);
    let day = window(&records, day_since, until);
    let week = window(&records, week_since, until);

    let notes = crate::bounded::read_text(
        &crate::store::reports(root).join("notes.md"),
        crate::bounded::STATE_MAX,
    )
    .ok()
    .map(|t| parse_notes(&t));
    let ledger = crate::ledger::report::report(root).ok();
    let figures = ledger.as_ref().and_then(ledger_figures);

    let have_git = !repos.is_empty();
    let git_day = super::gitlines::window(root, repos, day_since, until);
    let git_week = super::gitlines::window(root, repos, week_since, until);
    let day_coded = super::gitlines::daily_coded(crate::brief::pacific(until), repos, 14);
    let mut cover = summary(&day, day_since, until);
    let mut flags: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "flag")
        .cloned()
        .collect();
    for (_, text) in crate::run::policy::flag_sources(root).unwrap_or_default() {
        flags.extend(
            text.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|r| r["event"] == "flag"),
        );
    }
    flags.retain(|r| {
        r["flag"].is_string()
            && r["run_id"].is_string()
            && when(r).is_some_and(|t| day_since <= t && t < until)
    });
    flags.sort_by_cached_key(when);
    let mut seen = HashSet::new();
    flags.retain(|r| seen.insert((r["run_id"].clone(), r["flag"].clone())));
    cover["flags"] = Value::Array(flags);
    cover["unreviewed"] = Value::Array(unreviewed(&records, until));
    let lines_of = |g: &Value| {
        json!({"commits": g["commits"], "lines_added": g["added"],
                                      "lines_removed": g["removed"]})
    };
    for (k, v) in lines_of(&git_day).as_object().unwrap() {
        cover[k] = if have_git { v.clone() } else { Value::Null };
    }
    cover["date"] = json!(crate::brief::pacific(until).to_string());
    cover["hour"] = json!(iso(until));
    cover["headline"] = notes.as_ref().map_or(Value::Null, |n| json!(n.0));
    stale(&mut cover, have, until, "records/*.jsonl");
    let mut weekly = summary(&week, week_since, until);
    for (k, v) in lines_of(&git_week).as_object().unwrap() {
        weekly[k] = if have_git { v.clone() } else { Value::Null };
    }
    stale(&mut weekly, have, until, "records/*.jsonl");

    let fig_agents = figures.as_ref().and_then(|f| f["agents"].as_object());
    let mut by_agent = agent_rows(
        &records, &day, &git_day, have_git, fig_agents, day_since, until,
    );
    by_agent["window"] = json!("24h");
    stale(&mut by_agent, have, until, "records/*.jsonl");
    let mut by_agent_7d = agent_rows(
        &records, &week, &git_week, have_git, fig_agents, week_since, until,
    );
    by_agent_7d["window"] = json!("7d");
    stale(&mut by_agent_7d, have, until, "records/*.jsonl");

    let mut value = match &figures {
        Some(f) => json!({"market_l_per_10c": f["market_l_per_10c"],
                          "market_per_line": f["market_per_line"],
                          "tokens_per_line": f["tokens_per_line"]}),
        None => json!({"market_l_per_10c": null, "market_per_line": null, "tokens_per_line": null}),
    };
    let coded: BTreeMap<String, u64> = git_day["coded_lines"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0)))
                .collect()
        })
        .unwrap_or_default();
    let committed = super::value::facts(
        root,
        &records,
        day_since,
        until,
        day["landed"].as_u64().unwrap_or(0),
        &coded,
        &day_coded,
        figures.as_ref(),
    );
    value["committed"] = committed;
    let missing: Vec<&str> = [
        (figures.is_none(), "records.db"),
        (!have_git, "git repos"),
        (
            !crate::store::config(root, "plans.md").is_file(),
            "config/plans.md",
        ),
        (
            !crate::store::market_prices(root).is_file(),
            "market/prices.json",
        ),
    ]
    .into_iter()
    .filter_map(|(gone, what)| gone.then_some(what))
    .collect();
    stale(&mut value, missing.is_empty(), until, &missing.join(", "));

    let agents = usage_rows(&records, week_since, until);
    for section in [&mut by_agent, &mut by_agent_7d] {
        if let Some(rows) = section["rows"].as_array_mut() {
            rows.retain(|row| row["agent"] != "OpenRouter");
            for row in rows {
                if let Some(name) = s(row, "agent").filter(|a| metered(a))
                    && let Some(stats) = agents.get(name)
                {
                    for key in ["balance_usd", "usd_per_day", "eta", "pace"] {
                        row[key] = stats[key].clone();
                    }
                    if let Some(at) = stats.get("probe_failed_at") {
                        row["probe_failed_at"] = at.clone();
                    }
                }
            }
        }
    }
    let mut pace = json!({"since": iso(week_since), "until": iso(until),
                          "agents": agents,
                          "chart": super::pace::chart(&records, until)});
    stale(&mut pace, have, until, "records/*.jsonl");

    let mut ledger_sec = json!({"figures": figures, "report": ledger});
    stale(&mut ledger_sec, ledger.is_some(), until, "records.db");

    let mut git = json!({"last_24h": git_day, "last_7d": git_week, "source_paths_only": true,
        "day_coded": day_coded.iter().map(|((d, a), n)| json!([d.to_string(), a, n])).collect::<Vec<_>>(),
        "repos": repos.iter().map(|r| r.display().to_string()).collect::<Vec<_>>()});
    stale(&mut git, have_git, until, "git repos");

    let items: Vec<Value> = notes
        .as_ref()
        .and_then(|n| n.1.get("Needs you"))
        .map(|v| needs_you(v))
        .unwrap_or_default()
        .into_iter()
        .map(|[code, repo, item]| json!({"code": code, "repo": repo, "item": item}))
        .collect();
    let mut needs = json!({"items": items});
    stale(&mut needs, notes.is_some(), until, "reports/notes.md");

    json!({
        "schema_version": SCHEMA_VERSION,
        "report": "hourly",
        "generated_for": iso(until),
        "cover": cover,
        "weekly": weekly,
        "by_agent": by_agent,
        "by_agent_7d": by_agent_7d,
        "value": value,
        "pacing": pace,
        "git": git,
        "ledger": ledger_sec,
        "needs_you": needs,
        "prompt_levels": crate::prompt::pid::levels(root),
        "not_ported": [],
    })
}

#[cfg(test)]
mod html_tests {
    use super::*;

    #[test]
    fn hourly_html_renders_figures_and_escapes_notes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly");
        let mut d = document_with(&root, parse_time("2026-12-17T18:00:00Z").unwrap(), &[]);
        d["needs_you"]["items"] = json!([{"code":"A","repo":"x","item":"<script>&"}]);
        d["cover"]["rating"] = Value::Null;
        d["cover"]["rating_count"] = json!(0);
        d["cover"]["balance_usd"] = json!("-");
        d["ledger"] = json!({"stale_since":null, "figures":{
            "market_per_line":0.0123, "agents":{"A&B":{"landings":17}}
        }});
        d["value"] = json!({"stale_since":null, "committed":{"budget":42}});
        let h = Hourly.html(&d).unwrap();
        assert!(h.starts_with("<!DOCTYPE html>"));
        assert!(h.contains("&lt;script&gt;&amp;") && !h.contains("<script"));
        assert!(h.contains("Codex") && h.contains("2026-12-17T18:00:00Z"));
        assert!(h.contains("not available (no scored verdicts)"));
        assert!(h.contains("not available (no balance reading)"));
        assert!(h.contains("<td>A&amp;B</td><td>17</td>"));
        assert!(h.contains("<dt>budget</dt><dd>42</dd>"));
        assert!(!h.contains("stale_since"));
        assert!(!h.contains(">-<"));
        assert_eq!(h.matches("<section ").count(), 7);
    }

    #[test]
    fn metered_report_uses_deposit_history_and_escapes_model_labels() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly");
        let d = document_with(&root, parse_time("2026-12-17T18:00:00Z").unwrap(), &[]);
        let row = &d["pacing"]["agents"]["DeepSeek-OR"];
        assert_eq!(row["balance_usd"], 38.25);
        assert_eq!(row["daily"], "$0.17/day");
        assert_eq!(row["eta"], "ETA Tue 29 Dec");
        assert_eq!(row["pace"], "behind");
        assert!(!d["pacing"].to_string().contains("OpenRouter"));
        assert!(
            d["by_agent_7d"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["agent"] == "DeepSeek-OR" && r["balance_usd"] == 38.25)
        );
        let html = Hourly.html(&d).unwrap();
        assert!(
            html.contains("$38.25")
                && html.contains("$0.17/day")
                && html.contains("ETA Tue 29 Dec")
        );
        assert!(html.contains("gpt-6.3-astra·?"));
        // Pay as you go: no pace, neither for the agent nor for its models.
        let mut table = String::new();
        let mut row = row.clone();
        row["models"] = json!({"m·high": {"pace": "ahead", "daily": "$1.00/day"}});
        let plan = json!({"balance": "60%", "pace": "behind"});
        usage_table(&mut table, &json!({"Codex": plan, "DeepSeek-OR": row}));
        assert!(table.contains("<td>60%</td><td>behind</td>"), "{table}");
        assert!(table.contains("<td>$38.25</td><td>–</td><td>$0.17/day</td>"));
        assert!(table.contains("m·high</td><td>–</td><td>–</td><td>$1.00/day</td>"));
        assert!(html.contains("<dt>balance_usd</dt><dd>$38.25</dd>"));
        let now = parse_time("2026-12-17T12:00:00Z").unwrap();
        let agents = usage_rows(
            &[
                json!({"event":"balance","ts":"2026-12-14T00:00:00Z","usd_remaining":51,"note":"deposit"}),
                json!({"event":"end","agent":"GLM-OR","model":"<model>","effort":"high","cost_usd":7,"run_id":"c","ts":"2026-12-17T10:00:00Z"}),
                json!({"event":"balance","agent":"GLM-OR","usd_remaining":44,"ts":"2026-12-17T11:00:00Z"}),
            ],
            now - Duration::weeks(1),
            now,
        );
        assert_eq!(
            agents["GLM-OR"]["models"]["<model>·high"]["usd_per_day"],
            2.
        );
        let mut html = String::new();
        usage_table(&mut html, &Value::Object(agents));
        assert!(html.contains("&lt;model&gt;·high") && html.contains("ETA Fri 8 Jan"));
        // A figure with a later failed probe never reads as a fresh one.
        let agents = usage_rows(
            &[
                json!({"event":"probe","agent":"Grok","window":"weekly","used_pct":3,"resets_at":"2026-12-21T00:00:00Z","ts":"2026-12-17T10:00:00Z"}),
                json!({"event":"probe","agent":"Grok","window":"weekly","failed":"refused","ts":"2026-12-17T11:00:00Z"}),
            ],
            now - Duration::weeks(1),
            now,
        );
        let grok = &agents["Grok"];
        assert_eq!(grok["balance"], "97% (read 2h ago, probe failed)");
        assert_eq!(grok["probe_failed_at"], "2026-12-17T11:00:00+00:00");
        // The rows per agent carry the mark as well.
        let root = std::env::temp_dir().join(format!("aeon-hourly-mark-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
        let records = [
            json!({"event":"balance","agent":"OpenRouter","ts":"2026-12-14T00:00:00Z","usd_remaining":51,"note":"opening"}),
            json!({"event":"end","agent":"GLM-OR","cost_usd":7,"run_id":"c","ts":"2026-12-17T10:00:00Z"}),
            json!({"event":"probe","agent":"OpenRouter","window":"weekly","failed":"refused","ts":"2026-12-17T11:00:00Z"}),
        ];
        let text: String = records.iter().map(|r| format!("{r}\n")).collect();
        fs::write(crate::store::records_file(&root), text).unwrap();
        let d = document_with(&root, now, &[]);
        fs::remove_dir_all(&root).unwrap();
        let rows = d["by_agent_7d"]["rows"].as_array().unwrap();
        let glm = rows.iter().find(|r| r["agent"] == "GLM-OR").unwrap();
        assert_eq!(glm["balance_usd"], 51.);
        assert_eq!(glm["probe_failed_at"], "2026-12-17T11:00:00+00:00");
    }

    #[test]
    fn hourly_html_marks_every_stale_section() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly/absent");
        let d = document_with(&root, parse_time("2026-12-17T18:00:00Z").unwrap(), &[]);
        let h = Hourly.html(&d).unwrap();
        for key in [
            "cover",
            "weekly",
            "by_agent",
            "value",
            "pacing",
            "ledger",
            "needs_you",
        ] {
            let start = format!("<section id=\"{key}\">");
            let section = h
                .split_once(&start)
                .unwrap()
                .1
                .split_once("</section>")
                .unwrap()
                .0;
            assert!(section.contains("stale_since: 2026-12-17T18:00:00Z"));
            assert!(section.contains("not available"));
            assert!(section.contains(d[key]["missing"].as_str().unwrap()));
        }
    }
}
