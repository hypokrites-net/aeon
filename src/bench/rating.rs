// SPDX-License-Identifier: BSD-3-Clause
//! Continuous ratings are a projection of immutable benchmark observations
//! and the ledger's latest outcome for each run. No cache or write on read.
use super::{invalid, rate, stored};
use crate::names::agent_name;
use crate::{
    profile::runs::role,
    report::hourly::when,
    store,
    strike::{self, Left, Strikes},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Write, fs, io, path::Path};

const DAY: i64 = 86_400;
const HALF_LIFE_DAYS: f64 = 14.;
const WEEK: i64 = 7 * DAY;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
struct Unit {
    agent: String,
    model: String,
    version: String,
    effort: String,
    role: String,
}

fn field<'a>(rows: &[&'a Value], key: &str) -> Option<&'a str> {
    rows.iter()
        .find_map(|r| r[key].as_str().map(str::trim).filter(|s| !s.is_empty()))
}

impl Unit {
    fn from_rows(rows: &[&Value]) -> Option<Self> {
        let label = |key| field(rows, key).unwrap_or("unknown").to_owned();
        Some(Self {
            agent: agent_name(field(rows, "agent")?),
            model: label("model"),
            // A benchmark's "version" identifies its suite, never the model.
            version: rows
                .iter()
                .find_map(|r| match &r["model_version"] {
                    Value::Number(n) => Some(n.to_string()),
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                    _ => None,
                })
                .unwrap_or_else(|| "unknown".into()),
            effort: label("effort"),
            role: role(field(rows, "role").unwrap_or("coder")).to_owned(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Source {
    Bench,
    Rate,
    Work,
}

#[derive(Debug, Serialize, Deserialize)]
struct Event {
    unit: Unit,
    timestamp: i64,
    source: Source,
    run_id: String,
    task: String,
    outcome: String,
    checked: bool,
    size: u8,
    difficulty: f64,
    // Trials supply fractional evidence about ONE task. An empty set is
    // unclear and contributes neither a pass nor a failure.
    judgements: Vec<bool>,
    usd: Option<f64>,
    quota_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_id: Option<String>,
}

fn test_events(id: &str, doc: &Value) -> io::Result<Vec<Event>> {
    if doc["partial"] == true
        || doc["error"].is_string()
        || (!doc["void"].is_null() && doc["void"] != false)
        || doc["status"] == "setup problem"
    {
        return Ok(vec![]);
    }
    let stamp = doc["timestamp"].as_i64().ok_or_else(invalid)?;
    let timed = id.starts_with("rating-");
    let mut tasks = BTreeMap::new();
    for a in doc["attempts"].as_array().ok_or_else(invalid)? {
        if a["stopped"] == true || a["void"] == true {
            continue;
        }
        let task = a["task"].as_str().ok_or_else(invalid)?;
        let unit = Unit::from_rows(&[a, doc]).ok_or_else(invalid)?;
        let difficulty = a["difficulty"].as_f64().unwrap_or(0.);
        if !(-10. ..=10.).contains(&difficulty) {
            return Err(invalid());
        }
        let e = tasks.entry((unit.clone(), task)).or_insert_with(|| Event {
            unit,
            timestamp: stamp,
            source: if timed { Source::Rate } else { Source::Bench },
            run_id: id.into(),
            task: task.into(),
            outcome: "unclear".into(),
            checked: false,
            size: 1,
            difficulty,
            judgements: vec![],
            usd: None,
            quota_pct: None,
            host_id: doc["host_id"].as_str().map(str::to_owned),
        });
        if let Some(pass) = rate::judged(a) {
            e.judgements.push(pass);
            e.checked = true;
            if e.judgements.len() == 1 {
                e.outcome = if pass { "pass" } else { "fail" }.into();
            } else if e.judgements[0] != pass {
                e.outcome = "mixed".into();
            }
        }
    }
    Ok(tasks.into_values().collect())
}

// One atomic event stream per pass. Keep exports under a custom bench
// root self-contained and never write to an unrelated parent directory.
pub(super) fn record(dir: &Path, doc: &Value) -> io::Result<()> {
    let bench = dir.parent().ok_or_else(invalid)?;
    if !bench.ends_with("bench") {
        return Ok(());
    }
    let state = bench.parent().ok_or_else(invalid)?;
    let id = dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    let events = test_events(id, doc)?;
    if events.is_empty() {
        return Ok(());
    }
    let records = store::ledger_dir(state).join("ratings");
    let mut lines = Vec::new();
    for event in events {
        serde_json::to_writer(&mut lines, &event)?;
        lines.push(b'\n');
    }
    crate::files::replace(&records.join(format!("{id}.jsonl")), &lines)
}

/// A run or attempt that does not count: whose it was, when, and why.
struct Out {
    unit: Unit,
    timestamp: i64,
    why: String,
    by: String,
}

/// What the passes in a state folder give a rating.
#[derive(Default)]
struct Found {
    outs: Vec<Out>,
    /// Files that cannot be read, each with the reason.
    unread: Vec<String>,
}

impl Found {
    /// `read`'s events; a file that cannot be read gives none and is named.
    fn events(&mut self, read: impl FnOnce(&mut Vec<Out>) -> io::Result<Vec<Event>>) -> Vec<Event> {
        read(&mut self.outs).unwrap_or_else(|e| {
            self.unread.push(e.to_string());
            vec![]
        })
    }
}

/// The benchmark pass `id` in `dir` after the strikes, None when it has no
/// result there. The attempts left out go to `outs`.
fn marked(
    strikes: &Strikes,
    dir: &Path,
    id: &str,
    outs: &mut Vec<Out>,
) -> io::Result<Option<(Value, bool)>> {
    let path = dir.join(if id.starts_with("rating-") {
        "rating.json"
    } else {
        "result.json"
    });
    if !path.try_exists()? {
        return Ok(None);
    }
    let mut doc = stored(&path)?;
    let left = strikes.mark(dir, &mut doc).n > 0;
    let void = doc["attempts"].as_array().into_iter().flatten();
    for a in void.filter(|a| a["void"] == true) {
        let id = a["run_id"].as_str().unwrap_or_default();
        if let (Some(unit), Some(timestamp)) =
            (Unit::from_rows(&[a, &doc]), doc["timestamp"].as_i64())
        {
            let by = match strikes.has(id) {
                true => strikes.who(id),
                false => strikes.who(&dir.file_name().unwrap_or_default().to_string_lossy()),
            };
            let why = strikes
                .why(id)
                .or_else(|| doc["void"].as_str().map(str::to_owned));
            let why =
                why.unwrap_or_else(|| "setup: the CLI was refused a tool or its options".into());
            outs.push(Out {
                unit,
                timestamp,
                why,
                by,
            });
        }
    }
    Ok(Some((doc, left)))
}

fn tests_from_state(state: &Path, strikes: &Strikes, found: &mut Found) -> io::Result<Vec<Event>> {
    let mut events = vec![];
    let bench = store::bench(state);
    let records = store::ledger_dir(state).join("ratings");
    if records.try_exists()? {
        for entry in fs::read_dir(&records)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file() || path.extension().is_none_or(|s| s != "jsonl") {
                continue;
            }
            let id = path.file_stem().unwrap_or_default().to_string_lossy();
            events.extend(found.events(|outs| {
                // The stream was written before a strike: the pass itself says
                // what is left. Without the pass, only the whole can be struck.
                if let Some((doc, true)) = marked(strikes, &bench.join(&*id), &id, outs)? {
                    return test_events(&id, &doc);
                }
                stream_events(&path, &id, strikes, outs).map_err(|e| crate::files::at(&path, e))
            }));
        }
    }
    // Older passes have no event stream. Only inspect top-level passes, never
    // a timed rating's internal single-item runs.
    if bench.try_exists()? {
        for entry in fs::read_dir(bench)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(id) = name.to_str() else { continue };
            if (id.starts_with("rating-") || id.starts_with("bench-"))
                && !records.join(format!("{id}.jsonl")).try_exists()?
            {
                events.extend(found.events(|outs| {
                    match marked(strikes, &entry.path(), id, outs)? {
                        Some((doc, _)) => test_events(id, &doc),
                        None => Ok(vec![]),
                    }
                }));
            }
        }
    }
    Ok(events)
}

/// The events a pass wrote when it ended.
fn stream_events(
    path: &Path,
    id: &str,
    strikes: &Strikes,
    outs: &mut Vec<Out>,
) -> io::Result<Vec<Event>> {
    let struck = strikes.why(id);
    let mut events = vec![];
    for line in crate::bounded::read_text(path, crate::bounded::JSONL_MAX)?.lines() {
        let event: Event = serde_json::from_str(line)?;
        if event.source == Source::Work || !(-10. ..=10.).contains(&event.difficulty) {
            return Err(invalid());
        }
        let doc = json!({"timestamp": event.timestamp, "host_id": event.host_id});
        match struck.clone().or_else(|| strikes.not_here(&doc)) {
            Some(why) => outs.push(Out {
                unit: event.unit,
                timestamp: event.timestamp,
                why,
                by: strikes.who(id),
            }),
            None => events.push(event),
        }
    }
    Ok(events)
}

fn amount(row: &Value, k: &str) -> Option<f64> {
    row[k].as_f64().filter(|&n| n >= 0.)
}

fn quota(row: &Value) -> Option<f64> {
    if row["window"].as_str().is_some_and(|s| s != "weekly") {
        return None;
    }
    amount(row, "quota_pct")
        .or_else(|| amount(row, "points"))
        .or_else(|| {
            let delta = amount(row, "quota_after_pct")? - amount(row, "quota_before_pct")?;
            (delta >= 0.).then_some(delta)
        })
}

fn work_from_state(state: &Path, strikes: &Strikes, outs: &mut Vec<Out>) -> io::Result<Vec<Event>> {
    let (ledger, _) = crate::history::storage::read_ledger_with_strikes(state, strikes)?;
    for row in ledger.struck.values() {
        let run = &row["stages"];
        let rows = [
            &run["outcome"],
            &run["end"],
            &run["progress"],
            &run["start"],
        ];
        if let (Some(unit), Some(at)) = (Unit::from_rows(&rows), rows.into_iter().find_map(when)) {
            outs.push(Out {
                unit,
                timestamp: at.timestamp(),
                why: row["why"].as_str().unwrap_or_default().to_owned(),
                by: row["strike"]["decided_by"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
    }
    let mut charges = BTreeMap::new();
    for row in ledger.balances.values().flatten() {
        if let (Some(id), Some(usd)) = (row["run_id"].as_str(), amount(row, "cost_usd")) {
            charges.insert(id, usd);
        }
    }
    Ok(ledger
        .runs
        .into_iter()
        .filter_map(|(id, stages)| {
            let run = Value::Object(stages);
            let (out, end, verdict) = (&run["outcome"], &run["end"], &run["verdict"]);
            let rows = [out, end, &run["progress"], &run["start"]];
            let result = out["result"].as_str()?;
            let pass = match result {
                "landed" => Some(true),
                "rejected" | "reworked" | "failed" => {
                    let confirmed = [out, verdict, end].iter().any(|r| {
                        r["agent_fault"] == true
                            || (r["cause"] == "agent" && r["cause_confirmed"] == true)
                    });
                    confirmed.then_some(false)
                }
                _ => return None,
            };
            let checked = [out, verdict, end]
                .iter()
                .find_map(|r| r["checked"].as_bool())
                .unwrap_or_else(|| {
                    matches!(
                        verdict["verdict"].as_str(),
                        Some("done" | "partial" | "not_done" | "reviewed")
                    ) || matches!(verdict["check"].as_str(), Some("pass" | "fail"))
                        || [out, verdict, end]
                            .iter()
                            .any(|r| amount(r, "undo_checked").is_some_and(|n| n > 0.))
                });
            let size = match field(&rows, "size")
                .or_else(|| field(&rows, "task_size"))
                .or_else(|| field(&rows, "prompt_class")?.split('/').nth(1))
            {
                Some("large") => 3,
                Some("medium") => 2,
                _ => 1,
            };
            Some(Event {
                unit: Unit::from_rows(&rows)?,
                timestamp: when(out).or_else(|| when(end))?.timestamp(),
                source: Source::Work,
                task: field(&rows, "task").unwrap_or(&id).into(),
                outcome: if pass.is_some() { result } else { "unclear" }.into(),
                checked,
                size,
                difficulty: 0.,
                judgements: pass.into_iter().collect(),
                usd: charges.get(id.as_str()).copied().or_else(|| {
                    [end, out]
                        .iter()
                        .find_map(|r| amount(r, "cost_usd").or_else(|| amount(r, "usd")))
                }),
                quota_pct: quota(end).or_else(|| quota(out)),
                // The runs of other hosts are left out already.
                host_id: None,
                run_id: id,
            })
        })
        .collect())
}

// Pool identical likelihood terms before evaluating the grid. This
// keeps replay linear in long histories of ordinary (difficulty zero) work.
#[derive(Default)]
struct Evidence {
    tasks: usize,
    unclear: usize,
    weights: BTreeMap<(u64, bool), f64>,
}

impl Evidence {
    fn add(&mut self, e: &Event, weight: f64) {
        if e.judgements.is_empty() {
            self.unclear += 1;
            return;
        }
        self.tasks += 1;
        for &pass in &e.judgements {
            *self
                .weights
                .entry((e.difficulty.to_bits(), pass))
                .or_default() += weight / e.judgements.len() as f64;
        }
    }

    fn summary(&self) -> Value {
        let data: Vec<_> = self
            .weights
            .iter()
            .map(|(&(d, y), &w)| (f64::from_bits(d), y, w))
            .collect();
        let mut row = json!({"tasks":self.tasks,"unclear":self.unclear,
            "weight":self.weights.values().sum::<f64>(),"score":null,"interval":null});
        if self.tasks > 0 {
            let [lo, score, hi] = rate::weighted_estimate(&data);
            row["score"] = json!(score);
            row["interval"] = json!([lo, hi]);
        }
        row
    }
}

#[derive(Default)]
struct Window {
    tasks: usize,
    passes: usize,
}

// Two-sided Fisher exact test. Walk the possible tables in log space
// (a common factor cancels), avoiding factorials and tiny probabilities.
fn fisher(a: &Window, b: &Window) -> f64 {
    let total = a.passes + b.passes;
    let lo = total.saturating_sub(b.tasks);
    let hi = total.min(a.tasks);
    let mut logs = vec![0.];
    for i in lo..hi {
        let j = total - i;
        let ratio = (a.tasks - i) as f64 * j as f64 / ((i + 1) as f64 * (b.tasks - j + 1) as f64);
        logs.push(logs.last().unwrap() + ratio.ln());
    }
    let max = logs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let observed = logs[a.passes - lo];
    let (mut tails, mut sum) = (0., 0.);
    for l in logs {
        let p = (l - max).exp();
        if l <= observed + 1e-9 {
            tails += p;
        }
        sum += p;
    }
    tails / sum
}

fn change(recent: &Window, previous: &Window) -> Value {
    let p = (recent.tasks.min(previous.tasks) >= rate::GRADE_MIN).then(|| fisher(recent, previous));
    let direction = if p.is_some_and(|v| v < 0.05) {
        if recent.passes * previous.tasks > previous.passes * recent.tasks {
            "improved"
        } else {
            "declined"
        }
    } else {
        "inconclusive"
    };
    json!({"week":recent.tasks,"previous_four_weeks":previous.tasks,"p":p,"direction":direction})
}

fn summarize(unit: &Unit, events: &[Event], now: i64, history: bool) -> Value {
    let (mut tests, mut work, mut combined) = (
        Evidence::default(),
        Evidence::default(),
        Evidence::default(),
    );
    let (mut week, mut previous) = (Window::default(), Window::default());
    let (mut checked, mut usd, mut quota) = (0., Some(0.), Some(0.));
    let mut updates = vec![];
    for e in events {
        let age = now.saturating_sub(e.timestamp);
        let decay = (-((age as f64) / (DAY as f64 * HALF_LIFE_DAYS))).exp2();
        let mut weight = decay;
        if e.source == Source::Work {
            let size = f64::from(e.size);
            weight *= size * if e.checked { 1. } else { 0.5 };
            if e.checked && e.outcome == "landed" {
                checked += size;
            }
            usd = usd.zip(e.usd).map(|(a, b)| a + b);
            quota = quota.zip(e.quota_pct).map(|(a, b)| a + b);
            work.add(e, weight);
        } else {
            tests.add(e, weight);
        }
        combined.add(e, weight);
        // Count one independent first judgement per task, never give a
        // large task or repeated trials extra votes in the change test.
        if age < 5 * WEEK
            && let Some(&pass) = e.judgements.first()
        {
            let w = if age < WEEK { &mut week } else { &mut previous };
            w.tasks += 1;
            w.passes += usize::from(pass);
        }
        if history {
            updates.push(json!({"timestamp":e.timestamp,"source":e.source,
                "run_id":e.run_id,"task":e.task,"outcome":e.outcome,"checked":e.checked,
                "weight":if e.judgements.is_empty(){0.}else{weight}}));
        }
    }
    let per = |amount: Option<f64>| {
        amount
            .filter(|&v| v > 0. && v.is_finite())
            .map(|v| checked / v)
    };
    let missing = rate::GRADE_MIN.saturating_sub(combined.tasks);
    let mut row = json!({"unit":unit,"test":tests.summary(),"work":work.summary(),"combined":combined.summary(),
        "checked_work":checked,"per_usd":per(usd),"per_quota_pct":per(quota),
        "change":change(&week,&previous),"missing":missing,
        "suggestion":(missing>0).then(||suggestion(Some(&unit.agent),Some(&unit.role)))});
    if history {
        row["history"] = Value::Array(updates);
    }
    row
}

fn suggestion(agent: Option<&str>, filter: Option<&str>) -> String {
    // Avoid turning untrusted ledger labels into shell syntax.
    let name = agent
        .filter(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
        .unwrap_or("NAME");
    let mut cmd = format!("aeon bench rate --mode benchmark --agent {name}");
    if let Some(r @ ("coder" | "tester" | "reviewer" | "ui-docs")) = filter.map(role) {
        write!(cmd, " --role {r}").unwrap();
    }
    cmd
}

pub(crate) fn read(
    state: &Path,
    now: i64,
    agent: Option<&str>,
    filter: Option<&str>,
    history: bool,
) -> io::Result<Value> {
    read_with(state, now, agent, filter, history, &*Strikes::load(state)?)
}
pub(crate) fn read_with(
    state: &Path,
    now: i64,
    agent: Option<&str>,
    filter: Option<&str>,
    history: bool,
    strikes: &Strikes,
) -> io::Result<Value> {
    let mut units = BTreeMap::<Unit, Vec<Event>>::new();
    let agent = agent.map(agent_name);
    let asked = |unit: &Unit, at: i64| {
        at <= now
            && agent.as_ref().is_none_or(|a| a == &unit.agent)
            && filter.is_none_or(|r| role(r) == unit.role)
    };
    let mut found = Found::default();
    let events = tests_from_state(state, strikes, &mut found)?
        .into_iter()
        .chain(work_from_state(state, strikes, &mut found.outs)?);
    let mut left = BTreeMap::<Unit, Left>::new();
    for out in found
        .outs
        .into_iter()
        .filter(|o| asked(&o.unit, o.timestamp))
    {
        // One with nothing else is listed too, as not measured.
        units.entry(out.unit.clone()).or_default();
        let agent = out.unit.agent.clone();
        left.entry(out.unit)
            .or_default()
            .add(&agent, &out.why, &out.by);
    }
    for e in events {
        if asked(&e.unit, e.timestamp) {
            units.entry(e.unit.clone()).or_default().push(e);
        }
    }
    let mut ratings = vec![];
    for (unit, mut events) in units {
        events.sort_by(|a, b| {
            (a.timestamp, &a.run_id, &a.task).cmp(&(b.timestamp, &b.run_id, &b.task))
        });
        let mut row = summarize(&unit, &events, now, history);
        if let Some(left) = left.get(&unit) {
            left.note(&mut row);
            if events.is_empty() {
                row["note"] = json!("not measured");
            }
        }
        ratings.push(row);
    }
    let mut doc = json!({"as_of":now,"half_life_days":HALF_LIFE_DAYS,"ratings":ratings});
    let mut all = Left::default();
    left.values().for_each(|l| all.merge(l));
    all.note(&mut doc);
    if !found.unread.is_empty() {
        doc["unread"] = json!(found.unread);
    }
    if ratings.is_empty() {
        doc["missing"] = json!(rate::GRADE_MIN);
        doc["suggestion"] = json!(suggestion(agent.as_deref(), filter));
    }
    Ok(doc)
}

pub(crate) fn text(doc: &Value) -> String {
    let mut out = String::new();
    let num = |v: &Value| v.as_f64().map_or_else(|| "-".into(), |x| format!("{x:.2}"));
    let label = |v: &Value| {
        v.as_str()
            .unwrap_or("-")
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
    };
    let suggest = |out: &mut String, row: &Value| {
        if let Some(cmd) = row["suggestion"].as_str() {
            writeln!(
                out,
                "  Need {} more tasks. Suggested run: {cmd}",
                row["missing"]
            )
            .unwrap();
        }
    };
    for file in doc["unread"].as_array().into_iter().flatten() {
        writeln!(out, "Left out, cannot be read: {}", label(file)).unwrap();
    }
    if doc["ratings"].as_array().unwrap().is_empty() {
        out.push_str("No evidence.\n");
        suggest(&mut out, doc);
    }
    for r in doc["ratings"].as_array().unwrap() {
        let u = &r["unit"];
        writeln!(
            out,
            "{}  {}  version {}  effort {}  {}",
            label(&u["agent"]),
            label(&u["model"]),
            label(&u["version"]),
            label(&u["effort"]),
            label(&u["role"])
        )
        .unwrap();
        if let Some(line) = strike::line(&r["left_out"]) {
            writeln!(out, "  {line}").unwrap();
        }
        if r["note"].is_string() {
            writeln!(out, "  {}", label(&r["note"])).unwrap();
            suggest(&mut out, r);
            continue;
        }
        for k in ["test", "work", "combined"] {
            let s = &r[k];
            writeln!(
                out,
                "  {k:<8} {} (95% {} to {})  {} tasks  {} unclear",
                num(&s["score"]),
                num(&s["interval"][0]),
                num(&s["interval"][1]),
                s["tasks"],
                s["unclear"]
            )
            .unwrap();
        }
        writeln!(
            out,
            "  Checked work per dollar {}  per weekly quota % {}",
            num(&r["per_usd"]),
            num(&r["per_quota_pct"])
        )
        .unwrap();
        let c = &r["change"];
        let p = c["p"]
            .as_f64()
            .map_or_else(|| "-".into(), |p| format!("{p:.5}"));
        writeln!(
            out,
            "  Change {} (p={p}, {} this week vs {} in prior four weeks)",
            label(&c["direction"]),
            c["week"],
            c["previous_four_weeks"]
        )
        .unwrap();
        suggest(&mut out, r);
        for e in r["history"].as_array().into_iter().flatten() {
            writeln!(
                out,
                "    {}  {}  {}  {}  {}  weight {}",
                e["timestamp"],
                label(&e["source"]),
                label(&e["run_id"]),
                label(&e["task"]),
                label(&e["outcome"]),
                num(&e["weight"])
            )
            .unwrap();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounded::scratch;

    const NOW: i64 = 1_800_000_000;

    fn outcome(id: &str, result: &str, age: i64) -> Value {
        let ts = chrono::DateTime::from_timestamp(NOW - age, 0)
            .unwrap()
            .to_rfc3339();
        json!({"event":"outcome","ts":ts,"run_id":id,"agent":"Codex","model":"m",
            "role":"code","checked":true,"result":result})
    }

    fn ledger(state: &Path, rows: &[Value]) {
        fs::create_dir_all(store::ledger_dir(state)).unwrap();
        fs::write(
            store::records_file(state),
            rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
    }

    fn report(state: &Path) -> Value {
        read(state, NOW, Some("codex"), Some("coder"), true).unwrap()
    }

    #[test]
    fn empty_state_is_read_only() {
        let state = scratch("rating-empty");
        let d = report(&state);
        assert_eq!(d["ratings"], json!([]));
        assert_eq!(d["missing"], 30);
        assert!(text(&d).contains("bench rate --mode benchmark --agent Codex --role coder"));
        assert_eq!(fs::read_dir(&state).unwrap().count(), 0);
    }

    #[test]
    fn records_rebuild_the_same_rating_without_the_bench_tree() {
        let state = scratch("rating-rebuild");
        ledger(&state, &[outcome("w", "landed", 0)]);
        let bench = store::bench(&state);
        let first = json!({"agent":"Codex","model":"m","timestamp":NOW,"version":4,
            "attempts":[{"task":"a","pass":false},{"task":"a","pass":true},
            {"task":"b","pass":false,"harness":"provider"}]});
        let second = json!({"agent":"Codex","model":"m","timestamp":NOW,"attempts":[
            {"role":"coder","task":"c","pass":true,"difficulty":2.0},
            {"role":"reviewer","task":"d","pass":false},{"task":"e","stopped":true}]});
        let passes = [
            ("bench-1", "result.json", first),
            ("rating-2", "rating.json", second),
        ];
        for (id, file, doc) in &passes {
            let dir = bench.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(file), doc.to_string()).unwrap();
        }
        let before = report(&state);
        let r = &before["ratings"][0];
        assert_eq!(r["test"]["tasks"], 2);
        assert_eq!(r["test"]["weight"], 2.);
        assert_eq!(r["test"]["unclear"], 1);
        assert_eq!(r["work"]["tasks"], 1);
        assert_eq!(r["combined"]["tasks"], 3);
        assert_eq!(r["missing"], 27);
        assert_eq!(r["history"][0]["outcome"], "mixed");
        assert_eq!(r["history"][2]["source"], "rate");
        assert_eq!(
            r["combined"]["score"],
            rate::weighted_estimate(&[(0., false, 0.5), (0., true, 1.5), (2., true, 1.)])[1]
        );
        for (id, _, doc) in &passes {
            record(&bench.join(id), doc).unwrap();
        }
        assert_eq!(report(&state), before);
        fs::rename(bench, state.join("archived")).unwrap();
        assert_eq!(report(&state), before);
        assert_eq!(
            read(&state, NOW, None, None, false).unwrap()["ratings"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn versions_efforts_roles_and_agents_do_not_mix() {
        let state = scratch("rating-version");
        let mut rows: Vec<_> = (0..6)
            .map(|i| {
                let mut r = outcome(
                    &i.to_string(),
                    if i == 0 { "landed" } else { "rejected" },
                    0,
                );
                r["model_version"] = json!(if i == 0 { "1" } else { "2" });
                r["agent_fault"] = json!(true);
                r
            })
            .collect();
        rows[2]["role"] = json!("review");
        rows[3]["effort"] = json!("high");
        rows[4]["agent"] = json!("Grok");
        rows[5]["model"] = json!("other");
        ledger(&state, &rows);
        let d = report(&state);
        let ratings = d["ratings"].as_array().unwrap();
        assert_eq!(ratings.len(), 4);
        assert_eq!(ratings[0]["unit"]["version"], "1");
        assert_eq!(ratings[1]["unit"]["version"], "2");
        assert!(ratings[0]["combined"]["score"].as_f64().unwrap() > 50.);
        assert!(ratings[1]["combined"]["score"].as_f64().unwrap() < 50.);
        let all = read(&state, NOW, None, None, false).unwrap();
        assert_eq!(all["ratings"].as_array().unwrap().len(), 6);
        assert!(all["ratings"][0].get("history").is_none());
    }

    #[test]
    fn age_halves_weight_and_widens_the_interval() {
        let state = scratch("rating-age");
        ledger(&state, &[outcome("good", "landed", 0)]);
        let width =
            |r: &Value| r["interval"][1].as_f64().unwrap() - r["interval"][0].as_f64().unwrap();
        let fresh = report(&state);
        let old = read(&state, NOW + 1_209_600, None, None, false).unwrap();
        let aged = &old["ratings"][0]["combined"];
        assert_eq!(aged["weight"], 0.5);
        assert!(width(aged) > width(&fresh["ratings"][0]["combined"]));
        let mut failure = outcome("bad", "rejected", 14 * DAY);
        failure["agent_fault"] = json!(true);
        ledger(&state, &[failure, outcome("good", "landed", 0)]);
        assert!(
            report(&state)["ratings"][0]["combined"]["score"]
                .as_f64()
                .unwrap()
                > 50.
        );
    }

    #[test]
    fn unclear_failures_have_no_vote_and_value_never_affects_score() {
        let state = scratch("rating-value");
        let mut rows = vec![
            json!({"event":"start","run_id":"a","agent":"Codex","model":"m","size":"large","role":"code"}),
            json!({"event":"end","run_id":"a","cost_usd":1.5,"quota_before_pct":11.,"quota_after_pct":12.}),
            json!({"event":"verdict","run_id":"a","verdict":"done"}),
            json!({"event":"outcome","run_id":"a","result":"landed","ts":chrono::DateTime::from_timestamp(NOW,0).unwrap().to_rfc3339()}),
        ];
        ledger(&state, &rows);
        let baseline = report(&state);
        let r = &baseline["ratings"][0];
        assert_eq!(r["work"]["weight"], 3.);
        assert_eq!(r["per_usd"], 2.);
        assert_eq!(r["per_quota_pct"], 3.);
        rows.push(outcome("b", "rejected", 0));
        ledger(&state, &rows);
        let d = report(&state);
        let r = &d["ratings"][0];
        assert_eq!(r["work"]["unclear"], 1);
        assert_eq!(r["history"][1]["outcome"], "unclear");
        assert_eq!(
            r["combined"]["score"],
            baseline["ratings"][0]["combined"]["score"]
        );
        assert!(r["per_usd"].is_null() && r["per_quota_pct"].is_null());
        assert!(text(&d).contains("per dollar -"));
        rows[4]["agent_fault"] = json!(true);
        rows[4]["checked"] = json!(false);
        let mut rework = outcome("c", "reworked", 0);
        rework["cause"] = json!("agent");
        rework["cause_confirmed"] = json!(true);
        rows.push(rework);
        ledger(&state, &rows);
        let changed = report(&state);
        let s = &changed["ratings"][0]["combined"];
        assert_eq!(s["weight"], 4.5);
        assert!(s["score"].as_f64().unwrap() < r["combined"]["score"].as_f64().unwrap());
    }

    #[test]
    fn change_classifies_fisher_probabilities_near_the_cutoff() {
        // Sum C(n, i) * C(m, k-i) over tables whose weight is at most
        // the observed weight, then divide by C(n+m, k), with k total passes.
        let cases = [
            // For k=28, sum i=0..=8 and i=17..=28: 101883069661/2102129793211.
            (
                (30, 17),
                (35, 11),
                0.048466593257009964,
                "improved",
                "declined",
            ),
            // For k=5, only i=0 and i=5 qualify: 2*C(30,5)/C(60,5) = 117/2242.
            (
                (30, 5),
                (30, 0),
                0.052185548617305975,
                "inconclusive",
                "inconclusive",
            ),
            // For k=41, sum i=0..=7 and i=20..=30: 93635422053961/13869918009054426.
            // The higher rate has fewer passes, so comparing pass counts reverses the result.
            (
                (30, 20),
                (60, 21),
                0.006750971562545275,
                "improved",
                "declined",
            ),
            // For k=30, i=15 has maximum weight, so every table qualifies.
            ((30, 15), (30, 15), 1., "inconclusive", "inconclusive"),
        ];
        for ((n, a), (m, b), expected_p, forward, reverse) in cases {
            let a = Window {
                tasks: n,
                passes: a,
            };
            let b = Window {
                tasks: m,
                passes: b,
            };
            for (recent, previous, direction) in [(&a, &b, forward), (&b, &a, reverse)] {
                let result = change(recent, previous);
                let p = result["p"].as_f64().unwrap();
                assert!((p - expected_p).abs() < 1e-12, "{result}");
                assert_eq!(result["direction"], direction, "{result}");
            }
        }
    }

    #[test]
    fn change_requires_thirty_tasks_in_each_window() {
        let short = Window {
            tasks: 29,
            passes: 29,
        };
        let full = Window {
            tasks: 30,
            passes: 0,
        };
        // For k=29, only the observed table has weight <= 1:
        // the ungated p is C(29,29)*C(30,0)/C(59,29) = 1/C(59,29).
        // Swapping the windows preserves that probability.
        for (recent, previous) in [(&short, &full), (&full, &short)] {
            assert_eq!(
                change(recent, previous),
                json!({"week":recent.tasks,"previous_four_weeks":previous.tasks,
                    "p":null,"direction":"inconclusive"})
            );
        }
    }

    #[test]
    fn benchmark_exclusions_and_difficulty_limits() {
        let valid = json!({"agent":"Codex","timestamp":NOW,"attempts":[
            {"task":"low","difficulty":-10,"pass":true},
            {"task":"high","difficulty":10,"pass":false}]});
        assert_eq!(test_events("bench-1", &valid).unwrap().len(), 2);
        for difficulty in [-10.001, 10.001] {
            let mut doc = valid.clone();
            doc["attempts"][0]["difficulty"] = json!(difficulty);
            assert!(test_events("bench-1", &doc).is_err());
        }
        for (key, value) in [
            ("partial", json!(true)),
            ("error", json!("unavailable")),
            ("void", json!("invalidated")),
            ("status", json!("setup problem")),
        ] {
            let mut doc = valid.clone();
            doc[key] = value;
            assert!(test_events("bench-1", &doc).unwrap().is_empty(), "{key}");
        }
        let mut doc = valid;
        doc["void"] = json!(false);
        assert_eq!(test_events("bench-1", &doc).unwrap().len(), 2);
    }

    #[test]
    fn work_credit_uses_size_checks_and_confirmed_faults() {
        let state = scratch("rating-credit");
        let mut future = outcome("future", "landed", -1);
        future["model"] = json!("future");
        let mut medium = outcome("medium", "landed", 0);
        medium["size"] = json!("medium");
        medium["cost_usd"] = json!(0);
        medium["quota_pct"] = json!(0);
        let mut rejected = outcome("rejected", "rejected", 0);
        rejected["cause"] = json!("agent");
        rejected["cause_confirmed"] = json!(true);
        rejected["checked"] = json!(false);
        rejected["cost_usd"] = json!(0);
        rejected["quota_pct"] = json!(0);
        let mut unconfirmed = rejected.clone();
        unconfirmed["run_id"] = json!("unconfirmed");
        unconfirmed["cause_confirmed"] = json!(false);
        ledger(&state, &[future, medium, rejected, unconfirmed]);
        let doc = report(&state);
        assert_eq!(doc["half_life_days"], 14.);
        assert_eq!(doc["ratings"].as_array().unwrap().len(), 1);
        let row = &doc["ratings"][0];
        assert_eq!(row["checked_work"], 2.);
        assert_eq!(row["work"]["tasks"], 2);
        assert_eq!(row["work"]["unclear"], 1);
        assert_eq!(row["work"]["weight"], 2.5);
        assert!(row["per_usd"].is_null() && row["per_quota_pct"].is_null());
    }

    #[test]
    fn labels_use_nonblank_values_and_explicit_model_versions() {
        let first = json!({"agent":"  ","model":" ","model_version":" ","role":"  "});
        let second = json!({"agent":" Codex ","model":" model ","model_version":42,"version":9});
        let unit = Unit::from_rows(&[&first, &second]).unwrap();
        assert_eq!(unit.agent, "Codex");
        assert_eq!(unit.model, "model");
        assert_eq!(unit.version, "42");
        assert_eq!(unit.effort, "unknown");
        assert_eq!(unit.role, "coder");
        assert!(Unit::from_rows(&[&first]).is_none());
        let suite = json!({"agent":"Codex","version":4});
        assert_eq!(Unit::from_rows(&[&suite]).unwrap().version, "unknown");
    }

    #[test]
    fn costs_and_quota_distinguish_zero_from_missing() {
        assert_eq!(amount(&json!({"usd":0}), "usd"), Some(0.));
        assert_eq!(amount(&json!({"usd":-1}), "usd"), None);
        assert_eq!(quota(&json!({"window":"daily","quota_pct":1})), None);
        assert_eq!(
            quota(&json!({"window":"weekly","quota_pct":0,"points":2})),
            Some(0.)
        );
        assert_eq!(
            quota(&json!({"points":2,"quota_after_pct":4,"quota_before_pct":1})),
            Some(2.)
        );
        assert_eq!(
            quota(&json!({"quota_after_pct":4,"quota_before_pct":4})),
            Some(0.)
        );
        assert_eq!(
            quota(&json!({"quota_after_pct":3,"quota_before_pct":4})),
            None
        );
    }

    #[test]
    fn suggestions_only_include_safe_agent_labels_and_known_roles() {
        let prefix = "aeon bench rate --mode benchmark --agent ";
        for name in ["", "-agent", "agent;command", "agent name"] {
            assert_eq!(
                suggestion(Some(name), Some("custom")),
                format!("{prefix}NAME")
            );
        }
        for (input, expected) in [
            ("code", "coder"),
            ("audit", "reviewer"),
            ("auditor", "reviewer"),
            ("review", "reviewer"),
            ("docs", "ui-docs"),
            ("ui", "ui-docs"),
            ("test", "tester"),
        ] {
            assert_eq!(
                suggestion(Some("Agent_1-test"), Some(input)),
                format!("{prefix}Agent_1-test --role {expected}")
            );
        }
    }

    #[test]
    fn change_needs_two_full_windows_and_significance() {
        let state = scratch("rating-change");
        let compare = |n: usize, k: usize, old: usize| {
            let mut events = vec![
                outcome("outside", "landed", 3_024_000),
                outcome("unclear", "failed", 0),
            ];
            for (tag, age, count, passes) in [
                ("w", 604_799, n, k),
                ("p", 604_800, 29, old),
                ("edge", 3_023_999, 1, 0),
            ] {
                for i in 0..count {
                    let mut e = outcome(
                        &format!("{tag}{i}"),
                        if i < passes { "landed" } else { "rejected" },
                        age,
                    );
                    e["agent_fault"] = json!(true);
                    events.push(e);
                }
            }
            ledger(&state, &events);
            report(&state)["ratings"][0]["change"].clone()
        };
        let short = compare(29, 29, 0);
        assert!(short["p"].is_null());
        assert_eq!(short["week"], 29);
        assert_eq!(short["previous_four_weeks"], 30);
        assert_eq!(compare(30, 28, 5)["direction"], "improved");
        assert_eq!(compare(30, 5, 28)["direction"], "declined");
        let near = compare(30, 15, 16);
        assert_eq!(near["direction"], "inconclusive");
        assert!(near["p"].as_f64().unwrap() >= 0.05);
    }
}
