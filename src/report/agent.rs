// SPDX-License-Identifier: BSD-3-Clause
//! The `agent` report: one agent's week (UTC) through DAY
//! and DAY alone, with each run's verdict, outcome, landed lines and cost, the
//! totals, and the work layer (roles, strongest and weakest
//! skills, failure modes) from [`crate::profile::build`].
//!
//! The agent rides in the report name: `aeon report agent --agent NAME`
//! parses to the name `agent@NAME` (also the MCP `report` tool's name), so the
//! built files go to reports/agent@NAME/.

use super::Report;
use super::hourly::{read_records, when};
use super::page::{cell, esc, head, table};
use super::records::charges;
use crate::clock::end_of_day;
use crate::history::ratio;
use crate::names::agent_name;
use crate::strike::{Left, Strikes};
use chrono::NaiveDate;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const SCHEMA_VERSION: u64 = 1;
pub const PREFIX: &str = "agent@";

/// The report for AGENT; None is the registry entry, which needs an agent.
pub struct AgentReport(pub Option<String>);

impl Report for AgentReport {
    fn name(&self) -> &'static str {
        "agent"
    }
    fn about(&self) -> &'static str {
        "one agent (--agent NAME): day and week-to-date runs, landed rate, rework, stalls, cost and profile"
    }
    fn data(&self, root: &Path, day: Option<NaiveDate>) -> Result<Value, String> {
        let who = self
            .0
            .as_deref()
            .ok_or("report agent needs --agent NAME (or the name agent@NAME)")?;
        let day = day.unwrap_or_else(crate::clock::today);
        document(root, who, day)
    }
    fn needs_args(&self) -> bool {
        self.0.is_none()
    }
    fn html(&self, data: &Value) -> Option<String> {
        Some(html(data))
    }
}

/// Every agent named in ROOT's ledger, by its current name.
pub fn agents(records: &[Value]) -> BTreeSet<String> {
    records
        .iter()
        .filter_map(|r| r.get("agent")?.as_str())
        .map(agent_name)
        .filter(|a| !a.is_empty())
        .collect()
}

/// WHO's current name when the ledger under ROOT knows it, else the error
/// naming the agents it does know.
pub fn resolve(root: &Path, who: &str) -> Result<String, String> {
    let known = agents(&read_records(root)?.unwrap_or_default());
    let name = agent_name(who);
    if known.contains(&name) {
        return Ok(name);
    }
    let list: Vec<_> = known.into_iter().collect();
    Err(format!(
        "no agent {who} in {} (agents: {})",
        crate::ledger::source::place(root),
        if list.is_empty() {
            "none".into()
        } else {
            list.join(", ")
        }
    ))
}

// Match profile's failure signals, but count them within the report window.
fn stall_signal(reason: &str) -> bool {
    let text = reason.to_ascii_lowercase().replace(['_', '-'], " ");
    text.contains("no progress")
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                matches!(
                    word,
                    "quiet" | "stall" | "stalls" | "stalled" | "timeout" | "rm9"
                )
            })
}

fn stalled(event: &Value) -> bool {
    [
        "reason",
        "reasons",
        "signature",
        "remedy",
        "remedy_signature",
        "remedies",
    ]
    .iter()
    .any(|key| match &event[*key] {
        Value::String(s) => stall_signal(s),
        Value::Array(items) => items.iter().filter_map(Value::as_str).any(stall_signal),
        _ => false,
    })
}

fn totals(rows: &[Value], left: &Left) -> Value {
    let (mut landed, mut failed) = (0u64, 0u64);
    let (mut rework, mut stalls) = (0u64, 0u64);
    let (mut lines, mut usd) = (None::<f64>, None::<f64>);
    let mut verdicts: BTreeMap<String, u64> = BTreeMap::new();
    for r in rows {
        rework = rework.saturating_add(r["rework_rounds"].as_u64().unwrap_or_default());
        stalls += u64::from(r["stalled"] == true);
        match r["outcome"].as_str() {
            Some("landed") => landed += 1,
            Some("failed" | "dropped") => failed += 1,
            _ => {}
        }
        if let Some(v) = r["verdict"].as_str() {
            *verdicts.entry(v.into()).or_default() += 1;
        }
        if let Some(l) = r["lines"].as_f64() {
            lines = Some(lines.unwrap_or(0.0) + l);
        }
        if let Some(c) = r["usd"].as_f64() {
            usd = Some(usd.unwrap_or(0.0) + c);
        }
    }
    let mut doc = json!({
        "runs": rows.len(), "landed": landed, "failed": failed,
        "landed_rate": ratio(Some(landed as f64), rows.len() as f64),
        "rework_rounds": rework, "stalls": stalls,
        "verdicts": verdicts, "lines": lines, "usd": usd,
        "usd_per_task": ratio(usd, landed as f64),
        "usd_per_line": ratio(usd, lines.unwrap_or(0.0)),
    });
    left.note(&mut doc);
    if rows.is_empty() && left.n > 0 {
        doc["note"] = json!("not measured");
    }
    doc
}

/// Group by the UTC date of the start (first observed event for a missing start).
/// Keep later evidence for that run through the end of DAY.
pub fn document(root: &Path, who: &str, day: NaiveDate) -> Result<Value, String> {
    let who = resolve(root, who)?;
    let monday = super::weekly::monday(day);
    let until = end_of_day(day);
    let records = Strikes::load(root)?.keep(read_records(root)?.unwrap_or_default());
    let left = |from: NaiveDate| {
        Left::when(&records, |e| {
            let at = e["at"].as_str().and_then(super::hourly::parse_time);
            e["agent"].as_str().map(agent_name).as_deref() == Some(who.as_str())
                && at.is_some_and(|t| t < until && t.date_naive() >= from)
        })
    };
    let agent_of: BTreeMap<&str, &str> = records
        .iter()
        .filter_map(|r| Some((r.get("run_id")?.as_str()?, r.get("agent")?.as_str()?)))
        .collect();
    let mut runs: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut dates = BTreeMap::new();
    for r in &records {
        let Some(id) = r.get("run_id").and_then(Value::as_str) else {
            continue;
        };
        let owner = r
            .get("agent")
            .and_then(Value::as_str)
            .or_else(|| agent_of.get(id).copied());
        let Some(ts) = when(r).filter(|t| *t < until) else {
            continue;
        };
        if owner != Some(who.as_str()) {
            continue;
        }
        let date = ts.date_naive();
        if r["event"] == "start" {
            dates.insert(id, date);
        } else {
            dates.entry(id).or_insert(date);
        }
        if dates[id] < monday {
            continue;
        }
        let row = runs.entry(id.to_string()).or_insert_with(|| {
            order.push(id.to_string());
            let mut m = Map::new();
            m.insert("run_id".into(), json!(id));
            m.insert("rework_rounds".into(), json!(0));
            m.insert("stalled".into(), json!(false));
            for k in [
                "task", "model", "role", "start", "end", "exit", "wall_s", "active_s", "verdict",
                "outcome", "lines", "usd",
            ] {
                m.insert(k.into(), Value::Null);
            }
            m
        });
        let get = |k: &str| r.get(k).filter(|v| !v.is_null()).cloned();
        for k in ["task", "model"] {
            if let Some(v) = get(k) {
                row.insert(k.into(), v);
            }
        }
        let event = r.get("event").and_then(Value::as_str);
        if event != Some("start") && stalled(r) {
            row.insert("stalled".into(), json!(true));
        }
        if matches!(event, Some("verdict" | "outcome"))
            && let Some(n) = r["rework_rounds"].as_u64()
            && n > row["rework_rounds"].as_u64().unwrap_or_default()
        {
            row.insert("rework_rounds".into(), json!(n));
        }
        match event {
            Some("start") => {
                row.insert("start".into(), r["ts"].clone());
                let role = crate::profile::role_name(r["role"].as_str());
                row.insert("role".into(), json!(role));
            }
            Some("end") => {
                row.insert("end".into(), r["ts"].clone());
                let took = crate::profile::runs::seconds_field(r);
                // `active_s`: the time without pause or freeze, where the
                // record of its end tells it.
                for (k, v) in [
                    ("exit", &r["exit"]),
                    ("wall_s", took),
                    ("active_s", &r["active_s"]),
                ] {
                    if !v.is_null() {
                        row.insert(k.into(), v.clone());
                    }
                }
            }
            Some("verdict") => {
                if let Some(v) = get("verdict") {
                    row.insert("verdict".into(), v);
                }
            }
            Some("outcome") => {
                if let Some(v) = get("result") {
                    row.insert("outcome".into(), v);
                }
                let n = |k: &str| r.get(k).and_then(Value::as_f64);
                if let (a, d) = (n("landed_added"), n("landed_removed"))
                    && (a.is_some() || d.is_some())
                {
                    let prev = row["lines"].as_f64().unwrap_or(0.0);
                    row.insert(
                        "lines".into(),
                        json!(prev + a.unwrap_or(0.0) + d.unwrap_or(0.0)),
                    );
                }
            }
            _ => {}
        }
    }
    for c in charges(&records) {
        if let Some(row) = c.run.and_then(|id| runs.get_mut(id))
            && c.at < until
        {
            row.insert("usd".into(), json!(c.usd));
        }
    }
    let mut rows = Vec::new();
    let mut daily = Vec::new();
    for id in order {
        let date = dates[id.as_str()];
        if date >= monday {
            let row = Value::Object(runs.remove(&id).unwrap_or_default());
            if date == day {
                daily.push(row.clone());
            }
            rows.push(row);
        }
    }
    let inp = crate::profile::Inputs {
        root: root.to_owned(),
        benchmarks: crate::store::benchmarks(root),
    };
    let profile: Vec<Value> = crate::profile::build(&inp, Some(&who))
        .map_err(|e| format!("profile: {e}"))?["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let w = &p["work"];
            let mut row = json!({"agent": p["agent"], "model": p["model"], "overall": w["overall"], "roles": w["roles"],
                   "strongest": w["strongest"], "weakest": w["weakest"],
                   "failure_modes": w["failure_modes"]});
            if let Some(out) = p.get("left_out") {
                row["left_out"] = out.clone();
            }
            row
        })
        .collect();

    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "report": "agent",
        "agent": who,
        "date": day.to_string(),
        "until": crate::clock::seconds(until),
        "runs": rows,
        "week_start": monday.to_string(),
        "totals": totals(&rows, &left(monday)),
        "day": {"runs": daily, "totals": totals(&daily, &left(day))},
        "profile_scope": "all ledger records",
        "profile": profile,
    }))
}

/// A static page (no JavaScript) of an agent data document.
pub fn html(d: &Value) -> String {
    let who = cell(&d["agent"]);
    let mut h = head(&format!(
        "Agent {}",
        d["agent"].as_str().unwrap_or_default()
    ));
    h += &format!("<h1>{who} ({}, UTC)</h1>", cell(&d["date"]));
    for (label, t) in [
        (
            format!("Week from {}", cell(&d["week_start"])),
            &d["totals"],
        ),
        (format!("Day {}", cell(&d["date"])), &d["day"]["totals"]),
    ] {
        h += &format!("<h2>{label}</h2>");
        h += &table(
            [t],
            &[
                "runs",
                "landed",
                "landed_rate",
                "rework_rounds",
                "stalls",
                "failed",
                "lines",
                "usd",
                "usd_per_task",
                "usd_per_line",
            ],
        );
        for line in [
            t["note"].as_str().map(str::to_owned),
            crate::strike::line(&t["left_out"]),
        ] {
            h += &line.map_or(String::new(), |l| format!("<p>{}</p>", esc(&l)));
        }
    }
    h += "<h2>Week-to-date runs</h2>";
    h += &table(
        d["runs"].as_array().into_iter().flatten(),
        &[
            "run_id",
            "task",
            "model",
            "role",
            "start",
            "exit",
            "verdict",
            "outcome",
            "lines",
            "usd",
            "rework_rounds",
            "stalled",
        ],
    );
    h += &format!("<h2>Profile ({})</h2>", cell(&d["profile_scope"]));
    for p in d["profile"].as_array().into_iter().flatten() {
        h += &format!(
            "<h3>{}</h3><p>strongest: {}; weakest: {}</p>",
            cell(&p["model"]),
            if p["strongest"].is_null() {
                format!("too few runs (minimum {} per skill)", crate::profile::MIN_N)
            } else {
                cell(&p["strongest"])
            },
            cell(&p["weakest"])
        );
        if let Some(line) = crate::strike::line(&p["left_out"]) {
            h += &format!("<p>{}</p>", esc(&line));
        }
        let roles: Vec<Value> = p["roles"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| json!({"role": k, "n": v["n"], "landed": v["landed"], "score": v["score"]}))
            .collect();
        h += &table(&roles, &["role", "n", "landed", "score"]);
        let modes: Vec<_> = p["failure_modes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| format!("<li>{}</li>", cell(m)))
            .collect();
        if !modes.is_empty() {
            h += &format!("<ul>{}</ul>", modes.concat());
        }
    }
    h + "</body></html>\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn from_ledger(who: &str, ledger: &str) -> Result<Value, String> {
        let root = crate::scratch::test_dir(&format!("agent-{who}"));
        fs::create_dir(crate::store::ledger_dir(&root)).unwrap();
        fs::write(crate::store::ledger_dir(&root).join("a.jsonl"), ledger).unwrap();
        let result = AgentReport(Some(who.into())).data(&root, Some("2026-12-17".parse().unwrap()));
        fs::remove_dir_all(root).unwrap();
        result
    }

    fn fixture(who: &str) -> Result<Value, String> {
        from_ledger(
            who,
            r#"{"ts":"2026-12-13T23:59:59Z","event":"start","run_id":"old","agent":"Grok"}
{"ts":"2026-12-14T00:00:00Z","event":"start","run_id":"a","agent":"Grok CLI","model":"x"}
{"ts":"2026-12-14T09:00:00Z","event":"end","run_id":"a","cost_usd":3}
{"ts":"2026-12-14T10:00:00Z","event":"outcome","run_id":"a","result":"landed"}
{"ts":"2026-12-17T00:00:00Z","event":"start","run_id":"b","agent":"Grok","model":"x","task":"<script>"}
{"ts":"2026-12-17T09:00:00Z","event":"end","run_id":"b","duration_s":60,"active_s":45,"cost_usd":1,"reason":"timeout"}
{"ts":"2026-12-17T10:00:00Z","event":"verdict","run_id":"b","rework_rounds":2}
{"ts":"2026-12-17T11:00:00Z","event":"outcome","run_id":"b","result":"failed","rework_rounds":1,"reasons":["no progress"]}
{"ts":"2026-12-18T00:00:00Z","event":"start","run_id":"future","agent":"Grok"}
"#,
        )
    }

    #[test]
    fn ranked_skills_come_from_profile() {
        let mut ledger = String::new();
        for (branch, result) in [("rust", "landed"), ("python", "failed")] {
            for n in 0..crate::profile::MIN_N {
                let id = format!("{branch}-{n}");
                for mut event in [
                    json!({"event":"start","agent":"Codex","branch":branch}),
                    json!({"event":"end"}),
                    json!({"event":"outcome","result":result}),
                ] {
                    event["run_id"] = json!(id);
                    event["ts"] = json!("2026-12-17T12:00:00Z");
                    ledger.push_str(&event.to_string());
                    ledger.push('\n');
                }
            }
        }
        let d = from_ledger("Codex", &ledger).unwrap();
        assert_eq!(d["profile"][0]["strongest"], "Rust (100% landed)");
        assert_eq!(d["profile"][0]["weakest"], "Python (0% landed)");
        let page = html(&d);
        assert!(page.contains("Rust (100% landed)") && page.contains("Python (0% landed)"));
    }
    #[test]
    fn unknown_agent_lists_canonical_names() {
        let err = fixture("Nobody").unwrap_err();
        assert!(err.contains("no agent Nobody") && err.contains("agents: Grok)"));
    }

    #[test]
    fn too_few_runs_for_skills() {
        let d = fixture("Grok").unwrap();
        let p = &d["profile"][0];
        assert_eq!(p["overall"]["n"], 2);
        assert!(p["strongest"].is_null() && p["weakest"].is_null());
        let page = html(&d);
        assert!(page.contains("too few runs") && page.contains("&lt;script&gt;"));
        assert!(!page.contains("<script"));
    }

    #[test]
    fn aliases_share_week_and_day_metrics() {
        let d = fixture("Grok CLI").unwrap();
        assert_eq!(d["agent"], "Grok");
        assert_eq!(d["profile"].as_array().unwrap().len(), 1);
        let t = &d["totals"];
        assert_eq!(t["runs"], 2);
        assert_eq!(t["landed_rate"], 0.5);
        assert_eq!(t["usd_per_task"], 4.0);
        assert_eq!(t["rework_rounds"], 2);
        assert_eq!(t["stalls"], 1);
        assert_eq!(d["day"]["runs"][0]["run_id"], "b");
        assert_eq!(d["day"]["runs"][0]["wall_s"], 60);
        // The time without pauses, where the end of a run tells it.
        assert_eq!(d["day"]["runs"][0]["active_s"], 45);
        assert_eq!(d["day"]["totals"]["runs"], 1);
        assert_eq!(d["day"]["totals"]["landed_rate"], 0.0);
        assert!(d["day"]["totals"]["usd_per_task"].is_null());
    }
}
