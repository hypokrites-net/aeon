// SPDX-License-Identifier: BSD-3-Clause
//! What the records say about a span of time, in all and per agent.
use super::hourly::{WEEK_HOURS, is_retired};
use super::records::{Time, charges, num, s, truthy, when};
use crate::agents::{metered, usage};
use crate::names::agent_name;
use crate::strike::Left;
use chrono::Duration;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const BLOCKED_MARKS: &[&str] = &[
    "429 on every call",
    "no endpoints",
    "privacy-policy 404",
    "privacy setting",
    "provider blocked",
];

/// The runs a provider refused.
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

/// Runs that ended with exit 0 inside the week before `until`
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

/// What the records from `since` up to `until` say: landed, failed, scores,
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
            let mut secs = crate::profile::runs::seconds(r);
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
    }
    for c in charges(records) {
        if since <= c.at && c.at < until {
            let name = c.agent.map(agent_name).filter(|n| !n.is_empty());
            let a = per.entry(name.unwrap_or("?".into())).or_default();
            for d in [&mut f, a] {
                d.usd = Some(d.usd.unwrap_or(0.0) + c.usd);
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

/// Of the ledger report the market L/10¢, $ and tokens per line, and per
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

/// Per agent the last plan reading that came with a task-end record from
/// `since` up to `until`.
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
pub(super) fn usage_rows(
    records: &[Value],
    since: Time,
    until: Time,
    retired: &[&str],
) -> Map<String, Value> {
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
    out.retain(|a, _| !metered(a) && !is_retired(a, retired));
    for (name, usage) in usage::rows_without(&replay.finish(), until, retired) {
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

pub(super) fn summary(w: &Value, since: Time, until: Time) -> Value {
    json!({"since": crate::clock::seconds(since), "until": crate::clock::seconds(until),
           "tasks_landed": w["landed"], "tasks_failed": w["failed"],
           "rating": w["rating"], "rating_scale": "0-10",
           "rating_count": w["scores"].as_array().map_or(0, Vec::len),
           "usd": w["usd"], "agent_s": w["agent_s"], "balance_usd": w["balance"]})
}

/// Names that are no agent: a ledger record whose run has no agent anywhere
/// (filed under "?"), and the ledger report's old "(unknown)".
fn unattributed_name(a: &str) -> bool {
    a.is_empty() || a == "?" || a == "(unknown)"
}

/// The by_agent rows for one window (`w` = [`window`] over since..until,
/// `g` = its git figures): runs = `end` records of the agent, the run's agent
/// taken from any record of the same run_id (its start or dispatch) when the
/// record has none. Records of runs with no agent anywhere are never a row:
/// they are counted under `unattributed`.
pub(super) fn agent_rows(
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
    let excluded = Left::by_agent(records, since, until);
    let names: BTreeSet<String> = w["agents"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .chain(runs.keys().cloned())
        .chain(excluded.keys().cloned())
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
        let mut row = json!({"commits": gi(0), "lines_added": gi(1), "lines_removed": gi(2),
               "coded_lines": if have_git { g["coded_lines"].get(a).cloned().unwrap_or(json!(0)) } else { Value::Null },
               "agent": a, "runs": runs.get(a).copied().unwrap_or(0),
               "landed": n("landed"), "failed": n("failed"), "blocked": n("blocked"),
               "rating": t["rating"], "usd": t["usd"],
               "agent_s": t["agent_s"].as_f64().unwrap_or(0.0),
               "lines": l.map_or(Value::Null, |l| l["lines"].clone()),
               "ledger_usd": l.map_or(Value::Null, |l| l["usd"].clone()),
               "usd_per_line": l.map_or(Value::Null, |l| l["usd_per_line"].clone()),
               "l_per_10c": l.map_or(Value::Null, |l| l["l_per_10c"].clone()),
               "value": l.map_or(Value::Null, |l| l["value"].clone())});
        if let Some(left) = excluded.get(a) {
            left.note(&mut row);
        }
        rows.push(row);
    }
    json!({"since": crate::clock::seconds(since), "until": crate::clock::seconds(until), "rows": rows, "unattributed": un})
}
