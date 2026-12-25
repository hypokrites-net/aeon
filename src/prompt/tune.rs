// SPDX-License-Identifier: BSD-3-Clause
//! `aeon tune`: which prompt tier an agent starts at and when that changes.
//! docs/manual/benchmarks.md describes the passes, their sets and rules.
//!
//! State: tuning-state.json `agents.X.tune` (plus tier, template, pid and
//! winners); every change is an `event=tune` record in
//! records/prompt-events.jsonl. Each calibration's tokens and dollars go to
//! records/calibration.jsonl as an orchestration task. Agents are dispatched
//! only through a [`Runner`]; tests inject a fake one.

use super::ab;
use super::pid::{self, Pid};
use super::tiers::Tier;
use crate::bounded::{STATE_MAX, read_text};
use crate::chain::Log;
use crate::names::agent_name;
use crate::report::{hourly, pace};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

mod approve;
pub(crate) mod evidence;
mod measure;
mod probation;
mod prompts;
mod runner;
mod spend;
mod sweeps;
pub use approve::*;
pub(crate) use evidence::import_results;
pub use measure::*;
pub use probation::*;
pub use runner::*;
pub use spend::*;

/// Watchdog stall limit during probation, minutes.
pub const STALL_MINUTES: u64 = 15;
/// Where calibration starts.
pub const START_LEVEL: u8 = 8;

/// The level a tier starts at (T3 = `START_LEVEL`).
pub fn tier_level(t: Tier) -> u8 {
    match t {
        Tier::T1 => 2,
        Tier::T2 => 5,
        Tier::T3 => START_LEVEL,
    }
}

/// One tier down = more scaffolding (T3 stays T3).
pub fn drop_tier(t: Tier) -> Tier {
    match t {
        Tier::T1 => Tier::T2,
        _ => Tier::T3,
    }
}

/// One tier up = less scaffolding (T1 stays T1).
pub fn raise_tier(t: Tier) -> Tier {
    match t {
        Tier::T3 => Tier::T2,
        _ => Tier::T1,
    }
}

fn tier_named(s: &str) -> Option<Tier> {
    match s {
        "T1" => Some(Tier::T1),
        "T2" => Some(Tier::T2),
        "T3" => Some(Tier::T3),
        _ => None,
    }
}

fn real_run(e: &Value) -> bool {
    matches!(e["event"].as_str(), Some("start" | "end"))
        && e["calibration"] != true
        && e["result"] != "calibration"
}

/// The newest model an agent's real run records name (by `ts`).
pub fn current_model(events: &[Value], agent: &str) -> Option<String> {
    events
        .iter()
        .filter(|e| real_run(e))
        .filter(|e| e["agent"].as_str().is_some_and(|a| agent_name(a) == agent))
        .filter_map(|e| {
            let m = e["model"].as_str().filter(|m| !m.is_empty())?;
            Some((e["ts"].as_str().and_then(hourly::parse_time), m))
        })
        .max_by_key(|(ts, _)| *ts)
        .map(|(_, m)| m.to_owned())
}

fn read_off(root: &Path) -> Value {
    read_text(&crate::store::config_dir(root).join("off.json"), STATE_MAX)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

/// Whether `config/off.json` holds `agent` off at `now` (a date after today).
pub fn held_off(off: &Value, agent: &str, now: DateTime<Utc>) -> bool {
    let today = now.format("%Y-%m-%d").to_string();
    off[agent]
        .as_str()
        .is_some_and(|back| back > today.as_str())
}

/// Evidence alone never grants placement or prevents a future calibration.
fn placed(a: &Value) -> bool {
    a["tune"].is_object() && !matches!(a["tune"]["status"].as_str(), Some("partial" | "imported"))
}

/// Agents named in the ledger's run records with no tune state yet, less
/// those `config/off.json` holds off until a date after `now`.
pub fn untuned(root: &Path, events: &[Value], state: &Value, now: DateTime<Utc>) -> Vec<String> {
    let off = read_off(root);
    let mut out: Vec<String> = events
        .iter()
        .filter(|e| real_run(e))
        .filter_map(|e| e["agent"].as_str().map(agent_name))
        .filter(|a| !a.is_empty() && !a.starts_with('_'))
        .filter(|a| !placed(&state["agents"][a]))
        .filter(|a| !held_off(&off, a, now))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Options of one `tune` pass.
pub struct Opts<'a> {
    pub agent: Option<&'a str>,
    pub model: Option<&'a str>,
    pub all_due: bool,
    pub dry_run: bool,
    pub setpoint: f64,
    pub now: DateTime<Utc>,
    /// The token a dry run of this same plan printed; a real pass that
    /// calibrates anything needs it.
    pub approved: Option<&'a str>,
    /// Dollar cap per agent per calibration (OpenRouter agents).
    pub max_usd: f64,
    /// Also sweep the effort levels (agents whose CLI takes one) to find
    /// the difficulty cut-offs; skipped unless asked (it triples the cost).
    pub effort_sweep: bool,
    /// Your override for this one `--agent` pass: calibrate even though
    /// `config/off.json` holds the agent off (dispatch stays held). Recorded
    /// in the plan, so its approval token differs from a pass without it.
    pub ignore_off: bool,
    /// At most this many attempt starts a minute (free model pools).
    pub pace: Option<f64>,
    /// `--context-sweep` (with `--agent`): instead of a calibration, run the
    /// agent's context grid (`prompt::context::grid`) on T3, plus T2 when the
    /// model is placed at T2 or above, and store `tune.context_best.MODEL`.
    pub context_sweep: bool,
    /// Sweep every role ("all") or a single bench role.
    pub prompt_sweep: Option<&'a str>,
}

/// Set tier, template (the calibration pick) and level for
/// agent·model; the PID restarts at `level` counting only runs dispatched
/// after `since`.
fn apply(a: &mut Value, model: &str, tier: Tier, template: &str, level: u8, since: &str) {
    a["tier"] = json!(tier.name());
    a["template"] = json!(template);
    a["model"] = json!(model);
    if !a["calibrated"].is_object() {
        a["calibrated"] = json!({});
    }
    a["calibrated"][format!("{model}|{}", tier.name())] = json!(template);
    if !a["pid"].is_object() {
        a["pid"] = json!({});
    }
    a["pid"][model] = Pid {
        level,
        since: since.to_owned(),
        ..Pid::default()
    }
    .to_json();
}

struct Ctx<'a> {
    ledger: &'a [Value],
    records: &'a [Value],
    off: Value,
    events: Vec<Value>,
    costs: Vec<Value>,
    now: &'a str,
    at: DateTime<Utc>,
    setpoint: f64,
    max_usd: f64,
    dry: bool,
    spec: Value,
    sweep: bool,
    /// The config/models.json root, for the plan's dollar estimate.
    root: &'a Path,
}

impl Ctx<'_> {
    fn tune_agent(
        &mut self,
        runner: &mut dyn Runner,
        a: &mut Value,
        agent: &str,
        model: &str,
    ) -> io::Result<Value> {
        if !placed(a) {
            return self.full(runner, a, agent, model, "new agent");
        }
        if a["tune"]["model"] != model {
            return self.full(runner, a, agent, model, "model changed");
        }
        match a["tune"]["status"].as_str() {
            Some("probation") => Ok(self.probation(a, agent, model)),
            Some(st @ ("graduated" | "stuck")) => Ok(
                json!({"agent": agent, "model": model, "action": st, "alert": a["tune"]["alert"],
                       "tune": a["tune"]}),
            ),
            _ => self.full(runner, a, agent, model, "new agent"),
        }
    }

    fn log(&mut self, a: &mut Value, ev: Value) {
        ab::push_history(a, ev.clone());
        self.events.push(ev);
    }

    /// The dollar cap that applies to `agent` (OpenRouter agents), if any.
    fn cap(&self, agent: &str) -> Option<f64> {
        agent.ends_with("-OR").then_some(self.max_usd)
    }

    /// The plan row of a calibration, or a refusal (off.json, quota).
    fn gate(&self, agent: &str, model: &str, tiers: &[Tier]) -> Value {
        let sweep = if self.sweep && crate::bench::supports_effort(agent) {
            planned_attempts(&[Tier::T3, Tier::T2, Tier::T1]) * super::effort::EFFORTS.len() as u64
        } else {
            0
        };
        let attempts = planned_attempts(tiers) + sweep;
        let used = quota_used(self.records, agent, self.at);
        let mut row = json!({"agent": agent, "model": model, "attempts": attempts,
            "effort_sweep_attempts": sweep,
            "est_tokens": attempts * EST_TOKENS_PER_ATTEMPT,
            "est_usd": self.cap(agent).map(|c| (attempts as f64 * UNKNOWN_ATTEMPT_USD).min(c)),
            "max_usd": self.cap(agent), "quota_used_pct": used,
            "quota_share_pct": null,
            "suites": tiers.iter().map(|t| {
                crate::bench::tier_suites(*t).iter().filter_map(|s| {
                    crate::bench::suite(s).map(|v| json!({"suite": s, "hash": crate::bench::suite_hash(&v)}))
                }).collect::<Vec<_>>()
            }).collect::<Vec<_>>()});
        if let Some(r) = self.refused(agent, used) {
            row["refused"] = json!(r);
        }
        row
    }

    /// Why a paid pass of `agent` may not start (off.json, quota), if so.
    fn refused(&self, agent: &str, used: Option<f64>) -> Option<String> {
        if held_off(&self.off, agent, self.at) {
            Some("held off in config/off.json".to_owned())
        } else if self.cap(agent).is_some() {
            None
        } else {
            match used {
                None => Some("no fresh weekly quota reading for this agent".to_owned()),
                Some(u) if u > QUOTA_MAX_USED => Some(format!(
                    "quota {u:.0}% used, above the {QUOTA_MAX_USED:.0}% limit"
                )),
                _ => None,
            }
        }
    }

    fn refusal(&self, plan: &Value, why: &str) -> Option<Value> {
        plan["refused"].as_str().map(|r| {
            json!({"agent": plan["agent"], "model": plan["model"], "action": "refused",
                   "why": why, "refused": r, "plan": plan})
        })
    }

    /// Record a calibration's spend (also when it failed).
    fn charge(
        &mut self,
        agent: &str,
        model: &str,
        why: &str,
        cost: &Spend,
        err: Option<&io::Error>,
    ) {
        if self.dry || cost.attempts == 0 && err.is_none() {
            return;
        }
        let mut c = cost.to_json();
        c["error"] = json!(err.map(ToString::to_string));
        self.costs
            .extend(cost_records(agent, model, self.now, why, &c));
    }

    fn failed(
        &mut self,
        a: &mut Value,
        agent: &str,
        model: &str,
        why: &str,
        cost: &Spend,
        err: &io::Error,
    ) {
        self.charge(agent, model, why, cost, Some(err));
        // A completed but statistically void pass cannot be used as evidence.
        if err.kind() == io::ErrorKind::InvalidData
            || (cost.batches.is_empty() && err.kind() != io::ErrorKind::TimedOut)
        {
            return;
        }
        let reason = err.to_string();
        evidence::retain(
            a,
            model,
            &cost.batches,
            self.at.timestamp() as u64,
            Some(&reason),
        );
        let t = &mut a["tune"];
        if t["status"] == "partial" {
            t["cost"] = cost.to_json();
        }
        self.log(
            a,
            json!({"ts": self.now, "event":"tune", "action":"partial",
            "agent":agent, "model":model, "partial":true, "reason":reason, "cost":cost.to_json()}),
        );
    }

    /// (a)-(d): calibrate and start a probation of `need` runs.
    fn full(
        &mut self,
        runner: &mut dyn Runner,
        a: &mut Value,
        agent: &str,
        model: &str,
        why: &str,
    ) -> io::Result<Value> {
        let plan = self.gate(agent, model, &[Tier::T3, Tier::T2, Tier::T1]);
        if let Some(r) = self.refusal(&plan, why) {
            return Ok(r);
        }
        if self.dry {
            return Ok(
                json!({"agent": agent, "model": model, "action": "would calibrate",
                             "why": why, "start": {"tier": "T3", "level": START_LEVEL},
                             "plan": plan}),
            );
        }
        runner.preflight(agent, model)?;
        let mut cost = Spend::default();
        let c = match calibrate(
            runner,
            agent,
            model,
            self.setpoint,
            self.cap(agent),
            &mut cost,
        ) {
            Ok(c) => c,
            Err(e) => {
                self.failed(a, agent, model, why, &cost, &e);
                return Err(e);
            }
        };
        let swept = if self.sweep && crate::bench::supports_effort(agent) {
            match self.sweep_effort(runner, agent, model, &c.template, &mut cost) {
                Ok(v) => Some(v),
                Err(e) => {
                    self.failed(a, agent, model, why, &cost, &e);
                    return Err(e);
                }
            }
        } else {
            None
        };
        self.charge(agent, model, why, &cost, None);
        let level = tier_level(c.tier);
        apply(a, model, c.tier, &c.template, level, self.now);
        let measurements = a["tune"]["measurements"].take();
        let prompt_best = a["tune"]["prompt_best"].take();
        let prompt_sweeps = a["tune"]["prompt_sweeps"].take();
        a["tune"] = json!({
            "model": model, "role":"coder", "suite": "calibration", "suite_version": suite_version(),
            "calibrated_at": self.now, "tier": c.tier.name(), "template": c.template,
            "level": level, "rate": c.rate, "results": c.results,
            "cost": c.cost,
            "status": "probation", "retune": false,
            "probation": probation(c.tier, self.now, PROBATION_RUNS, 0, 0),
        });
        if measurements.is_array() {
            a["tune"]["measurements"] = measurements;
        }
        if prompt_best.is_object() {
            a["tune"]["prompt_best"] = prompt_best;
            a["tune"]["prompt_sweeps"] = prompt_sweeps;
        }
        evidence::retain(a, model, &cost.batches, self.at.timestamp() as u64, None);
        if let Some(cut) = swept {
            a["tune"]["effort_cutoffs"] = json!({ model: cut });
        }
        let ev = json!({"ts": self.now, "event": "tune", "action": "calibrated", "why": why,
                        "agent": agent, "model": model, "tier": c.tier.name(),
                        "template": c.template, "level": level, "rate": c.rate,
                        "results": c.results, "harness": c.cost["harness"]});
        self.log(a, ev);
        Ok(
            json!({"agent": agent, "model": model, "action": "calibrated", "why": why,
                  "tune": a["tune"]}),
        )
    }

    /// The light pass (recalibration): always measures the current tier on
    /// its own set; demotes only when it fails, promotes only when the tier
    /// above passes, else holds (`unresolved`). A move that reverses last
    /// cycle's move needs the same verdict two cycles in a row.
    fn light(
        &mut self,
        runner: &mut dyn Runner,
        a: &mut Value,
        agent: &str,
        model: &str,
    ) -> io::Result<Value> {
        let old = tier_named(a["tune"]["tier"].as_str().unwrap_or("")).unwrap_or(Tier::T3);
        let up = raise_tier(old);
        let mut tiers = vec![old];
        if up != old {
            tiers.push(up);
        }
        let plan = self.gate(agent, model, &tiers);
        if let Some(r) = self.refusal(&plan, "quota reset") {
            return Ok(r);
        }
        if self.dry {
            return Ok(
                json!({"agent": agent, "model": model, "action": "would recalibrate",
                             "why": "quota reset", "measures": tiers.iter().map(|t| t.name()).collect::<Vec<_>>(),
                             "plan": plan}),
            );
        }
        runner.preflight(agent, model)?;
        let mut cost = Spend::default();
        let cap = self.cap(agent);
        let mut results = Vec::new();
        let mut target = None;
        let measured: io::Result<()> = (|| {
            let r = measure(runner, agent, model, old, self.setpoint, cap, &mut cost)?;
            let here = outcome_of(&r);
            results.push(r);
            match here {
                Outcome::Fail if drop_tier(old) != old => target = Some(drop_tier(old)),
                Outcome::Pass if up != old => {
                    let r = measure(runner, agent, model, up, self.setpoint, cap, &mut cost)?;
                    if outcome_of(&r) == Outcome::Pass {
                        target = Some(up);
                    }
                    results.push(r);
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = measured {
            self.failed(a, agent, model, "quota reset", &cost, &e);
            return Err(e);
        }
        self.charge(agent, model, "quota reset", &cost, None);
        evidence::retain(a, model, &cost.batches, self.at.timestamp() as u64, None);
        let cost = cost.to_json();
        let dir = |t: Tier| {
            if tier_level(t) < tier_level(old) {
                "up"
            } else {
                "down"
            }
        };
        let last = a["tune"]["last_move"].as_str().map(str::to_owned);
        let pending = a["tune"]["pending_move"].as_str().map(str::to_owned);
        let mut held = None::<String>;
        let to = target.filter(|t| {
            let d = dir(*t);
            let reversal = last.as_deref().is_some_and(|l| l != d);
            if reversal && pending.as_deref() != Some(d) {
                held = Some(format!(
                    "{d} reverses last cycle's move: needs a second cycle"
                ));
                false
            } else {
                true
            }
        });
        let rate = results
            .iter()
            .find(|r| r["tier"] == old.name())
            .and_then(|r| r["pass_rate"].as_f64());
        let t = &mut a["tune"];
        t["role"] = json!("coder");
        t["calibrated_at"] = json!(self.now);
        t["suite_version"] = suite_version();
        t["rate"] = json!(rate);
        t["results"] = json!(results);
        t["cost"] = cost;
        t["pending_move"] = match (&held, target) {
            (Some(_), Some(x)) => json!(dir(x)),
            _ => Value::Null,
        };
        t["stability"] = json!({"old_tier": old.name(), "target": target.map(|x| x.name()),
                                "held": held});
        let changed = to.is_some();
        if let Some(to) = to {
            let level = tier_level(to);
            let template = ab::candidates(to)
                .into_iter()
                .next()
                .unwrap_or_else(|| format!("{}-v1", to.name()));
            let t = &mut a["tune"];
            t["last_move"] = json!(dir(to));
            t["template"] = json!(template);
            t["tier"] = json!(to.name());
            t["level"] = json!(level);
            t["status"] = json!("probation");
            t["probation"] = probation(to, self.now, SHORT_PROBATION, 0, 0);
            apply(a, model, to, &template, level, self.now);
        }
        let ev = json!({"ts": self.now, "event": "tune", "action": "recalibrated",
                        "agent": agent, "model": model, "old_tier": old.name(),
                        "tier": a["tune"]["tier"], "rate": rate, "results": a["tune"]["results"],
                        "tier_changed": changed, "tier_change_held": held.is_some(),
                        "held": held});
        self.log(a, ev);
        Ok(
            json!({"agent": agent, "model": model, "action": "recalibrated",
                  "tier_changed": changed, "tier_change_held": held.is_some(),
                  "tune": a["tune"]}),
        )
    }
}

fn suite_version() -> Value {
    let v: serde_json::Map<String, Value> = crate::bench::CALIBRATION_SUITES
        .iter()
        .filter_map(|s| {
            let v = crate::bench::suite(s)?;
            Some((
                (*s).to_owned(),
                json!({"version": v["version"], "hash": crate::bench::suite_hash(&v)}),
            ))
        })
        .collect();
    Value::Object(v)
}

/// Each quota pool's latest reset at `now` (pacing reset times; OpenRouter
/// the weekly opening balance).
pub fn resets(records: &[Value], now: DateTime<Utc>) -> BTreeMap<&'static str, DateTime<Utc>> {
    let lines = pace::readings(records);
    let mut starts = pace::current_week(&lines, now).1;
    // Between a scheduled reset and the first fresh probe, current_week
    // has no active window. Use the last observed schedule for that pool.
    let mut probes = pace::probes(&lines);
    probes.sort_by_key(|p| p.1);
    for (pool, _, reset, _) in probes.into_iter().rev() {
        if reset <= now {
            starts.entry(pool).or_insert(reset);
        }
    }
    starts
}

/// The pool an agent's quota belongs to.
pub fn pool(agent: &str) -> Option<&'static str> {
    if agent.ends_with("-OR") {
        return Some("OpenRouter");
    }
    pace::key(Some(&json!(agent)))
}

fn append(root: &Path, evs: &[Value]) -> io::Result<()> {
    append_to(root, Log::Prompt, evs)
}

fn append_to(root: &Path, log: Log, evs: &[Value]) -> io::Result<()> {
    evs.iter()
        .try_for_each(|ev| crate::chain::append_value(root, log, ev))
}

/// One `tune` pass over the state dir.
pub fn run(root: &Path, runner: &mut dyn Runner, o: &Opts) -> io::Result<Value> {
    let events = ab::read_ledger(root)?;
    let records = hourly::read_records(root)?.unwrap_or_default();
    let mut doc = run_on(root, &events, &records, runner, o)?;
    crate::strike::Left::of(&events).note(&mut doc);
    Ok(doc)
}

/// Keys of an agent's state entry a tune pass owns (merged into the file
/// under the lock, so other writers' keys survive).
const TUNE_KEYS: &[&str] = &[
    "tune",
    "tier",
    "template",
    "model",
    "calibrated",
    "pid",
    "history",
];

fn save_agents(root: &Path, state: &Value, touched: &[String]) -> io::Result<()> {
    if touched.is_empty() {
        return Ok(());
    }
    ab::update_state(root, |cur| {
        if !cur["agents"].is_object() {
            cur["agents"] = json!({});
        }
        for agent in touched {
            let src = &state["agents"][agent];
            let dst = &mut cur["agents"][agent];
            if !dst.is_object() {
                *dst = json!({});
            }
            for k in TUNE_KEYS {
                if let Some(v) = src.get(*k) {
                    dst[*k] = v.clone();
                }
            }
        }
        Ok(())
    })
}

/// The pass's rows (no writes); `dry` decides whether agents are dispatched.
#[allow(clippy::too_many_arguments)]
fn pass(
    root: &Path,
    events: &[Value],
    records: &[Value],
    runner: &mut dyn Runner,
    o: &Opts,
    state: &mut Value,
    cx: &mut Ctx,
    rows: &mut Vec<Value>,
    retune: &mut Vec<Value>,
    touched: &mut Vec<String>,
) -> io::Result<()> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidInput, m.to_owned());
    if let Some(x) = o.agent {
        let agent = agent_name(x);
        let a = &mut state["agents"][&agent];
        if !a.is_object() {
            *a = json!({});
        }
        let model = o
            .model
            .map(str::to_owned)
            .or_else(|| current_model(events, &agent))
            .or_else(|| a["tune"]["model"].as_str().map(str::to_owned))
            .ok_or_else(|| bad("no model known for this agent; pass --model"))?;
        let tuned = placed(a);
        let changed = tuned && a["tune"]["model"] != json!(model);
        if changed {
            retune.push(json!({"agent": agent, "was": a["tune"]["model"], "now": model}));
        }
        touched.push(agent.clone());
        if let Some(role) = o.prompt_sweep {
            rows.push(cx.prompt_sweep(runner, a, &agent, &model, role)?);
        } else if o.context_sweep {
            rows.push(cx.context_sweep(runner, a, &agent, &model)?);
        } else {
            rows.push(cx.tune_agent(runner, a, &agent, &model)?);
        }
    } else if o.all_due {
        let starts = resets(records, o.now);
        let agents: Vec<String> = state["agents"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, a)| placed(a))
            .map(|(k, _)| k.clone())
            .collect();
        for agent in untuned(root, events, state, o.now) {
            let Some(model) = current_model(events, &agent) else {
                rows.push(
                    json!({"agent": agent, "model": null, "action": "needs model",
                                 "why": "never tuned"}),
                );
                continue;
            };
            let a = &mut state["agents"][&agent];
            if !a.is_object() {
                *a = json!({});
            }
            touched.push(agent.clone());
            rows.push(cx.full(runner, a, &agent, &model, "never tuned")?);
        }
        for agent in agents {
            let a = &mut state["agents"][&agent];
            let was = a["tune"]["model"].as_str().unwrap_or("").to_owned();
            let model = current_model(events, &agent).unwrap_or_else(|| was.clone());
            if held_off(&cx.off, &agent, o.now) {
                rows.push(json!({"agent": agent, "model": model, "action": "refused",
                                 "refused": "held off in config/off.json"}));
                continue;
            }
            touched.push(agent.clone());
            if model != was {
                retune.push(json!({"agent": agent, "was": was, "now": model}));
                if !cx.dry {
                    a["tune"]["retune"] = json!(true);
                }
                rows.push(cx.full(runner, a, &agent, &model, "model changed")?);
                continue;
            }
            if a["tune"]["status"] == "stuck" {
                // Capped T3 failures: only the user or a new model restarts it.
                rows.push(json!({"agent": agent, "model": model, "action": "stuck",
                                 "alert": a["tune"]["alert"]}));
                continue;
            }
            let last = a["tune"]["calibrated_at"]
                .as_str()
                .and_then(hourly::parse_time);
            let reset = pool(&agent).and_then(|p| starts.get(p).copied());
            match (reset, last) {
                (Some(r), Some(l)) if r > l => rows.push(cx.light(runner, a, &agent, &model)?),
                (r, _) => rows.push(json!({"agent": agent, "model": model, "action": "not due",
                    "reset": r.map(crate::clock::seconds), "calibrated_at": a["tune"]["calibrated_at"]})),
            }
        }
    } else {
        return Err(bad("tune needs --agent X or --all --due"));
    }
    Ok(())
}

/// The plan of a pass: what each calibration would cost, made by running
/// the pass dry (nothing dispatched, nothing written).
fn plan_of(rows: &[Value], o: &Opts) -> Value {
    let cal: Vec<Value> = rows
        .iter()
        .filter(|r| r["plan"].is_object())
        .map(|r| r["plan"].clone())
        .collect();
    json!({"setpoint": o.setpoint, "max_usd": o.max_usd, "agent": o.agent,
           "model": o.model, "all_due": o.all_due,
           "ignore_off": o.ignore_off && o.agent.is_some(), "pace": o.pace,
           "context_sweep": o.context_sweep,
           "calibrations": cal.iter().filter(|p| p["refused"].is_null()).cloned().collect::<Vec<_>>(),
           "refused": cal.iter().filter(|p| !p["refused"].is_null()).cloned().collect::<Vec<_>>()})
}

/// One pass. A dry run (the CLI's default) prints
/// the plan and its approval token and dispatches nothing. A real pass that
/// would calibrate anything needs `approved` = the token a dry run of this
/// same plan printed, under 24 h old; the approval is logged as
/// `event=tune_approved`. State is merged per agent under the state lock,
/// events and spend are written on every exit, also after an error.
pub fn run_on(
    root: &Path,
    events: &[Value],
    records: &[Value],
    runner: &mut dyn Runner,
    o: &Opts,
) -> io::Result<Value> {
    // A broken state file stops the pass here (kept, never replaced).
    let state0 = ab::load_state(root)?;
    let now = crate::clock::seconds(o.now);
    let new_ctx = |dry: bool| Ctx {
        ledger: events,
        records,
        off: if o.ignore_off && o.agent.is_some() {
            Value::Null
        } else {
            read_off(root)
        },
        events: Vec::new(),
        costs: Vec::new(),
        now: &now,
        at: o.now,
        setpoint: o.setpoint,
        max_usd: o.max_usd,
        dry,
        spec: super::effort::read_spec(root),
        sweep: o.effort_sweep,
        root,
    };
    // The plan: always computed dry first.
    let mut dry_state = state0.clone();
    if !dry_state["agents"].is_object() {
        dry_state["agents"] = json!({});
    }
    let (mut rows, mut retune, mut touched) = (Vec::new(), Vec::new(), Vec::new());
    let mut cx = new_ctx(true);
    pass(
        root,
        events,
        records,
        runner,
        o,
        &mut dry_state,
        &mut cx,
        &mut rows,
        &mut retune,
        &mut touched,
    )?;
    let plan = plan_of(&rows, o);
    let calibrates = !plan["calibrations"].as_array().is_none_or(Vec::is_empty);
    if o.dry_run {
        let token = calibrates.then(|| plan_token(&plan, o.now.timestamp()));
        return Ok(
            json!({"dry_run": true, "setpoint": o.setpoint, "now": now, "rows": rows,
                  "retune": retune, "plan": plan, "approval_token": token,
                  "approve_with": token.as_ref().map(|t| format!("--approved {t}"))}),
        );
    }
    if calibrates && let Err(why) = approve(o.approved, &plan, o.now) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{why}. A real tune pass needs the user's yes: run it with --dry-run, show the user the plan, and pass --approved TOKEN from that same plan (at most 24 h old)"
            ),
        ));
    }
    let mut state = state0;
    if !state["agents"].is_object() {
        state["agents"] = json!({});
    }
    let (mut rows, mut retune, mut touched) = (Vec::new(), Vec::new(), Vec::new());
    let mut cx = new_ctx(false);
    if calibrates {
        cx.events.push(json!({"ts": now, "event": "tune_approved",
                              "token": o.approved, "plan": plan}));
    }
    let res = pass(
        root,
        events,
        records,
        runner,
        o,
        &mut state,
        &mut cx,
        &mut rows,
        &mut retune,
        &mut touched,
    );
    // Every exit path: agents finished before an error keep their state,
    // and spend and events are recorded.
    let saved = save_agents(root, &state, &touched);
    append(root, &cx.events)?;
    append_to(root, Log::Tuning, &cx.costs)?;
    saved?;
    res?;
    Ok(json!({"dry_run": false, "setpoint": o.setpoint, "now": now,
              "rows": rows, "retune": retune, "approved": o.approved}))
}

/// Each agent's tune state for the profile.
pub fn summary(root: &Path) -> io::Result<Value> {
    let mut state = ab::load_state(root).unwrap_or_else(|_| json!({}));
    evidence::strike(&mut state, &*crate::strike::Strikes::load(root)?);
    let rows: Vec<Value> = state["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, a)| a["tune"].is_object())
        .map(|(k, a)| {
            let t = &a["tune"];
            let mut row = json!({"agent": k, "model": t["model"], "role":t["role"].as_str().unwrap_or("coder"), "tier": t["tier"], "template": t["template"],
                   "level": t["level"], "status": t["status"], "calibrated_at": t["calibrated_at"],
                   "rate": t["rate"], "gains": pid::gains(), "retune": t["retune"],
                   "partial": t["partial"], "reason": t["reason"], "last_partial":t["last_partial"],
                   "probation": t["probation"]});
            if !t["left_out"].is_null() {
                row["left_out"] = t["left_out"].clone();
            }
            row
        })
        .collect();
    Ok(json!({"rows": rows}))
}
