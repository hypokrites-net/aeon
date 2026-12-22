// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROMPT scaffolding controller (T623, reworked T661).
//! Per agent·model a gentle loop holds a setpoint: a target landed rate
//! (default 0.7, a floor) or the ledger's L/10¢. Only *judged* runs count
//! (a final outcome: landed, failed, rejected, dropped, superseded, done;
//! never one still held for review), indexed by run id, read from the live
//! ledger and its archive. The measure is the newest `WINDOW_MAX` judged
//! runs dispatched at the current level (start time after the level was
//! set); nothing moves before `WINDOW_MIN` are in, and the next decision
//! waits for `WINDOW_MIN` runs judged after the last one's. The landed rate is
//! stratified by task scope (each scope weighted by its share of all the
//! agent·model's judged runs), so a level change that shifts the task mix
//! does not move it. A level moves one step, only when the Wilson 95%
//! interval excludes the setpoint (and the PID push reaches `STEP_AT`):
//! below it = more scaffolding; above it = less, only when the lower level
//! is not known to cost more per landed run (0.7 is a floor, not a target).
//! The output is a scaffolding level 0-10, mapped in one table ([`LEVELS`])
//! to template settings and so to a tier. The loop is frozen during a tune
//! probation; `prompt set --level N [--model M]` freezes it (per model with
//! `--model`) until `--clear`.

use super::ab;
use super::compile::tier_for_level;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

pub const DEFAULT_SETPOINT: f64 = 0.7;
/// Judged runs a decision needs at the current level.
pub const WINDOW_MIN: usize = 20;
/// The newest judged runs a decision reads.
pub const WINDOW_MAX: usize = 30;
pub const DEAD_BAND: f64 = 0.05;
/// EWMA weight of each new run.
pub const ALPHA: f64 = 0.3;
pub const KP: f64 = 3.0;
pub const KI: f64 = 0.5;
pub const KD: f64 = 0.5;
/// |integral| bound.
pub const I_MAX: f64 = 0.6;
/// |output| a push needs to count as a step.
pub const STEP_AT: f64 = 0.5;
pub const MAX_LEVEL: u8 = 10;

/// Controller gains for one agent·model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gains {
    pub kp: f64,
    pub ki: f64,
    pub kd: f64,
}

impl Default for Gains {
    fn default() -> Self {
        Gains {
            kp: KP,
            ki: KI,
            kd: KD,
        }
    }
}

impl Gains {
    fn coefficient(v: &Value) -> Option<f64> {
        v.as_f64().filter(|x| x.is_finite() && *x >= 0.0)
    }

    /// Parse partial overrides, filling individual gaps with defaults.
    pub fn from_json(v: &Value) -> Gains {
        Gains {
            kp: Self::coefficient(&v["kp"]).unwrap_or(KP),
            ki: Self::coefficient(&v["ki"]).unwrap_or(KI),
            kd: Self::coefficient(&v["kd"]).unwrap_or(KD),
        }
    }

    /// Stored calibrations must be complete. The current tuner also writes
    /// a per-model map at agent level and a flat snapshot under tune.gains.
    fn stored(a: &Value, model: &str) -> Result<Self, &'static str> {
        let (v, path) = if let Some(v) = a["tune"]["gains"].get(model) {
            (v, "tune.gains")
        } else if let Some(v) = a["gains"].get(model) {
            (v, "gains")
        } else {
            return Ok(Self::default());
        };
        Ok(Self {
            kp: Self::coefficient(&v["kp"]).ok_or(path)?,
            ki: Self::coefficient(&v["ki"]).ok_or(path)?,
            kd: Self::coefficient(&v["kd"]).ok_or(path)?,
        })
    }

    pub fn to_json(self) -> Value {
        json!({"kp": self.kp, "ki": self.ki, "kd": self.kd})
    }
}

/// What a level means for the compiled prompt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub scope: &'static str,
    pub code_included: bool,
    pub example: bool,
    pub edit_format: &'static str,
    pub reasoning_budget: &'static str,
    pub task_size: &'static str,
}

const fn s(
    scope: &'static str,
    code_included: bool,
    example: bool,
    edit_format: &'static str,
    reasoning_budget: &'static str,
    task_size: &'static str,
) -> Settings {
    Settings {
        scope,
        code_included,
        example,
        edit_format,
        reasoning_budget,
        task_size,
    }
}

/// The one level table: 0 = the bare brief, 10 = most scaffolding.
pub const LEVELS: [Settings; 11] = [
    s("repo", false, false, "free", "low", "large"),
    s("repo", false, false, "free", "medium", "large"),
    s("module", false, false, "free", "medium", "large"),
    s("module", false, false, "diff", "medium", "medium"),
    s("module", true, false, "diff", "medium", "medium"),
    s("file", true, false, "diff", "medium", "medium"),
    s("file", true, true, "diff", "high", "medium"),
    s("file", true, true, "search-replace", "high", "small"),
    s("function", true, true, "search-replace", "high", "small"),
    s("function", true, true, "whole-function", "high", "small"),
    s("function", true, true, "whole-function", "max", "small"),
];

pub fn settings_json(level: u8) -> Value {
    let x = LEVELS[usize::from(level.min(MAX_LEVEL))];
    json!({"level": level, "tier": tier_for_level(level).name(), "scope": x.scope,
           "code_included": x.code_included, "example": x.example, "edit_format": x.edit_format,
           "reasoning_budget": x.reasoning_budget, "task_size": x.task_size})
}

/// Outcomes that judge a run for good. Anything else (`held`, a run still
/// awaiting review) is not counted yet; the newest outcome of a run wins, so
/// a revised judgement replaces the earlier one.
pub const FINAL: [&str; 6] = [
    "landed",
    "failed",
    "rejected",
    "dropped",
    "superseded",
    "done",
];

/// One judged run.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: String,
    /// Dispatch time: the start record's ts, else the end's.
    pub start: String,
    pub landed: bool,
    /// Landed lines as L/10¢ counts them (code + 0.5 × test; alive at the
    /// newest survival check when records.db has one); 0 when not landed.
    pub lines: f64,
    /// The run's cost; None = unknown (never taken as $0).
    pub usd: Option<f64>,
    /// The task scope of the run's prompt class ("?" when unrecorded).
    pub scope: String,
    /// The scaffolding level the prompt was compiled at, when recorded.
    pub level: Option<u8>,
}

/// Judged runs per (agent, model), by dispatch time then run id.
pub type Runs = BTreeMap<(String, String), Vec<Run>>;

/// [`judged_runs_with`] without survival data.
pub fn judged_runs(events: &[Value]) -> Runs {
    judged_runs_with(events, &BTreeMap::new())
}

/// Judged runs from run records, joined by run id. `alive` (run id ->
/// weighted lines alive, from `ledger::report::alive_by_run`) replaces a
/// landing's outcome lines when present.
pub fn judged_runs_with(events: &[Value], alive: &BTreeMap<String, f64>) -> Runs {
    #[derive(Default)]
    struct R {
        agent: String,
        model: String,
        start: String,
        end: String,
        finished: bool,
        result: Option<String>,
        out_lines: Option<f64>,
        end_lines: f64,
        usd: Option<f64>,
        scope: Option<String>,
        level: Option<u8>,
    }
    let mut by: BTreeMap<String, R> = BTreeMap::new();
    for e in events {
        let Some(id) = e.get("run_id").and_then(Value::as_str) else {
            continue;
        };
        let r = by.entry(id.to_owned()).or_default();
        let s = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_owned);
        let n = |k: &str| e.get(k).and_then(Value::as_f64);
        match s("event").as_deref().unwrap_or("") {
            ev @ ("start" | "end") => {
                if let Some(a) = s("agent") {
                    r.agent = a;
                }
                if let Some(m) = s("model") {
                    r.model = m;
                }
                if let Some(c) = s("prompt_class")
                    && let Some(sc) = c.split('/').nth(1)
                {
                    r.scope = Some(sc.to_owned());
                }
                let lv = e.get("prompt_level").and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|x| x.parse().ok()))
                });
                if let Some(l) = lv {
                    r.level = Some(l.min(u64::from(MAX_LEVEL)) as u8);
                }
                if ev == "start" {
                    r.start = s("ts").unwrap_or_default();
                } else {
                    r.finished = true;
                    r.end = s("ts").unwrap_or_default();
                    r.usd = n("usd");
                    r.end_lines =
                        n("lines_added").unwrap_or(0.0) + n("lines_deleted").unwrap_or(0.0);
                }
            }
            "outcome" => {
                if let Some(x) = s("result") {
                    r.result = Some(x);
                }
                r.out_lines = match (n("code_lines"), n("test_lines")) {
                    (Some(c), Some(t)) if c + t > 0.0 => {
                        Some(c + crate::ledger::report::TEST_WEIGHT * t)
                    }
                    _ => n("landed_added")
                        .zip(n("landed_removed"))
                        .map(|(a, d)| a + d)
                        .or(r.out_lines),
                };
            }
            _ => {}
        }
    }
    let mut out: Runs = BTreeMap::new();
    for (id, r) in by {
        let Some(result) = r.result.filter(|x| FINAL.contains(&x.as_str())) else {
            continue;
        };
        if !r.finished || r.agent.is_empty() {
            continue;
        }
        let landed = result == "landed";
        let lines = if landed {
            alive
                .get(&id)
                .copied()
                .or(r.out_lines)
                .unwrap_or(r.end_lines)
        } else {
            0.0
        };
        let start = if r.start.is_empty() { r.end } else { r.start };
        out.entry((crate::report::hourly::agent_name(&r.agent), r.model))
            .or_default()
            .push(Run {
                id,
                start,
                landed,
                lines,
                usd: r.usd,
                scope: r.scope.unwrap_or_else(|| "?".into()),
                level: r.level,
            });
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| (&a.start, &a.id).cmp(&(&b.start, &b.id)));
    }
    out
}

/// The newest `WINDOW_MAX` runs dispatched after `since` (empty = all) at
/// `level` (runs that recorded no level count).
pub fn window<'a>(list: &'a [Run], since: &str, level: u8) -> Vec<&'a Run> {
    let mut w: Vec<&Run> = list
        .iter()
        .filter(|r| since.is_empty() || r.start.as_str() > since)
        .filter(|r| r.level.is_none_or(|l| l == level))
        .collect();
    let skip = w.len().saturating_sub(WINDOW_MAX);
    w.drain(..skip);
    w
}

/// The window's landed rate stratified by task scope: each scope's rate
/// weighted by its share of `all` (the agent·model's judged runs).
pub fn stratified_rate(win: &[&Run], all: &[Run]) -> f64 {
    let mut share: BTreeMap<&str, f64> = BTreeMap::new();
    for r in all {
        *share.entry(r.scope.as_str()).or_default() += 1.0;
    }
    let mut cell: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    for r in win {
        let c = cell.entry(r.scope.as_str()).or_default();
        c.0 += f64::from(u8::from(r.landed));
        c.1 += 1.0;
    }
    let (mut num, mut den) = (0.0, 0.0);
    for (s, (k, n)) in cell {
        let w = share.get(s).copied().unwrap_or(1.0);
        num += w * k / n;
        den += w;
    }
    if den > 0.0 { num / den } else { 0.0 }
}

/// A window's figure and its 95% interval (None = unknown).
#[derive(Clone, Debug, PartialEq)]
pub struct Measure {
    pub value: Option<f64>,
    pub ci: Option<(f64, f64)>,
}

/// Landed: the stratified rate with a Wilson interval. Lines per dime: the
/// ledger's L/10¢ over the window (Σ lines / (Σ usd × 10)) with a
/// ratio-estimator interval; any run of unknown cost makes it unknown.
pub fn measure(win: &[&Run], all: &[Run], metric: Metric) -> Measure {
    let n = win.len();
    if n == 0 {
        return Measure {
            value: None,
            ci: None,
        };
    }
    match metric {
        Metric::Landed => {
            let p = stratified_rate(win, all);
            let k = (p * n as f64).round() as u32;
            Measure {
                value: Some(p),
                ci: Some(crate::profile::wilson(k, n as u32)),
            }
        }
        Metric::LinesPerDime => {
            let Some(usd) = win.iter().map(|r| r.usd).sum::<Option<f64>>() else {
                return Measure {
                    value: None,
                    ci: None,
                };
            };
            let lines: f64 = win.iter().map(|r| r.lines).sum();
            let Some(ratio) = crate::ledger::report::per_10c(lines, usd) else {
                return Measure {
                    value: None,
                    ci: None,
                };
            };
            let ybar = usd * 10.0 / n as f64;
            let ci = (n > 1).then(|| {
                let ss: f64 = win
                    .iter()
                    .map(|r| (r.lines - ratio * r.usd.unwrap_or(0.0) * 10.0).powi(2))
                    .sum();
                let se = (ss / (n * (n - 1)) as f64).sqrt() / ybar;
                (ratio - 1.96 * se, ratio + 1.96 * se)
            });
            Measure {
                value: Some(ratio),
                ci,
            }
        }
    }
}

/// Cost per landed run over a window; None when a cost is unknown or nothing
/// landed.
pub fn cost_per_landed(win: &[&Run]) -> Option<f64> {
    let usd = win.iter().map(|r| r.usd).sum::<Option<f64>>()?;
    let landed = win.iter().filter(|r| r.landed).count();
    (landed > 0).then(|| usd / landed as f64)
}

/// Controller state for one agent·model.
#[derive(Clone, Debug, PartialEq)]
pub struct Pid {
    pub level: u8,
    pub integral: f64,
    pub prev_error: Option<f64>,
    /// EWMA of the window's landed outcomes (shown, not decided on).
    pub ewma_landed: Option<f64>,
    /// EWMA of the window's lines per dime; None while a cost is unknown.
    pub ewma_lpd: Option<f64>,
    /// The level counts runs dispatched after this time (set on a change).
    pub since: String,
    /// The newest run id of the last decision: no new run, no decision.
    pub last_run: Option<String>,
    /// Cost per landed run measured at each level.
    pub cost: BTreeMap<u8, f64>,
}

impl Default for Pid {
    fn default() -> Self {
        Pid {
            // No data = T3 (A1-PROMPT): the most scaffolding tier's start.
            level: 8,
            integral: 0.0,
            prev_error: None,
            ewma_landed: None,
            ewma_lpd: None,
            since: String::new(),
            last_run: None,
            cost: BTreeMap::new(),
        }
    }
}

/// One decision's result.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub action: &'static str,
    pub why: Option<&'static str>,
    pub old: u8,
    pub new: u8,
    pub n: usize,
    pub measure: Measure,
    pub error: f64,
    pub p: f64,
    pub i: f64,
    pub d: f64,
}

fn ewma(xs: impl Iterator<Item = f64>) -> Option<f64> {
    xs.fold(None, |m, x| Some(m.map_or(x, |m: f64| m + ALPHA * (x - m))))
}

impl Pid {
    pub fn from_json(v: &Value) -> Pid {
        let d = Pid::default();
        let cost = v["cost"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, c)| Some((k.parse::<u8>().ok()?, c.as_f64()?)))
            .collect();
        Pid {
            level: v["level"].as_u64().map_or(d.level, |l| l.min(10) as u8),
            integral: v["integral"].as_f64().unwrap_or(0.0),
            prev_error: v["prev_error"].as_f64(),
            ewma_landed: v["ewma_landed"].as_f64(),
            ewma_lpd: v["ewma_lpd"].as_f64(),
            since: v["since"].as_str().unwrap_or("").to_owned(),
            last_run: v["last_run"].as_str().map(str::to_owned),
            cost,
        }
    }

    pub fn to_json(&self) -> Value {
        let cost: serde_json::Map<String, Value> = self
            .cost
            .iter()
            .map(|(k, c)| (k.to_string(), json!(c)))
            .collect();
        json!({"level": self.level, "integral": self.integral, "prev_error": self.prev_error,
               "ewma_landed": self.ewma_landed, "ewma_lpd": self.ewma_lpd,
               "since": self.since, "last_run": self.last_run, "cost": cost})
    }

    /// One decision on `list` (the agent·model's judged runs): see the
    /// module notes. A change restarts the window at `now`.
    pub fn step(
        &mut self,
        list: &[Run],
        metric: Metric,
        setpoint: f64,
        g: Gains,
        now: &str,
    ) -> Decision {
        let old = self.level;
        let win = window(list, &self.since, old);
        let mut dec = Decision {
            action: "waiting",
            why: None,
            old,
            new: old,
            n: win.len(),
            measure: Measure {
                value: None,
                ci: None,
            },
            error: 0.0,
            p: 0.0,
            i: 0.0,
            d: 0.0,
        };
        if win.len() < WINDOW_MIN {
            dec.why = Some("fewer judged runs at this level than the window needs");
            return dec;
        }
        // Windows do not overlap much: a decision needs `WINDOW_MIN` runs
        // judged after the last one's newest, so noise is not re-tested
        // every few runs.
        let fresh = match &self.last_run {
            Some(id) => win
                .iter()
                .position(|r| &r.id == id)
                .map_or(win.len(), |k| win.len() - k - 1),
            None => win.len(),
        };
        if fresh < WINDOW_MIN {
            dec.why = Some("too few new judged runs since the last decision");
            return dec;
        }
        let newest = win.last().map(|r| r.id.clone());
        self.last_run = newest;
        self.ewma_landed = ewma(win.iter().map(|r| f64::from(u8::from(r.landed))));
        self.ewma_lpd = win
            .iter()
            .map(|r| {
                r.usd
                    .and_then(|u| crate::ledger::report::per_10c(r.lines, u))
            })
            .collect::<Option<Vec<f64>>>()
            .and_then(|v| ewma(v.into_iter()));
        if let Some(c) = cost_per_landed(&win) {
            self.cost.insert(old, c);
        }
        dec.measure = measure(&win, list, metric);
        let (Some(v), Some((lo, hi))) = (dec.measure.value, dec.measure.ci) else {
            dec.action = "unknown";
            dec.why = Some("a run of unknown cost: the figure is unknown");
            return dec;
        };
        let scale = match metric {
            Metric::Landed => 1.0,
            Metric::LinesPerDime => setpoint.abs().max(f64::EPSILON),
        };
        let error = (setpoint - v) / scale;
        let e = if error.abs() <= DEAD_BAND { 0.0 } else { error };
        let below = hi < setpoint;
        let above = lo > setpoint;
        let pinned = (old >= MAX_LEVEL && e > 0.0) || (old == 0 && e < 0.0);
        if (below || above) && e != 0.0 && !pinned {
            self.integral = (self.integral + e).clamp(-I_MAX, I_MAX);
        }
        dec.error = error;
        dec.p = g.kp * e;
        dec.i = g.ki * self.integral;
        dec.d = g.kd * (e - self.prev_error.unwrap_or(e));
        self.prev_error = Some(e);
        let u = dec.p + dec.i + dec.d;
        let mut dir: i8 = if pinned || e == 0.0 {
            0
        } else if below && u >= STEP_AT {
            1
        } else if above && u <= -STEP_AT {
            -1
        } else {
            0
        };
        if !(below || above) {
            dec.why = Some("the interval holds the setpoint");
        }
        if dir < 0
            && let (Some(low), Some(here)) = (self.cost.get(&(old - 1)), self.cost.get(&old))
            && low >= here
        {
            dir = 0;
            dec.why = Some("floor: the lower level cost more per landed run");
        }
        dec.action = "held";
        if dir != 0 {
            self.level = (i16::from(old) + i16::from(dir)).clamp(0, i16::from(MAX_LEVEL)) as u8;
            self.since = now.to_owned();
            self.integral = 0.0;
            self.prev_error = None;
            dec.action = "changed";
        }
        dec.new = self.level;
        dec
    }
}

/// What a run is measured by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Metric {
    Landed,
    LinesPerDime,
}

impl Metric {
    pub fn name(self) -> &'static str {
        match self {
            Metric::Landed => "landed",
            Metric::LinesPerDime => "lines_per_dime",
        }
    }
}

/// Options of one `tune-step`.
pub struct Tune<'a> {
    pub agent: Option<&'a str>,
    pub metric: Metric,
    pub setpoint: f64,
    pub dry_run: bool,
    pub now: &'a str,
}

fn append_event(root: &Path, ev: &Value) -> io::Result<()> {
    let path = root.join(ab::EVENTS);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", serde_json::to_string(ev)?)
}

/// Weighted lines alive per landing run from ROOT/records.db (read only);
/// empty without one or before `ledger survival` ran.
pub fn ledger_alive(root: &Path) -> BTreeMap<String, f64> {
    let db = crate::store::ledger_db(root);
    if !db.is_file() {
        return BTreeMap::new();
    }
    rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()
        .and_then(|c| crate::ledger::report::alive_by_run(&c).ok())
        .unwrap_or_default()
}

/// The level an agent·model is frozen at, if any: a per-model freeze
/// (`prompt set --model M --level N`) before an agent-wide one.
pub fn frozen_level(a: &Value, model: &str) -> Option<u8> {
    if let Some(l) = a["frozen_levels"][model].as_u64() {
        return Some(l.min(10) as u8);
    }
    if a["level_frozen"].as_bool().unwrap_or(false) {
        return Some(a["level"].as_u64().unwrap_or(0).min(10) as u8);
    }
    None
}

/// True while agent·model is on a tune probation (the loop holds still).
pub fn on_probation(a: &Value, model: &str) -> bool {
    let t = &a["tune"];
    t["status"] == "probation" && t["model"].as_str().is_none_or(|m| m == model)
}

/// One decision over every agent·model (see [`Pid::step`]). Changes are kept
/// in tuning-state.json (`agents.X.pid.MODEL`) and logged as
/// `event=prompt_level` records, unless `dry_run`.
pub fn tune_step(root: &Path, t: &Tune) -> io::Result<Value> {
    let runs = judged_runs_with(&ab::read_ledger(root)?, &ledger_alive(root));
    tune_step_on(root, &runs, t)
}

pub fn tune_step_on(root: &Path, runs: &Runs, t: &Tune) -> io::Result<Value> {
    let _state_lock = ab::lock_state(root)?;
    let mut state = ab::load_state(root)?;
    let want = t.agent.map(crate::report::hourly::agent_name);
    let mut rows = Vec::new();
    let mut events = Vec::new();
    for ((agent, model), list) in runs {
        if want
            .as_ref()
            .is_some_and(|w| !w.eq_ignore_ascii_case(agent))
        {
            continue;
        }
        if !state["agents"].is_object() {
            state["agents"] = json!({});
        }
        let a = &mut state["agents"][agent];
        if !a.is_object() {
            *a = json!({});
        }
        let frozen = frozen_level(a, model);
        let mut pid = Pid::from_json(&a["pid"][model]);
        let mut row = json!({"agent": agent, "model": model, "metric": t.metric.name(),
                             "setpoint": t.setpoint, "judged": list.len(),
                             "frozen": frozen.is_some()});
        if let Some(l) = frozen {
            row["level"] = json!(l);
            row["action"] = json!("frozen");
            rows.push(row);
            continue;
        }
        if on_probation(a, model) {
            row["level"] = json!(pid.level);
            row["action"] = json!("probation");
            rows.push(row);
            continue;
        }
        let gains = Gains::stored(a, model).unwrap_or_else(|path| {
            row["warning"] = json!(format!(
                "Malformed agents.{agent}.{path}.{model}, using default PID gains"
            ));
            Gains::default()
        });
        let st = pid.step(list, t.metric, t.setpoint, gains, t.now);
        row["gains"] = gains.to_json();
        row["window"] = json!(st.n);
        row["measured"] = json!(st.measure.value);
        row["ci95"] = json!(st.measure.ci.map(|(l, h)| [l, h]));
        row["error"] = json!(st.error);
        row["terms"] = json!({"p": st.p, "i": st.i, "d": st.d});
        row["old"] = json!(st.old);
        row["level"] = json!(st.new);
        row["settings"] = settings_json(st.new);
        row["action"] = json!(st.action);
        row["why"] = json!(st.why);
        if st.new != st.old {
            let ev = json!({"ts": t.now, "event": "prompt_level", "agent": agent, "model": model,
                            "old": st.old, "new": st.new, "error": st.error,
                            "p": st.p, "i": st.i, "d": st.d, "n": st.n,
                            "ci95": row["ci95"], "metric": t.metric.name(),
                            "setpoint": t.setpoint, "measured": st.measure.value});
            if !a["history"].is_array() {
                a["history"] = json!([]);
            }
            a["history"].as_array_mut().unwrap().push(ev.clone());
            events.push(ev);
        }
        a["pid"][model] = pid.to_json();
        rows.push(row);
    }
    if !t.dry_run {
        ab::save_state(root, &state)?;
        for ev in &events {
            append_event(root, ev)?;
        }
    }
    Ok(
        json!({"dry_run": t.dry_run, "window": [WINDOW_MIN, WINDOW_MAX],
              "dead_band": DEAD_BAND, "rows": rows}),
    )
}

/// Current levels for the brief's Profiles slide: each agent·model's level,
/// tier, frozen flag and newest `prompt_level` change.
pub fn levels(root: &Path) -> Value {
    let state = ab::load_state(root).unwrap_or_else(|_| json!({}));
    let mut out = Vec::new();
    for (agent, a) in state["agents"].as_object().into_iter().flatten() {
        let frozen = a["level_frozen"].as_bool().unwrap_or(false);
        // T660: the tier of the prompt last sent (null = advisory, none sent),
        // not the tier the level maps to.
        let dispatched = a["dispatched_tier"].clone();
        let last = |model: &str| {
            a["history"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .find(|e| e["event"] == "prompt_level" && e["model"] == model)
                .cloned()
        };
        let pids = a["pid"].as_object();
        if pids.is_none_or(|p| p.is_empty()) {
            if frozen && let Some(l) = a["level"].as_u64() {
                out.push(json!({"agent": agent, "model": null, "level": l,
                                "tier": dispatched.clone(), "level_tier": tier_for_level(l.min(10) as u8).name(), "frozen": true,
                                "last_change": null}));
            }
            continue;
        }
        for (model, p) in pids.into_iter().flatten() {
            let fz = frozen_level(a, model);
            let l = fz.unwrap_or_else(|| Pid::from_json(p).level);
            out.push(json!({"agent": agent, "model": model, "level": l,
                            "tier": dispatched.clone(), "level_tier": tier_for_level(l).name(), "frozen": fz.is_some(),
                            "last_change": last(model)}));
        }
    }
    json!({"rows": out})
}
