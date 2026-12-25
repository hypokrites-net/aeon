// SPDX-License-Identifier: BSD-3-Clause
//! The ledger's records as the reports read them, and what each run cost.
use crate::ledger::archive::{self, Unread};
use crate::names::agent_name;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub type Time = DateTime<Utc>;

/// The records under ROOT, live and packed, in the order of their files, then
/// the runs in Aeon's own event log and the plan readings only records.db
/// holds. None when there is nothing to read; a file that cannot be read is
/// an error that names it.
pub fn read_records(root: &Path) -> Result<Option<Vec<Value>>, Unread> {
    let dir = crate::store::ledger_dir(root);
    let mut out = Vec::new();
    for (_, text) in archive::records(&dir)? {
        for line in text.lines() {
            let Ok(Value::Object(mut r)) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            // Whether a target is signed shows by the machine's signature.
            if r.get("event").is_none_or(|e| e != crate::target::EVENT) {
                crate::chain::strip(&mut r);
            }
            if let Some(Value::String(a)) = r.get_mut("agent") {
                *a = agent_name(a);
            }
            out.push(Value::Object(r));
        }
    }
    crate::ledger::own::merge(&mut out, root);
    crate::ledger::newest::merge(&mut out, root);
    Ok((dir.is_dir() || !out.is_empty()).then_some(out))
}

/// The time of a record; without a zone it is UTC.
pub fn when(r: &Value) -> Option<Time> {
    parse_time(r.get("ts")?.as_str()?)
}

/// An ISO 8601 time, with or without seconds and zone (none is UTC), or a day.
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

pub(crate) fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

pub(crate) fn s<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    r.get(k)?.as_str()
}

/// A text field that says something.
pub(crate) fn filled<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    s(r, k).filter(|x| !x.is_empty())
}

/// Whether a value says anything: not null, false, zero or empty.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Dollars spent: by whom, in which run, and the time they count for.
pub(crate) struct Charge<'a> {
    pub run: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub at: Time,
    pub usd: f64,
}

#[derive(Default)]
struct Run<'a> {
    agent: Option<&'a str>,
    began: Option<Time>,
    ended: Option<Time>,
    /// How much its record is worth, when and by whom it was written, the sum.
    cost: Option<(u8, Option<Time>, Option<&'a str>, f64)>,
    /// What a correction says instead; None in it for an unknown cost.
    fixed: Option<Option<f64>>,
}

/// What the records say was spent, each run once: what a correction says,
/// else its end, else the account's balance for it, else its newest other
/// record. A run's cost counts when the run ended, whenever it became known.
/// A record of no run counts by itself.
pub(crate) fn charges(records: &[Value]) -> Vec<Charge<'_>> {
    let mut out = Vec::new();
    let mut runs: BTreeMap<&str, Run> = BTreeMap::new();
    for r in records {
        let (event, at, agent) = (s(r, "event"), when(r), filled(r, "agent"));
        let usd = num(r.get("cost_usd"));
        if matches!(event, Some("correct" | "correction")) {
            if let Some(id) = s(r, "replaces").or_else(|| s(r, "run_id"))
                && r.get("cost_usd").is_some()
            {
                runs.entry(id).or_default().fixed = Some(usd);
            }
            continue;
        }
        let Some(id) = filled(r, "run_id") else {
            if let (Some(at), Some(usd)) = (at, usd) {
                let run = None;
                out.push(Charge {
                    run,
                    agent,
                    at,
                    usd,
                });
            }
            continue;
        };
        let run = runs.entry(id).or_default();
        run.agent = agent.or(run.agent);
        run.began = run.began.or(at);
        let rank = match event {
            Some("end" | "task-end") => {
                run.ended = at.or(run.ended);
                2
            }
            Some("balance") => 1,
            _ => 0,
        };
        if let Some(usd) = usd
            && run.cost.is_none_or(|c| (rank, at) >= (c.0, c.1))
        {
            run.cost = Some((rank, at, agent, usd));
        }
    }
    out.extend(runs.into_iter().filter_map(|(id, run)| {
        let (_, seen, by, usd) = run.cost.unwrap_or_default();
        Some(Charge {
            run: Some(id),
            agent: by.or(run.agent),
            at: run.ended.or(seen).or(run.began)?,
            usd: run.fixed.unwrap_or(run.cost.map(|_| usd))?,
        })
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;
    use serde_json::json;
    use std::fs;

    /// `(run, agent, hour of 17 December, dollars)` of each charge.
    fn spent(records: &[Value]) -> Vec<(Option<&str>, Option<&str>, u32, f64)> {
        let rows = charges(records).into_iter();
        rows.map(|c| (c.run, c.agent, c.at.hour(), c.usd)).collect()
    }

    fn at(hour: u32, event: &str, usd: Value) -> Value {
        json!({"ts": format!("2026-12-17T{hour:02}:00:00Z"), "event": event, "run_id": "r",
               "cost_usd": usd})
    }

    #[test]
    fn a_run_costs_what_its_best_record_says_and_counts_when_it_ended() {
        let mut start = at(1, "start", Value::Null);
        start["agent"] = json!("Grok");
        let end = |usd| at(5, "end", usd);
        let cost = |more: &[Value]| {
            let records = [&[start.clone()], more].concat();
            let rows = spent(&records);
            assert!(rows.len() < 2 && rows.iter().all(|r| r.1 == Some("Grok")));
            rows.first().map(|r| (r.2, r.3))
        };
        let (one, two) = (at(2, "progress", json!(1)), at(3, "progress", json!(2)));
        assert_eq!(cost(&[one.clone(), two.clone()]), Some((3, 2.)));
        assert_eq!(cost(&[two.clone(), one]), Some((3, 2.)), "the newest");
        let balance = at(4, "balance", json!(3));
        assert_eq!(cost(&[balance.clone(), two]), Some((4, 3.)));
        let late = at(9, "balance", json!(3));
        assert_eq!(cost(&[end(Value::Null), late.clone()]), Some((5, 3.)));
        assert_eq!(cost(&[late, end(json!(7))]), Some((5, 7.)));
        let fix = |usd| at(9, "correction", usd);
        assert_eq!(cost(&[fix(json!(9)), end(json!(7))]), Some((5, 9.)));
        assert_eq!(cost(&[end(json!(7)), balance, fix(Value::Null)]), None);
        let mut other = fix(json!(9));
        other.as_object_mut().unwrap().remove("cost_usd");
        assert_eq!(cost(&[end(json!(7)), other]), Some((5, 7.)));
        // It may name the run it is about beside one of its own.
        let mut other = fix(json!(8));
        (other["run_id"], other["replaces"]) = (json!("x"), json!("r"));
        assert_eq!(cost(&[end(json!(7)), other]), Some((5, 8.)));
        assert_eq!(cost(&[fix(json!(4))]), Some((1, 4.)), "an unfinished run");
    }

    #[test]
    fn records_of_no_run_count_each() {
        let mut one = at(2, "balance", json!(3));
        (one["run_id"], one["agent"]) = (Value::Null, json!("GLM-OR"));
        let row = (None, Some("GLM-OR"), 2, 3.);
        assert_eq!(spent(&[one.clone(), one.clone()]), [row, row]);
        assert!(spent(&[at(3, "correction", json!(1))]).is_empty(), "no run");
        one["ts"] = json!("bad");
        assert!(spent(&[one]).is_empty());
    }

    #[test]
    fn a_bad_byte_costs_its_line_and_an_unreadable_file_is_named() {
        let root = crate::scratch::test_dir("records-bytes");
        assert!(read_records(&root).unwrap().is_none());
        let dir = crate::store::ledger_dir(&root);
        fs::create_dir(&dir).unwrap();
        assert_eq!(read_records(&root).unwrap(), Some(vec![]));
        let line = |agent: &str| format!("{{\"event\":\"note\",\"agent\":\"{agent}\"}}\n");
        let mut bytes = line("codex").into_bytes();
        bytes.extend(b"{\"event\":\"\xff\"}\n");
        bytes.extend(line("Grok CLI").bytes());
        fs::write(dir.join("a.jsonl"), bytes).unwrap();
        let records = read_records(&root).unwrap().unwrap();
        let agents: Vec<_> = records.iter().map(|r| &r["agent"]).collect();
        assert_eq!(agents, ["Codex", "Grok"]);
        fs::create_dir(dir.join("archive")).unwrap();
        fs::write(dir.join("archive/2026-11.jsonl.gz"), "no archive").unwrap();
        let day = "2026-12-17".parse().ok();
        for name in ["hourly", "weekly", "agent@Codex"] {
            let why = super::super::find(name).unwrap().data(&root, day);
            assert!(why.unwrap_err().contains("2026-11.jsonl.gz"), "{name}");
        }
    }
}
