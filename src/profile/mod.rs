// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROFILE: one profile per agent·model from three separate layers:
//! (1) published benchmark results from the planning cache, (2) our A1-BENCH
//! runs, (3) our real work from the ledger. Layers are never mixed; each keeps
//! its own n and date. Nothing here touches the network.

use crate::bounded::{JSONL_MAX, STATE_MAX, read_text};
use crate::market;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

type Check<'a> = (&'a dyn Fn(&Run) -> bool, &'a str, &'a str);
type Tagged = Vec<(Run, BTreeSet<String>)>;

/// Cells with fewer runs than this say "too few runs" and never rank.
pub const MIN_N: u32 = 5;

/// Skill tags from free text (a brief, a branch name) and changed file paths.
pub fn tag_skills(text: &str, paths: &[&str]) -> BTreeSet<String> {
    let mut tags = BTreeSet::new();
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let langs: &[(&[&str], &str)] = &[
        (&[".rs", "cargo", "rust", "clippy"], "lang:rust"),
        (&[".py", "pytest", "python"], "lang:python"),
        (&[".ts", ".js", "javascript", "typescript"], "lang:js"),
        (&[".sh", "bash", "powershell", ".ps1"], "lang:shell"),
    ];
    for (marks, tag) in langs {
        if has(marks) || paths.iter().any(|p| marks.iter().any(|m| p.ends_with(m))) {
            tags.insert((*tag).to_owned());
        }
    }
    let path_has = |f: &dyn Fn(&str) -> bool| paths.iter().any(|p| f(&p.to_lowercase()));
    if has(&["test", "fixture"]) || path_has(&|p| p.contains("test")) {
        tags.insert("test-writing".into());
    }
    if has(&["refactor", "rename", "split ", "extract"]) {
        tags.insert("refactor".into());
    }
    if has(&["fix", "bug", "regression", "crash"]) {
        tags.insert("bug-fix".into());
    }
    if has(&["parse", "parser", "tokeniz", "grammar"]) {
        tags.insert("parsing".into());
    }
    if has(&["css", "svg", "layout", "ui ", " ui", "html", "render"])
        || path_has(&|p| p.ends_with(".css") || p.ends_with(".html"))
    {
        tags.insert("ui-css".into());
    }
    if has(&[
        "kernel", "etw", "linux", "windows", "process", "socket", "wsl", "syscall",
    ]) {
        tags.insert("systems-os".into());
    }
    if has(&["docs", "readme", "document"]) || path_has(&|p| p.ends_with(".md")) {
        tags.insert("docs".into());
    }
    if has(&["review", "audit"]) {
        tags.insert("review".into());
    }
    tags
}

/// Wilson 95% interval for k successes out of n.
pub fn wilson(k: u32, n: u32) -> (f64, f64) {
    if n == 0 {
        return (0.0, 1.0);
    }
    let (k, n, z) = (f64::from(k), f64::from(n), 1.96_f64);
    let p = k / n;
    let d = 1.0 + z * z / n;
    let c = (p + z * z / (2.0 * n)) / d;
    let h = z * ((p * (1.0 - p) + z * z / (4.0 * n)) / n).sqrt() / d;
    ((c - h).max(0.0), (c + h).min(1.0))
}

fn role_name(raw: Option<&str>) -> &'static str {
    match raw {
        Some("test") | Some("tester") => "tester",
        Some("review") | Some("audit") | Some("auditor") => "auditor",
        Some("docs") | Some("ui") | Some("ui-docs") => "ui-docs",
        _ => "coder",
    }
}

#[derive(Default, Clone)]
struct Run {
    agent: String,
    model: String,
    task: String,
    branch: String,
    /// The task's title as recorded with the run (`record event`).
    title: String,
    role: &'static str,
    finished: bool,
    landed: bool,
    wall_s: f64,
    tokens_out: f64,
    rework: u32,
    undo_missed: bool,
    stalled: bool,
    loops: bool,
    no_check: bool,
    empty: bool,
    /// The end record's exit code; 5 = finished with an empty diff.
    exit: Option<i64>,
    ts: String,
}

#[derive(Default)]
struct Tally {
    n: u32,
    landed: u32,
}

impl Tally {
    fn add(&mut self, landed: bool) {
        self.n += 1;
        self.landed += u32::from(landed);
    }
    fn to_json(&self) -> Value {
        if self.n < MIN_N {
            return json!({"n": self.n, "landed": self.landed, "score": null, "note": "too few runs"});
        }
        let (lo, hi) = wilson(self.landed, self.n);
        json!({
            "n": self.n,
            "landed": self.landed,
            "score": round(f64::from(self.landed) / f64::from(self.n)),
            "interval": [round(lo), round(hi)],
        })
    }
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn read_jsonl(dir: &Path) -> io::Result<Vec<Value>> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(out);
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort();
    for f in files {
        for line in read_text(&f, JSONL_MAX)?.lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                out.push(v);
            }
        }
    }
    Ok(out)
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

impl Run {
    // Signals overlap across events. Each flag counts at most once per run.
    fn observe(&mut self, raw: &str) {
        let text = raw.to_ascii_lowercase().replace(['_', '-'], " ");
        for word in text.split(|c: char| !c.is_ascii_alphanumeric()) {
            match word {
                "quiet" | "stall" | "stalls" | "stalled" | "timeout" | "rm9" => self.stalled = true,
                "loop" | "loops" | "looping" => self.loops = true,
                // RM1 is the reasoning loop that exits 5 without an edit.
                "rm1" => {
                    self.loops = true;
                    self.empty = true;
                }
                "rm10" => self.no_check = true,
                _ => {}
            }
        }
        self.stalled |= text.contains("no progress");
        self.empty |= text.contains("empty diff") || text.contains("diff is empty");
        self.undo_missed |= text.contains("undo miss")
            || text.contains("undo survived")
            || text.contains("undo check missed");
        self.no_check |= text.contains("acceptance check output is missing")
            || raw.to_ascii_lowercase().contains("fmt --check") && text.contains("not shown");
    }
}

/// Join ledger events by run_id into runs (start, end, verdict, outcome, notes).
fn runs(events: &[Value]) -> Vec<Run> {
    let mut by: BTreeMap<String, Run> = BTreeMap::new();
    for e in events {
        let Some(id) = s(e, "run_id") else { continue };
        let ev = s(e, "event").unwrap_or_default();
        let r = by.entry(id).or_default();
        if ev != "start" {
            for key in [
                "reason",
                "reasons",
                "signature",
                "remedy",
                "remedy_signature",
                "remedies",
            ] {
                match &e[key] {
                    Value::String(reason) => r.observe(reason),
                    Value::Array(items) => {
                        for reason in items.iter().filter_map(Value::as_str) {
                            r.observe(reason);
                        }
                    }
                    _ => {}
                }
            }
            r.undo_missed |= e["undo"] == "missed"
                || e["undo_survived"] == true
                || e["undo_survived"].as_u64().is_some_and(|n| n > 0);
        }
        match ev.as_str() {
            "start" | "end" => {
                for (k, slot) in [
                    ("agent", &mut r.agent),
                    ("model", &mut r.model),
                    ("task", &mut r.task),
                    ("branch", &mut r.branch),
                    ("title", &mut r.title),
                ] {
                    if let Some(x) = s(e, k) {
                        *slot = x;
                    }
                }
                if e.get("role").is_some_and(|x| !x.is_null()) || ev == "start" {
                    r.role = role_name(e.get("role").and_then(Value::as_str));
                }
                if ev == "end" {
                    r.finished = true;
                    r.exit = e.get("exit").and_then(Value::as_i64);
                    r.ts = s(e, "ts").unwrap_or_default();
                    r.wall_s = e.get("wall_s").and_then(Value::as_f64).unwrap_or(0.0);
                    r.tokens_out = e
                        .pointer("/tokens/out")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    r.empty |= r.exit == Some(5);
                }
            }
            "verdict" => {
                r.empty |= e["outcome"] == "no-op";
                r.rework = r
                    .rework
                    .max(e.get("rework_rounds").and_then(Value::as_u64).unwrap_or(0) as u32);
            }
            "outcome" => {
                r.landed |= s(e, "result").as_deref() == Some("landed");
                r.rework = r
                    .rework
                    .max(e.get("rework_rounds").and_then(Value::as_u64).unwrap_or(0) as u32);
            }
            _ => {}
        }
    }
    by.into_values()
        .map(|mut r| {
            r.agent = crate::report::hourly::agent_name(&r.agent);
            r
        })
        .filter(|r| r.finished && !r.agent.is_empty())
        .collect()
}

fn failure_modes(rs: &[&Run]) -> (Value, Vec<String>) {
    let mut counts = json!({});
    let n = rs.len();
    let mut out = Vec::new();
    let checks: [Check; 5] = [
        (&|r| r.stalled, "stalls", "stalls with no progress"),
        (&|r| r.loops, "loops", "loops in reasoning"),
        (
            &|r| r.no_check,
            "skipped_checks",
            "skips fmt or the acceptance check",
        ),
        (&|r| r.empty, "empty_diffs", "finishes with an empty diff"),
        (
            &|r| r.undo_missed,
            "undo_misses",
            "tests miss the undo check",
        ),
    ];
    for (f, key, words) in checks {
        let k = rs.iter().filter(|r| f(r)).count();
        counts[key] = json!(k);
        if k >= 2 && k * 5 >= n {
            out.push(format!("{words} ({k} of {n} runs)"));
        }
    }
    (counts, out)
}

fn skill_name(tag: &str) -> &str {
    match tag {
        "lang:rust" => "Rust",
        "lang:python" => "Python",
        "lang:js" => "JavaScript and TypeScript",
        "lang:shell" => "shell scripting",
        "test-writing" => "writing tests",
        "refactor" => "refactoring",
        "bug-fix" => "fixing bugs",
        "ui-css" => "user interfaces and CSS",
        "systems-os" => "systems programming",
        "docs" => "documentation",
        other => other,
    }
}

fn layer3(events: &[Value], agent: Option<&str>) -> BTreeMap<(String, String), Value> {
    let all = runs(events);
    let mut groups: BTreeMap<(String, String), Tagged> = BTreeMap::new();
    for r in all {
        if agent
            .is_some_and(|a| !crate::report::hourly::agent_name(a).eq_ignore_ascii_case(&r.agent))
        {
            continue;
        }
        // Skills come from what the run itself recorded; Aeon reads no briefs.
        let text = format!("{} {}", r.title, r.branch);
        let tags = tag_skills(&text, &[]);
        groups
            .entry((r.agent.clone(), r.model.clone()))
            .or_default()
            .push((r, tags));
    }
    let mut out = BTreeMap::new();
    for (key, rs) in groups {
        let mut all = Tally::default();
        let mut skills: BTreeMap<String, Tally> = BTreeMap::new();
        let mut roles: BTreeMap<&str, Tally> = BTreeMap::new();
        let (mut wall, mut tok, mut rework) = (0.0, 0.0, 0u32);
        for (r, tags) in &rs {
            all.add(r.landed);
            roles.entry(r.role).or_default().add(r.landed);
            for t in tags {
                skills.entry(t.clone()).or_default().add(r.landed);
            }
            wall += r.wall_s;
            tok += r.tokens_out;
            rework += r.rework;
        }
        let ranked: Vec<(&String, f64)> = skills
            .iter()
            .filter(|(_, t)| t.n >= MIN_N)
            .map(|(k, t)| (k, f64::from(t.landed) / f64::from(t.n)))
            .collect();
        let best = ranked.iter().map(|(_, score)| *score).reduce(f64::max);
        let worst = ranked.iter().map(|(_, score)| *score).reduce(f64::min);
        let describe = |score: f64| {
            let names = ranked
                .iter()
                .filter(|(_, s)| *s == score)
                .map(|(tag, _)| skill_name(tag))
                .collect::<Vec<_>>();
            format!("{} ({:.0}% landed)", names.join(", "), score * 100.0)
        };
        let refs: Vec<&Run> = rs.iter().map(|(r, _)| r).collect();
        let (counts, modes) = failure_modes(&refs);
        let per_landed = |x: f64| (all.landed > 0).then(|| round(x / f64::from(all.landed)));
        out.insert(
            key,
            json!({
                "overall": all.to_json(),
                "skills": skills.iter().map(|(k, t)| (k.clone(), t.to_json())).collect::<serde_json::Map<_, _>>(),
                "roles": roles.iter().map(|(k, t)| ((*k).to_owned(), t.to_json())).collect::<serde_json::Map<_, _>>(),
                "strongest": best.map(describe),
                "weakest": worst.filter(|s| Some(*s) != best).map(describe),
                "failure_counts": counts,
                "failure_modes": modes,
                "rework_rounds": rework,
                "minutes_per_landed": per_landed(wall / 60.0),
                "tokens_out_per_landed": per_landed(tok),
                "usd_per_landed": null,
                "recent": crate::prompt::tiers::measure(&refs.iter().map(|r| (r.ts.as_str(), r.landed, r.exit == Some(5))).collect::<Vec<_>>()).to_json(),
            }),
        );
    }
    out
}

/// The id a benchmark would use: the ledger id without the router prefix.
fn bare_model(model: &str) -> String {
    let m = model.strip_prefix("openrouter/").unwrap_or(model);
    let m = m.rsplit('/').next().unwrap_or(m);
    m.split(':').next().unwrap_or(m).to_lowercase()
}

fn latest(dir: &Path) -> Option<(String, Value)> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let f = files.pop()?;
    let date = f.file_stem()?.to_string_lossy().into_owned();
    Some((
        date,
        serde_json::from_str(&read_text(&f, STATE_MAX).ok()?).ok()?,
    ))
}

fn published_metric(rows: Vec<market::BenchmarkRow>) -> Option<Value> {
    let date = rows.first()?.date.to_string();
    let mut result = json!({"as_of":date,"results":{}});
    if let Some(row) = market::overall(&rows) {
        result["results"]["overall"] = json!(round(row.value));
        result["n"] = json!(row.n);
    }
    let mut categories = BTreeMap::<String, (f64, u64)>::new();
    for row in rows {
        let score = row.value;
        if let Some(name) = row.category {
            let count = u64::from(row.n.unwrap_or(1));
            let (sum, total) = categories.entry(name).or_default();
            *sum += score * count as f64;
            *total += count;
        }
    }
    for (name, (sum, n)) in categories {
        result["results"]["categories"][name] =
            json!({"score":round(sum/n as f64),"n":n,"as_of":date});
    }
    Some(result)
}

/// Layer 1: exact-id matches only; a near-named model is never substituted.
fn layer1(dir: &Path, model: &str, map: &Value) -> Value {
    let id = bare_model(model);
    let mut out = serde_json::Map::new();
    if id.is_empty() {
        return Value::Object(out);
    }
    if let Some((date, v)) = latest(&dir.join("aider")) {
        let body = v.get("body").and_then(Value::as_str).unwrap_or("");
        let mut hit = None;
        for block in body.split("\n- ") {
            let field = |k: &str| {
                block.lines().find_map(|l| {
                    l.trim()
                        .trim_start_matches("- ")
                        .strip_prefix(k)
                        .map(|x| x.trim().to_owned())
                })
            };
            if field("model:").is_some_and(|m| m.to_lowercase() == id) {
                hit = field("pass_rate_2:").and_then(|p| p.parse::<f64>().ok());
            }
        }
        out.insert(
            "aider_polyglot".into(),
            cell(date, hit.map(|p| json!({"overall": p / 100.0}))),
        );
    }

    let key = model
        .strip_prefix("openrouter/")
        .unwrap_or(model)
        .split(':')
        .next()
        .unwrap_or_default();
    let pins = map.get(model).or_else(|| map.get(key)).unwrap_or(&map[&id]);
    let day = chrono::NaiveDate::MAX;
    for (name, (rows, _)) in [
        (
            "terminal_bench",
            market::terminal_bench::rows(dir, day, pins),
        ),
        ("metr_time_horizon_min", market::metr::rows(dir, day, pins)),
    ] {
        if let Some(metric) = published_metric(rows) {
            out.insert(name.into(), metric);
        }
    }
    if let Some((date, v)) = latest(&dir.join("swebench")) {
        let hit = v.get("rates").and_then(|r| r.get(&id)).cloned();
        out.insert("swebench_verified".into(), cell(date, hit));
    }
    Value::Object(out)
}

fn cell(date: String, v: Option<Value>) -> Value {
    match v {
        Some(v) => json!({"as_of": date, "results": v}),
        None => json!({"as_of": date, "results": null, "note": "no data yet"}),
    }
}

/// Layer 2: A1-BENCH result lines {agent, model, skills, size, pass}.
fn layer2(events: &[Value], agent: &str, model: &str) -> Value {
    let mut skills: BTreeMap<String, Tally> = BTreeMap::new();
    for e in events {
        if s(e, "agent")
            .map(|a| crate::report::hourly::agent_name(&a))
            .as_deref()
            != Some(agent)
            || s(e, "model").as_deref() != Some(model)
        {
            continue;
        }
        let pass = e.get("pass").and_then(Value::as_bool).unwrap_or(false);
        for t in e
            .get("skills")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(t) = t.as_str() {
                skills.entry(t.to_owned()).or_default().add(pass);
            }
        }
    }
    if skills.is_empty() {
        return json!({"note": "no data yet"});
    }
    json!({"skills": skills.iter().map(|(k, t)| (k.clone(), t.to_json())).collect::<serde_json::Map<_, _>>()})
}

pub struct Inputs {
    pub ledger: PathBuf,
    pub benchmarks: PathBuf,
    pub bench: PathBuf,
}

/// Every profile, the routing suggestions and the brief's heat table.
pub fn build(inp: &Inputs, agent: Option<&str>) -> io::Result<Value> {
    build_with(inp, agent, crate::report::hourly::RETIRED)
}

/// [`build`] against a given retired roster: with no agent named, retired
/// agents leave the profiles, routing and heat table; naming one still reads
/// its history.
pub fn build_with(inp: &Inputs, agent: Option<&str>, retired: &[&str]) -> io::Result<Value> {
    let events = read_jsonl(&inp.ledger)?;
    let bench = read_jsonl(&inp.bench)?;
    let mut l3 = layer3(&events, agent);
    if agent.is_none() {
        l3.retain(|(a, _), _| !crate::report::hourly::is_retired(a, retired));
    }
    // T624: each agent's calibration, probation and gains (tuning-state.json).
    let tune = inp
        .ledger
        .parent()
        .map_or_else(|| json!({"rows": []}), crate::prompt::tune::summary);
    let tune_of = |a: &str, m: &str| {
        tune["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| {
                r["agent"]
                    .as_str()
                    .is_some_and(|x| x.eq_ignore_ascii_case(a))
                    && r["model"] == m
            })
            .cloned()
            .unwrap_or(Value::Null)
    };
    let coding = market::coding_map(&inp.benchmarks).unwrap_or_default();
    let mut profiles = Vec::new();
    for ((a, m), work) in &l3 {
        let recent = &work["recent"];
        profiles.push(json!({
            "agent": a,
            "model": m,
            "tier": recent["tier"],
            "landed_rate": recent["landed_rate"],
            "empty_diff_rate": recent["empty_diff_rate"],
            "n": recent["n"],
            "tune": tune_of(a, m),
            "published": layer1(&inp.benchmarks, m,&coding),
            "bench": layer2(&bench, a, m),
            "work": work,
        }));
    }
    let mut brief = heat(&l3);
    brief["tune"] = tune["rows"].clone();
    // Per configuration (agent·model·effort·temperature) and task type,
    // calibration and real work apart; routing by cost per pass.
    let mut outcomes = ledger_outcomes(&events);
    if let Some(root) = inp.ledger.parent() {
        outcomes.extend(calibration_outcomes(&crate::store::calibration(root)));
    }
    let configs = config_profile(&outcomes);
    let config_routing = config_routing(&configs, crate::prompt::pid::DEFAULT_SETPOINT);
    Ok(json!({
        "profiles": profiles,
        "routing": routing(&l3),
        "configs": configs,
        "config_routing": config_routing,
        "brief": brief,
    }))
}

/// Per skill, agents with n >= MIN_N ranked by the interval's lower bound.
/// Suggestions only: `approved` stays false until the owner sets it.
pub fn routing(l3: &BTreeMap<(String, String), Value>) -> Value {
    let mut by: BTreeMap<String, Vec<(f64, String)>> = BTreeMap::new();
    for ((a, m), w) in l3 {
        for (skill, t) in w["skills"].as_object().into_iter().flatten() {
            if t["n"].as_u64().is_some_and(|n| n >= u64::from(MIN_N))
                && let Some(lo) = t.pointer("/interval/0").and_then(Value::as_f64)
            {
                by.entry(skill.clone())
                    .or_default()
                    .push((lo, format!("{a}·{m}")));
            }
        }
    }
    let prefer: serde_json::Map<String, Value> = by
        .into_iter()
        .map(|(k, mut v)| {
            v.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
            (k, json!(v.into_iter().map(|(_, a)| a).collect::<Vec<_>>()))
        })
        .collect();
    json!({
        "approved": false,
        "note": "suggested preferences; take effect only after the owner approves them, after a full role-rotation cycle",
        "prefer": prefer,
    })
}

/// Read a skill's effective order from routing.json. Missing or malformed
/// approval leaves the scheduler's default order untouched.
pub fn approved_preferences<'a>(routing: &'a Value, skill: &str) -> Vec<&'a str> {
    if routing["approved"] != true {
        return Vec::new();
    }
    routing["prefer"][skill]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The Profiles slide: skill × agent; cells with n < MIN_N say "too few runs".
pub fn heat(l3: &BTreeMap<(String, String), Value>) -> Value {
    let agents: Vec<String> = l3.keys().map(|(a, m)| format!("{a}·{m}")).collect();
    let skills: BTreeSet<String> = l3
        .values()
        .flat_map(|w| {
            w["skills"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, _)| k.clone())
        })
        .collect();
    let rows: Vec<Value> = skills
        .iter()
        .map(|sk| {
            let cells: Vec<Value> = l3
                .values()
                .map(|w| match w["skills"].get(sk) {
                    Some(t) if !t["score"].is_null() => json!({"score": t["score"], "n": t["n"]}),
                    Some(t) => json!({"n": t["n"], "text": "too few runs"}),
                    None => json!({"n": 0, "text": "too few runs"}),
                })
                .collect();
            json!({"skill": sk, "cells": cells})
        })
        .collect();
    json!({"title": "Profiles", "agents": agents, "rows": rows})
}

/// `aeon profile [--agent X] [--root DIR] [--routing FILE] [--brief FILE] --json`
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let bad = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected profile [--agent X] [--root DIR] [--routing FILE] [--brief FILE] --json",
        )
    };
    let mut args = args.into_iter();
    let (mut agent, mut root, mut json_flag) = (None, crate::store::default_root(), false);
    let (mut routing_out, mut brief_out) = (None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => json_flag = true,
            Some("--agent") => {
                agent = Some(args.next().ok_or_else(bad)?.to_string_lossy().into_owned())
            }
            Some("--root") => root = args.next().ok_or_else(bad)?.into(),
            Some("--routing") => routing_out = Some(PathBuf::from(args.next().ok_or_else(bad)?)),
            Some("--brief") => brief_out = Some(PathBuf::from(args.next().ok_or_else(bad)?)),
            _ => return Err(bad()),
        }
    }
    if !json_flag {
        return Err(bad());
    }
    let inp = Inputs {
        ledger: crate::store::ledger_dir(&root),
        benchmarks: crate::store::benchmarks(&root),
        bench: crate::store::bench(&root),
    };
    let v = build(&inp, agent.as_deref())?;
    if let Some(p) = routing_out {
        fs::write(p, crate::canonical::to_vec_pretty(&v["routing"])?)?;
    }
    if let Some(p) = brief_out {
        fs::write(p, crate::canonical::to_vec_pretty(&v["brief"])?)?;
    }
    Ok(crate::canonical::to_string_pretty(&v)?)
}

/// Per-configuration profile (owner, 2026-12-18): the unit is
/// agent·model·effort (·temperature where set); per task type (the T805
/// tags: language, area, size) and per layer (`calibration` or `real`, kept
/// apart with their own n and newest date): pass rate with its Wilson
/// interval, cost per pass, minutes per pass and failure modes. Cells under
/// `MIN_N` say "too few runs" and are never filled in or ranked.
///
/// Each outcome: `{agent, model, effort, temperature, layer, task_type,
/// pass, usd, minutes, failure, ts}`.
pub fn config_profile(outcomes: &[Value]) -> Vec<Value> {
    type Key = (String, String, String);
    #[derive(Default)]
    struct Cell {
        n: u32,
        k: u32,
        usd: f64,
        minutes: f64,
        failures: BTreeMap<String, u32>,
        newest: String,
    }
    let mut cells: BTreeMap<Key, Cell> = BTreeMap::new();
    for o in outcomes {
        let config = format!(
            "{}|{}|{}|{}",
            o["agent"].as_str().unwrap_or("?"),
            o["model"].as_str().unwrap_or("?"),
            o["effort"].as_str().unwrap_or("default"),
            o["temperature"]
                .as_f64()
                .map_or("default".to_owned(), |t| t.to_string())
        );
        let key = (
            o["layer"].as_str().unwrap_or("real").to_owned(),
            o["task_type"].as_str().unwrap_or("untagged").to_owned(),
            config,
        );
        let c = cells.entry(key).or_default();
        c.n += 1;
        c.k += u32::from(o["pass"] == true);
        c.usd += o["usd"].as_f64().unwrap_or(0.0);
        c.minutes += o["minutes"].as_f64().unwrap_or(0.0);
        if o["pass"] != true {
            let f = o["failure"].as_str().unwrap_or("failed").to_owned();
            *c.failures.entry(f).or_insert(0) += 1;
        }
        let ts = o["ts"].as_str().unwrap_or("");
        if ts > c.newest.as_str() {
            c.newest = ts.to_owned();
        }
    }
    cells
        .into_iter()
        .map(|((layer, task_type, config), c)| {
            let base = json!({"layer": layer, "task_type": task_type, "config": config,
                              "n": c.n, "newest": c.newest});
            if c.n < MIN_N {
                let mut v = base;
                v["note"] = json!("too few runs");
                return v;
            }
            let (lo, hi) = wilson(c.k, c.n);
            let mut v = base;
            v["passed"] = json!(c.k);
            v["pass_rate"] = json!(f64::from(c.k) / f64::from(c.n));
            v["ci95"] = json!([lo, hi]);
            v["cost_per_pass"] = json!((c.k > 0).then(|| c.usd / f64::from(c.k)));
            v["minutes_per_pass"] = json!((c.k > 0).then(|| c.minutes / f64::from(c.k)));
            v["failures"] = json!(c.failures);
            v
        })
        .collect()
}

/// Routing by task type: configurations whose low end meets the setpoint
/// less the tier margin, cheapest per pass first; the real layer decides
/// where it has such a cell, else calibration. Not approved until the
/// owner says so (routing.json `approved`).
pub fn config_routing(cells: &[Value], setpoint: f64) -> Value {
    let mut prefer = serde_json::Map::new();
    let types: BTreeSet<&str> = cells
        .iter()
        .filter_map(|c| c["task_type"].as_str())
        .collect();
    for t in types {
        for layer in ["real", "calibration"] {
            let mut ok: Vec<&Value> = cells
                .iter()
                .filter(|c| c["task_type"] == t && c["layer"] == layer)
                .filter(|c| {
                    c["ci95"][0]
                        .as_f64()
                        .is_some_and(|lo| lo >= setpoint - crate::prompt::tune::MARGIN)
                })
                .filter(|c| c["cost_per_pass"].is_number())
                .collect();
            if ok.is_empty() {
                continue;
            }
            ok.sort_by(|a, b| {
                let c = |v: &Value| v["cost_per_pass"].as_f64().unwrap_or(f64::INFINITY);
                c(a).total_cmp(&c(b))
            });
            prefer.insert(
                t.to_owned(),
                json!({"layer": layer, "order": ok.iter().map(|c| c["config"].clone()).collect::<Vec<_>>()}),
            );
            break;
        }
    }
    json!({"approved": false, "setpoint": setpoint, "prefer": prefer})
}

/// Real-work outcomes for [`config_profile`] from the ledger: each run's
/// start/end (agent, model, effort, temperature, duration, usd, branch,
/// task) joined with its final outcome; one outcome per T805 skill tag of
/// the run (branch and task text), `untagged` when none.
pub fn ledger_outcomes(events: &[Value]) -> Vec<Value> {
    let mut runs: BTreeMap<String, Value> = BTreeMap::new();
    for e in events {
        let Some(id) = e["run_id"].as_str() else {
            continue;
        };
        let r = runs.entry(id.to_owned()).or_insert_with(|| json!({}));
        match e["event"].as_str() {
            Some("start" | "end") if e["calibration"] != true => {
                for k in [
                    "agent",
                    "model",
                    "effort",
                    "temperature",
                    "branch",
                    "task",
                    "ts",
                    "usd",
                    "duration_s",
                ] {
                    if !e[k].is_null() {
                        r[k] = e[k].clone();
                    }
                }
                if e["event"] == "end" {
                    r["reason"] = e["reason"].clone();
                }
            }
            Some("outcome") => r["result"] = e["result"].clone(),
            _ => {}
        }
    }
    let mut out = vec![];
    for r in runs.values() {
        let (Some(result), Some(_)) = (r["result"].as_str(), r["agent"].as_str()) else {
            continue;
        };
        if matches!(result, "held" | "pending") {
            continue;
        }
        let text = format!(
            "{} {}",
            r["branch"].as_str().unwrap_or(""),
            r["task"].as_str().unwrap_or("")
        );
        let mut tags: Vec<String> = tag_skills(&text, &[]).into_iter().collect();
        if tags.is_empty() {
            tags.push("untagged".into());
        }
        for t in tags {
            out.push(json!({"agent": crate::report::hourly::agent_name(r["agent"].as_str().unwrap_or("")),
                "model": r["model"], "effort": r["effort"], "temperature": r["temperature"],
                "layer": "real", "task_type": t, "pass": result == "landed",
                "usd": r["usd"], "minutes": r["duration_s"].as_f64().map(|s| s / 60.0),
                "failure": (result != "landed").then(|| result.to_owned()), "ts": r["ts"]}));
        }
    }
    out
}

/// Calibration outcomes for [`config_profile`]: judged attempts of every
/// bench result under `dir` (data/calibration), tagged like real work.
pub fn calibration_outcomes(dir: &Path) -> Vec<Value> {
    let mut out = vec![];
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    // Void results never count. Per agent·model·suite only the newest harness
    // fingerprint is used (older harnesses measured something else), each
    // attempt once (a resumed pass repeats its judged attempts).
    let mut docs: Vec<Value> = entries
        .flatten()
        .filter_map(|e| read_text(&e.path().join("result.json"), STATE_MAX).ok())
        .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|d| d["void"].is_null() || d["void"] == false)
        .collect();
    docs.sort_by_key(|d| d["timestamp"].as_u64().unwrap_or(0));
    let mut newest: std::collections::HashMap<String, String> = Default::default();
    for d in &docs {
        newest.insert(
            format!("{}|{}|{}", d["agent"], d["model"], d["suite"]),
            crate::bench::fingerprint_key(d),
        );
    }
    let mut seen = std::collections::HashSet::new();
    for doc in docs {
        if newest.get(&format!(
            "{}|{}|{}",
            doc["agent"], doc["model"], doc["suite"]
        )) != Some(&crate::bench::fingerprint_key(&doc))
        {
            continue;
        }
        for a in doc["attempts"].as_array().into_iter().flatten() {
            if !a["harness"].is_null() {
                continue;
            }
            if let Some(id) = a["run_id"].as_str()
                && !seen.insert(id.to_owned())
            {
                continue;
            }
            let lang = a["language"].as_str().unwrap_or("");
            let mark = match lang {
                "rust" => ".rs",
                "python" => ".py",
                "shell" => ".sh",
                _ => "",
            };
            let text = format!(
                "{} {} {}",
                a["task"].as_str().unwrap_or(""),
                a["skill"].as_str().unwrap_or(""),
                mark
            );
            let mut tags: Vec<String> = tag_skills(&text, &[]).into_iter().collect();
            if tags.is_empty() {
                tags.push("untagged".into());
            }
            let failure = if a["pass"] == true {
                None
            } else if a["outside_scope"] == true {
                Some("outside_scope")
            } else if a["test_only"] == true {
                Some("test_only")
            } else if a["timeout"] == true {
                Some("timeout")
            } else {
                Some("failed")
            };
            for t in tags {
                out.push(json!({"agent": doc["agent"], "model": doc["model"],
                    "effort": a["effort"].as_str().or(doc["effort"].as_str()),
                    "temperature": doc["temperature"], "layer": "calibration", "task_type": t,
                    "pass": a["pass"] == true, "usd": a["usd"], "minutes": a["wall_minutes"],
                    "failure": failure, "ts": doc["timestamp"].as_u64().map(|t| t.to_string())}));
            }
        }
    }
    out
}
