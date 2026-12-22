// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROMPT new-agent tuning and recalibration (T624).
//!
//! `aeon tune --agent X [--model M]`: (a) start at T3 / level 8 on the
//! calibration suites (bench/calibration.json, Python, and
//! bench/calibration-rust.json), each task's prompt compiled from the
//! template under test, the model passed to the agent's own headless CLI,
//! `bench::CALIBRATION_TRIALS` trials each; attempts the harness spoiled
//! (launch failure, terminal UI, timeout without output) are left out of the
//! rates and a pass with none judged fails; (b) run each tier's templates
//! on it, climbing T3 -> T2 -> T1 while the tier's best template reaches the
//! setpoint; (c) set the starting tier, its best template (kept as the
//! calibration pick, apart from A/B winners), the level and PID gains from
//! the results; (d) probation: the judged runs dispatched after it started,
//! at that tier under tighter limits, with the PID loop frozen; (e) from
//! `need` runs on, graduate once the Wilson 95% interval's low end reaches
//! the setpoint less `TOLERANCE`, drop a tier (more scaffolding) once its
//! high end is below the setpoint, else wait; at `PROBATION_MAX` runs the
//! rate decides against the setpoint less half the tolerance. A probation
//! failed at T3 `T3_FAIL_CAP` times stops the loop (status `stuck`) with an
//! alert for the owner. A model other than the calibrated one marks the
//! agent re-tune and the next pass tunes it again.
//!
//! `aeon tune --all --due`: a light pass (calibration suite only) for every
//! tuned agent whose weekly quota reset (pacing reset times; OpenRouter
//! agents the weekly opening balance) came after its last calibration. A
//! tier change starts a short probation. The hourly heartbeat calls it.
//!
//! State: tuning-state.json `agents.X.tune` (plus tier, template, pid, gains
//! and winners); every change is an `event=tune` record in
//! records/prompt-events.jsonl. Each calibration's tokens and dollars are
//! written to records/calibration.jsonl as an orchestration task
//! (task-start/task-end, role `orchestration`, result `calibration`). Agents are dispatched only through a
//! [`Runner`]; tests inject a fake one.

use super::ab;
use super::pid::{self, Pid};
use super::tiers::Tier;
use crate::bounded::{STATE_MAX, read_text};
use crate::report::{hourly, pace};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

mod evidence;
mod prompts;
pub(crate) use evidence::import_results;

/// Judged runs before a probation may decide.
pub const PROBATION_RUNS: usize = 10;
/// The same for the probation a recalibration's tier change starts.
pub const SHORT_PROBATION: usize = 5;
/// Judged runs at which a probation decides on its rate alone.
pub const PROBATION_MAX: usize = 30;
/// Graduation: the interval's low end at least the setpoint less this.
pub const TOLERANCE: f64 = 0.15;
/// Probations failed at T3 before the loop stops and alerts.
pub const T3_FAIL_CAP: u64 = 2;
/// Watchdog stall limit during probation, minutes.
pub const STALL_MINUTES: u64 = 15;
/// Where calibration starts.
pub const START_LEVEL: u8 = 8;

/// Dispatches one calibration pass: a tier's own set with one template,
/// returning the `aeon bench run` result document (`attempts[]`, each with
/// `task`, `trial`, `pass`, `harness`, `usd`).
pub trait Runner {
    /// All independent trials for a single role and prompt cell.
    fn calibrate_prompt(
        &mut self,
        _agent: &str,
        _model: &str,
        _role: &str,
        _setting: super::sweep::Setting,
        _window: usize,
    ) -> io::Result<Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "runner has no prompt sweep",
        ))
    }
    fn calibrate(&mut self, agent: &str, model: &str, template: &str) -> io::Result<Value>;
    /// Dollars left under the cap for the next `calibrate` (checked by the
    /// runner after every attempt); None when uncapped.
    fn set_budget(&mut self, _usd: Option<f64>) {}
    /// Checks before attempt 1 with no model call (CLI found, login or key
    /// present, compilers present); Err stops the pass before any launch.
    fn preflight(&self, _agent: &str, _model: &str) -> io::Result<()> {
        Ok(())
    }
    /// One pass at an effort level over every tier's set (the effort sweep).
    fn calibrate_effort(
        &mut self,
        agent: &str,
        _model: &str,
        _template: &str,
        _effort: &str,
    ) -> io::Result<Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{agent}: this runner has no effort setting"),
        ))
    }
    /// One trial of `tier`'s set under one context setting (the context
    /// sweep; trial number `trial`).
    fn calibrate_context(
        &mut self,
        agent: &str,
        _model: &str,
        _template: &str,
        _tier: Tier,
        _setting: &super::context::Setting,
        _trial: usize,
    ) -> io::Result<Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{agent}: this runner has no context setting"),
        ))
    }
    /// Whether `tier` has its own calibration set to measure on.
    fn has_set(&self, tier: Tier) -> bool {
        !crate::bench::tier_suites(tier).is_empty()
    }
}

/// Per-task timeout of a calibration attempt, seconds.
pub const CALIBRATION_TIMEOUT_S: u64 = 600;

/// The real runner: `aeon bench run --suite S --template ID --trials 3` for
/// each suite of the template's tier set (`bench::tier_suites`), the
/// attempts joined in one document. A suite without a recorded verify is
/// refused before anything launches.
pub struct BenchRunner {
    pub root: PathBuf,
    /// `--pace N` for the bench runs: at most N attempt starts a minute.
    pub pace: Option<f64>,
    /// Dollars left under the cap (see [`Runner::set_budget`]).
    pub budget: Option<f64>,
}

/// The aider model settings dispatch-openrouter.sh uses for `agent`
/// (tools/aider-<slug>.model.settings.yml), when it exists.
pub fn model_settings(root: &Path, agent: &str) -> Option<PathBuf> {
    let slug = agent.strip_suffix("-OR")?.to_lowercase();
    let f = root
        .join("tools")
        .join(format!("aider-{slug}.model.settings.yml"));
    f.is_file().then_some(f)
}

/// A model's price in `config/models.json` (`<host>.prices[model]` =
/// `[in, out]` dollars per million tokens), for attempts whose CLI prints
/// tokens but no cost.
pub fn model_price(root: &Path, model: &str) -> Option<(f64, f64)> {
    let doc: Value = serde_json::from_str(
        &read_text(
            &crate::store::config_dir(root).join("models.json"),
            STATE_MAX,
        )
        .ok()?,
    )
    .ok()?;
    let bare = model.strip_prefix("openrouter/").unwrap_or(model);
    doc.as_object()?.values().find_map(|host| {
        let p = host["prices"].get(model).or(host["prices"].get(bare))?;
        let n = |i: usize| p[i].as_f64().filter(|v| v.is_finite() && *v >= 0.0);
        Some((n(0)?, n(1)?))
    })
}

/// The `bench run` arguments of one calibration suite.
pub fn bench_args(
    root: &Path,
    agent: &str,
    model: &str,
    suite: &str,
    template: &str,
) -> Vec<OsString> {
    let trials = crate::bench::CALIBRATION_TRIALS.to_string();
    let timeout = CALIBRATION_TIMEOUT_S.to_string();
    let args = [
        "run",
        "--agent",
        agent,
        "--model",
        model,
        "--suite",
        suite,
        "--template",
        template,
        "--trials",
        &trials,
        "--timeout",
        &timeout,
        "--root",
    ];
    let mut v: Vec<OsString> = args.iter().map(OsString::from).collect();
    v.push(crate::store::calibration(root).into_os_string());
    v
}

impl BenchRunner {
    pub(super) fn run_suites(
        &self,
        (agent, model): (&str, &str),
        template: &str,
        suites: &[&str],
        effort: Option<&str>,
        context: Option<(&super::context::Setting, usize)>,
        mut run: impl FnMut(Vec<OsString>) -> io::Result<Value>,
    ) -> io::Result<Value> {
        for suite in suites {
            crate::bench::check_verified(suite)?;
        }
        let mut attempts: Vec<Value> = Vec::new();
        let mut hashes = serde_json::Map::new();
        let mut batches = vec![];
        let mut error = Value::Null;
        for suite in suites {
            if let Some(s) = crate::bench::suite(suite) {
                hashes.insert((*suite).to_owned(), json!(crate::bench::suite_hash(&s)));
            }
            let mut args = bench_args(&self.root, agent, model, suite, template);
            if let Some((c, trial)) = context {
                // One trial per call: the sweep's trial loop is outside.
                let i = args.iter().position(|a| a == "--trials").unwrap_or(0) + 1;
                args[i] = "1".into();
                args.extend([
                    OsString::from("--context"),
                    c.spec().into(),
                    OsString::from("--trial-index"),
                    trial.to_string().into(),
                ]);
            }
            if let Some(e) = effort {
                args.extend([OsString::from("--effort"), OsString::from(e)]);
            }
            if let Some((i, o)) = model_price(&self.root, model) {
                args.extend([OsString::from("--price"), format!("{i},{o}").into()]);
            }
            if let Some(p) = self.pace {
                args.extend([OsString::from("--pace"), p.to_string().into()]);
            }
            if let Some(f) = model_settings(&self.root, agent) {
                args.extend([OsString::from("--model-settings"), f.into_os_string()]);
            }
            if let Some(b) = self.budget {
                let spent: f64 = attempts
                    .iter()
                    .filter(|a| a["resumed"] != true)
                    .map(|a: &Value| a["usd"].as_f64().unwrap_or(UNKNOWN_ATTEMPT_USD))
                    .sum();
                args.extend([
                    OsString::from("--max-usd"),
                    format!("{:.4}", (b - spent).max(0.0)).into(),
                ]);
            }
            // A pass stopped by an error resumes: its judged attempts are kept.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            if effort.is_none()
                && context.is_none()
                && !template.starts_with("sweep-")
                && let Some(dir) = resumable(
                    &crate::store::calibration(&self.root),
                    agent,
                    model,
                    suite,
                    template,
                    now,
                )
            {
                args.extend([OsString::from("--resume"), dir.into_os_string()]);
            }
            let doc = match run(args) {
                Ok(doc) => doc,
                Err(e) if !batches.is_empty() => {
                    error = json!(e.to_string());
                    break;
                }
                Err(e) => return Err(e),
            };
            attempts.extend(doc["attempts"].as_array().cloned().unwrap_or_default());
            error = doc["error"].clone();
            batches.push(doc);
            if !error.is_null() {
                break;
            }
        }
        Ok(
            json!({"suite": suites.join("+"), "role": batches.first().and_then(|b| b["role"].as_str()).unwrap_or("coder"), "hashes": hashes, "template": template,
                  "agent": agent, "model": model, "trials": crate::bench::CALIBRATION_TRIALS,
                  "effort": effort, "attempts": attempts, "batches": batches, "error":error}),
        )
    }
}

impl Runner for BenchRunner {
    fn calibrate_prompt(
        &mut self,
        agent: &str,
        model: &str,
        role: &str,
        setting: super::sweep::Setting,
        window: usize,
    ) -> io::Result<Value> {
        self.run_suites(
            (agent, model),
            &setting.id(),
            super::sweep::suites(role),
            None,
            None,
            |args| crate::bench::prompt_batch(args, setting, window),
        )
    }
    fn set_budget(&mut self, usd: Option<f64>) {
        self.budget = usd;
    }

    fn preflight(&self, agent: &str, model: &str) -> io::Result<()> {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_default();
        let env = |k: &str| std::env::var(k).ok();
        crate::bench::preflight(
            agent,
            model,
            &crate::bench::Probe {
                home: &home,
                env: &env,
                on_path: &crate::bench::on_path,
            },
        )
        .map_err(|m| io::Error::new(io::ErrorKind::NotFound, format!("preflight: {m}")))
    }

    fn calibrate(&mut self, agent: &str, model: &str, template: &str) -> io::Result<Value> {
        let tier = ab::tier_of_id(template).unwrap_or(Tier::T3);
        self.run_suites(
            (agent, model),
            template,
            crate::bench::tier_suites(tier),
            None,
            None,
            crate::bench::calibration_batch,
        )
    }

    fn calibrate_effort(
        &mut self,
        agent: &str,
        model: &str,
        template: &str,
        effort: &str,
    ) -> io::Result<Value> {
        // Every tier's set: the boundaries need tasks across the difficulty range.
        let suites: Vec<&str> = [Tier::T3, Tier::T2, Tier::T1]
            .iter()
            .flat_map(|t| crate::bench::tier_suites(*t).iter().copied())
            .collect();
        self.run_suites(
            (agent, model),
            template,
            &suites,
            Some(effort),
            None,
            crate::bench::calibration_batch,
        )
    }

    fn calibrate_context(
        &mut self,
        agent: &str,
        model: &str,
        template: &str,
        tier: Tier,
        setting: &super::context::Setting,
        trial: usize,
    ) -> io::Result<Value> {
        self.run_suites(
            (agent, model),
            template,
            crate::bench::tier_suites(tier),
            None,
            Some((setting, trial)),
            crate::bench::calibration_batch,
        )
    }
}

/// The newest stopped bench pass (result.json with an `error`) of this
/// agent, model, suite and template from the last 24 h, to resume.
pub fn resumable(
    dir: &Path,
    agent: &str,
    model: &str,
    suite: &str,
    template: &str,
    now: u64,
) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        let Ok(text) = crate::bench::bounded(&p.join("result.json")) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let ts = doc["timestamp"].as_u64().unwrap_or(0);
        if doc["agent"] == agent
            && doc["model"] == model
            && doc["suite"] == suite
            && doc["template"] == template
            && doc["error"].is_string()
            // Only a pass on a fingerprinted harness that is not void resumes.
            && doc["harness"].is_object()
            && (doc["void"].is_null() || doc["void"] == false)
            && now.saturating_sub(ts) <= APPROVAL_TTL_S as u64
            && best.as_ref().is_none_or(|(t, _)| ts > *t)
        {
            best = Some((ts, p));
        }
    }
    best.map(|b| b.1)
}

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

/// Passed share of a bench result's judged attempts and their count;
/// attempts the harness spoiled (`harness` set) are not judged.
pub fn pass_rate(doc: &Value) -> (f64, usize) {
    let a: Vec<&Value> = doc["attempts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["harness"].is_null())
        .collect();
    if a.is_empty() {
        return (0.0, 0);
    }
    let p = a.iter().filter(|x| x["pass"] == true).count();
    (p as f64 / a.len() as f64, a.len())
}

/// The unit of evidence is the task, not the attempt: the trials of one
/// task mostly agree, so they count once. Per task: judged trials and
/// passed trials. Attempts without a `task` are each their own task.
pub fn task_trials(doc: &Value) -> BTreeMap<String, (usize, usize)> {
    let mut out: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (i, a) in doc["attempts"].as_array().into_iter().flatten().enumerate() {
        let key = a["task"]
            .as_str()
            .map_or_else(|| format!("#{i}"), str::to_owned);
        let e = out.entry(key).or_insert((0, 0));
        if a["harness"].is_null() {
            e.0 += 1;
            e.1 += usize::from(a["pass"] == true);
        }
    }
    out
}

/// (passed tasks, judged tasks): a task passes when most of its judged
/// trials pass (2 of 3); a task with no judged trial is not judged.
pub fn task_rate(doc: &Value) -> (usize, usize) {
    let t = task_trials(doc);
    let judged: Vec<_> = t.values().filter(|(j, _)| *j > 0).collect();
    let passed = judged.iter().filter(|(j, p)| 2 * p > *j).count();
    (passed, judged.len())
}

/// A tier's verdict on its own set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The Wilson 95% low end is at least the setpoint less `MARGIN`.
    Pass,
    /// The high end is below the setpoint.
    Fail,
    /// Neither: the tasks cannot tell; nothing moves.
    Unresolved,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Pass => "pass",
            Outcome::Fail => "fail",
            Outcome::Unresolved => "unresolved",
        }
    }
}

/// How far below the setpoint a tier's low end may sit and still pass.
pub const MARGIN: f64 = 0.10;

/// Pass, fail or unresolved on `k` passed of `n` judged tasks.
pub fn decide(k: usize, n: usize, setpoint: f64) -> Outcome {
    let (lo, hi) = crate::profile::wilson(k as u32, n as u32);
    if n > 0 && lo >= setpoint - MARGIN {
        Outcome::Pass
    } else if hi < setpoint {
        Outcome::Fail
    } else {
        Outcome::Unresolved
    }
}

/// Fewest judged tasks a tier's result needs. The checklist asks 40; the
/// T3 set has 25 tasks today, so 20 (the T1 allowance) until the sets grow.
pub const MIN_TASKS: usize = 20;
/// Harness errors above this share of attempts void a result.
pub const HARNESS_CEILING: f64 = 0.10;

/// Void (Err) when harness errors pass `HARNESS_CEILING` of the attempts,
/// a task that has trials has fewer than 2 judged, or fewer than
/// `MIN_TASKS` tasks were judged.
pub fn check_judged(doc: &Value, what: &str) -> io::Result<()> {
    let all = doc["attempts"].as_array().map_or(0, Vec::len);
    let bad: u64 = harness_errors(doc).values().sum();
    if all == 0 || bad as f64 > HARNESS_CEILING * all as f64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{what}: void, {bad} of {all} attempts spoiled by the harness (ceiling {:.0}%): {:?}",
                HARNESS_CEILING * 100.0,
                harness_errors(doc)
            ),
        ));
    }
    let trials = task_trials(doc);
    let has_tasks = doc["attempts"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|a| a["task"].is_string());
    if has_tasks && let Some((t, (j, _))) = trials.iter().find(|(_, (j, _))| *j < 2) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{what}: void, task {t} has {j} judged trials (2 needed)"),
        ));
    }
    let (_, n) = task_rate(doc);
    if n < MIN_TASKS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{what}: void, {n} judged tasks (at least {MIN_TASKS} needed)"),
        ));
    }
    Ok(())
}

/// Attempts the harness spoiled, by kind.
pub fn harness_errors(doc: &Value) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for a in doc["attempts"].as_array().into_iter().flatten() {
        if let Some(k) = a["harness"].as_str() {
            *out.entry(k.to_owned()).or_insert(0) += 1;
        }
    }
    out
}

/// Tokens (in, out) and dollars a bench result spent; None where no
/// attempt reported them.
pub fn spend(doc: &Value) -> (Option<u64>, Option<u64>, Option<f64>) {
    let mut t = (None::<u64>, None::<u64>, None::<f64>);
    for a in doc["attempts"].as_array().into_iter().flatten() {
        if a["resumed"] == true {
            continue;
        }
        let total = a["tokens"].as_u64();
        let out = a["output_tokens"].as_u64();
        if let Some(n) = total.map(|n| n.saturating_sub(out.unwrap_or(0))) {
            t.0 = Some(t.0.unwrap_or(0) + n);
        }
        if let Some(n) = out {
            t.1 = Some(t.1.unwrap_or(0) + n);
        }
        if let Some(u) = a["usd"].as_f64() {
            t.2 = Some(t.2.unwrap_or(0.0) + u);
        }
    }
    t
}

/// Dollars charged for an attempt whose cost is unknown, against the cap.
pub const UNKNOWN_ATTEMPT_USD: f64 = 0.05;
/// Default dollar cap per agent per calibration (OpenRouter agents).
pub const DEFAULT_MAX_USD: f64 = 1.0;
/// Quota used (% of the week) above which no calibration starts.
pub const QUOTA_MAX_USED: f64 = 50.0;
/// Tokens assumed per attempt in a plan's estimate.
pub const EST_TOKENS_PER_ATTEMPT: u64 = 30_000;
/// An approval token's lifetime, seconds.
pub const APPROVAL_TTL_S: i64 = 24 * 3600;

/// Spend of one calibration so far, kept across errors.
#[derive(Clone, Debug, Default)]
pub struct Spend {
    pub tin: Option<u64>,
    pub tout: Option<u64>,
    pub usd: Option<f64>,
    /// Attempts whose dollars are unknown (charged `UNKNOWN_ATTEMPT_USD`).
    pub unknown_usd: u64,
    pub attempts: u64,
    pub harness: BTreeMap<String, u64>,
    batches: Vec<Value>,
}

impl Spend {
    /// Keep suite boundaries for pooling. Account for the interrupted suite
    /// before propagating its error, even when no trial could be judged.
    fn record(&mut self, doc: &Value) -> io::Result<()> {
        if let Some(batches) = doc["batches"].as_array() {
            self.batches.extend_from_slice(batches);
        } else {
            self.batches.push(doc.clone());
        }
        let (i, o, u) = spend(doc);
        self.tin = i.map(|i| self.tin.unwrap_or(0) + i).or(self.tin);
        self.tout = o.map(|o| self.tout.unwrap_or(0) + o).or(self.tout);
        self.usd = u.map(|u| self.usd.unwrap_or(0.0) + u).or(self.usd);
        for a in doc["attempts"].as_array().into_iter().flatten() {
            if a["resumed"] == true {
                continue;
            }
            self.attempts += 1;
            self.unknown_usd += u64::from(a["usd"].as_f64().is_none());
        }
        for (k, v) in harness_errors(doc) {
            *self.harness.entry(k).or_insert(0) += v;
        }
        if let Some(reason) = doc["error"].as_str().or(doc["reason"].as_str()) {
            return Err(io::Error::other(reason.to_owned()));
        }
        Ok(())
    }

    /// Dollars counted against the cap: known plus unknown at the maximum.
    pub fn charged(&self) -> f64 {
        self.usd.unwrap_or(0.0) + self.unknown_usd as f64 * UNKNOWN_ATTEMPT_USD
    }

    pub fn to_json(&self) -> Value {
        json!({"tokens": {"in": self.tin, "out": self.tout}, "usd": self.usd,
               "charged_estimated": self.unknown_usd > 0,
               "unknown_usd_attempts": self.unknown_usd, "charged_usd": self.charged(),
               "attempts": self.attempts, "harness": self.harness})
    }
}

/// A calibration's outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    pub tier: Tier,
    pub template: String,
    pub rate: f64,
    pub results: Vec<Value>,
    pub gains: Value,
    /// `{tokens: {in, out}, usd, attempts, harness}` over every pass.
    pub cost: Value,
}

/// Smallest pass-rate change between adjacent tiers that counts as an effect.
pub const MIN_EFFECT: f64 = 0.1;

/// Gains are the PID constants for every agent (scale 1): gains scaled from
/// two noisy suite rates could freeze the controller (scale 0.5 needs a
/// landed rate of 0.41 before the first step), and the interval rule
/// already gates each tier move. Per-model gains wait for real-run evidence.
pub fn gains(_best: &[(Tier, f64)]) -> Value {
    json!({"kp": pid::KP, "ki": pid::KI, "kd": pid::KD, "scale": 1.0})
}

/// One template on one tier's set: the result row, or Err when the set is
/// missing, the pass is void, or the spend cap is reached. Spend is added
/// to `cost` before any check, so it is kept on every exit.
fn measure(
    runner: &mut dyn Runner,
    agent: &str,
    model: &str,
    tier: Tier,
    setpoint: f64,
    cap: Option<f64>,
    cost: &mut Spend,
) -> io::Result<Value> {
    // The oldest template of the tier: best-of-N would bias the rate up.
    let t = ab::candidates(tier)
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::other(format!("no template for {}", tier.name())))?;
    runner.set_budget(cap.map(|c| (c - cost.charged()).max(0.0)));
    let doc = runner.calibrate(agent, model, &t)?;
    cost.record(&doc)?;
    if let Some(cap) = cap
        && cost.charged() > cap
    {
        return Err(io::Error::other(format!(
            "calibration of {agent} ({model}) stopped at the spend cap: ${:.2} charged of ${cap:.2} (unknown costs counted at ${UNKNOWN_ATTEMPT_USD} each); no tier changed",
            cost.charged()
        )));
    }
    check_judged(&doc, &format!("calibration of {agent} ({model}) with {t}"))?;
    let (k, n) = task_rate(&doc);
    let ci = crate::profile::wilson(k as u32, n as u32);
    let outcome = decide(k, n, setpoint);
    let (_, attempts_judged) = pass_rate(&doc);
    Ok(
        json!({"role":"coder", "tier": tier.name(), "template": t, "pass_rate": k as f64 / n as f64,
               "n": n, "passed": k, "unit": "task", "attempts_judged": attempts_judged,
               "ci95": [ci.0, ci.1], "outcome": outcome.name(),
               "harness": harness_errors(&doc), "suite": doc["suite"], "hashes": doc["hashes"]}),
    )
}

fn outcome_of(r: &Value) -> Outcome {
    match r["outcome"].as_str() {
        Some("pass") => Outcome::Pass,
        Some("fail") => Outcome::Fail,
        _ => Outcome::Unresolved,
    }
}

/// A new agent: T3 first, a tier up only while the tier measured passes
/// (Wilson rule, `decide`) and the next tier has its own set; placed at the
/// highest tier that passed, else T3.
pub fn calibrate(
    runner: &mut dyn Runner,
    agent: &str,
    model: &str,
    setpoint: f64,
    cap: Option<f64>,
    cost: &mut Spend,
) -> io::Result<Calibration> {
    let mut results = Vec::new();
    let mut place = (Tier::T3, String::new(), 0.0);
    let mut tier = Tier::T3;
    loop {
        if !runner.has_set(tier) {
            results.push(json!({"role":"coder", "tier": tier.name(), "outcome": "no set"}));
            break;
        }
        let r = measure(runner, agent, model, tier, setpoint, cap, cost)?;
        let pass = outcome_of(&r) == Outcome::Pass;
        if pass || place.1.is_empty() {
            place = (
                tier,
                r["template"].as_str().unwrap_or_default().to_owned(),
                r["pass_rate"].as_f64().unwrap_or(0.0),
            );
        }
        results.push(r);
        if !pass || tier == Tier::T1 {
            break;
        }
        tier = raise_tier(tier);
    }
    if place.1.is_empty() {
        return Err(io::Error::other(format!(
            "calibration of {agent} ({model}): the T3 set is missing"
        )));
    }
    Ok(Calibration {
        tier: place.0,
        template: place.1,
        rate: place.2,
        results,
        gains: gains(&[]),
        cost: cost.to_json(),
    })
}

/// Where calibration spend is recorded, under the state dir.
pub const COST_LEDGER: &str = "records/calibration.jsonl";

/// A calibration's spend as an orchestration task (task-start + task-end).
pub fn cost_records(agent: &str, model: &str, now: &str, why: &str, cost: &Value) -> [Value; 2] {
    let id = format!("tune-{agent}-{now}");
    let task = format!("tune {agent}");
    [
        json!({"ts": now, "event": "task-start", "run_id": id, "task": task,
               "role": "orchestration", "agent": agent, "model": model,
               "objective": format!("calibration ({why})")}),
        json!({"ts": now, "event": "task-end", "run_id": id, "task": task,
               "role": "orchestration", "agent": agent, "model": model,
               "result": "calibration", "calibration": true,
               "tokens": {"in": cost["tokens"]["in"], "out": cost["tokens"]["out"],
                          "source": "bench"},
               "usd": cost["usd"], "charged_usd": cost["charged_usd"],
               "attempts": cost["attempts"], "harness": cost["harness"],
               "error": cost["error"]}),
    ]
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
        .filter(|e| {
            e["agent"]
                .as_str()
                .is_some_and(|a| hourly::agent_name(a) == agent)
        })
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
        .filter_map(|e| e["agent"].as_str().map(hourly::agent_name))
        .filter(|a| !a.is_empty() && !a.starts_with('_'))
        .filter(|a| !placed(&state["agents"][a]))
        .filter(|a| !held_off(&off, a, now))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The agent's weekly quota used (%) at `now`: the newest weekly probe of
/// its pool seen by then; 0 once that probe's reset has passed (a fresh
/// week, within seven days of it). None when no reading is known, or when a
/// later probe failed: a paid pass starts on a fresh figure only.
pub fn quota_used(records: &[Value], agent: &str, now: DateTime<Utc>) -> Option<f64> {
    let p = pool(agent)?;
    let lines = pace::readings(records);
    let (_, read, reset, used) = pace::probes(&lines)
        .into_iter()
        .filter(|(pl, seen, _, _)| *pl == p && *seen <= now)
        .max_by_key(|x| x.1)?;
    let failed = |r: &Value| {
        let at = r["observed_at"].as_str().or_else(|| r["ts"].as_str());
        r["event"] == "probe"
            && r["failed"].is_string()
            && r["window"] == "weekly"
            && pace::key(r.get("agent")) == Some(p)
            && at
                .and_then(crate::report::hourly::parse_time)
                .is_some_and(|t| t > read && t <= now)
    };
    if now < reset {
        used.as_f64().filter(|_| !records.iter().any(failed))
    } else if now < reset + chrono::Duration::days(7) {
        Some(0.0)
    } else {
        None
    }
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
    /// Owner override for this one `--agent` pass: calibrate even though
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

fn stamp(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn probation(tier: Tier, since: &str, need: usize, demotions: u64, t3_failed: u64) -> Value {
    json!({"tier": tier.name(), "since": since, "need": need, "max": PROBATION_MAX,
           "demotions": demotions, "t3_failed": t3_failed,
           "limits": {"stall_minutes": STALL_MINUTES, "cross_repo": false, "review": "every"}})
}

/// Graduate (Some(true)), demote (Some(false)) or wait (None) on `k` landed
/// of `n` judged probation runs.
pub fn probation_verdict(k: usize, n: usize, need: usize, setpoint: f64) -> Option<bool> {
    if n < need {
        return None;
    }
    let (lo, hi) = crate::profile::wilson(k as u32, n as u32);
    if lo >= setpoint - TOLERANCE {
        Some(true)
    } else if hi < setpoint {
        Some(false)
    } else if n >= PROBATION_MAX {
        Some(k as f64 / n as f64 >= setpoint - TOLERANCE / 2.0)
    } else {
        None
    }
}

/// Set tier, template (the calibration pick), level and gains for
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

fn set_gains(a: &mut Value, model: &str, g: &Value) {
    if !a["gains"].is_object() {
        a["gains"] = json!({});
    }
    a["gains"][model] = g.clone();
}

/// Attempts a calibration of `tiers` (from T3) costs at most.
fn planned_attempts(runner: &dyn Runner, tiers: &[Tier]) -> u64 {
    tiers
        .iter()
        .filter(|t| runner.has_set(**t))
        .map(|t| {
            let tasks: usize = crate::bench::tier_suites(*t)
                .iter()
                .filter_map(|s| crate::bench::suite(s))
                .map(|s| s["tasks"].as_array().map_or(0, Vec::len))
                .sum();
            (tasks * crate::bench::CALIBRATION_TRIALS) as u64
        })
        .sum()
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
        if !a["history"].is_array() {
            a["history"] = json!([]);
        }
        a["history"].as_array_mut().unwrap().push(ev.clone());
        self.events.push(ev);
    }

    /// The dollar cap that applies to `agent` (OpenRouter agents), if any.
    fn cap(&self, agent: &str) -> Option<f64> {
        agent.ends_with("-OR").then_some(self.max_usd)
    }

    /// The plan row of a calibration, or a refusal (off.json, quota).
    fn gate(&self, runner: &dyn Runner, agent: &str, model: &str, tiers: &[Tier]) -> Value {
        let sweep = if self.sweep && crate::bench::supports_effort(agent) {
            planned_attempts(runner, &[Tier::T3, Tier::T2, Tier::T1])
                * super::effort::EFFORTS.len() as u64
        } else {
            0
        };
        let attempts = planned_attempts(runner, tiers) + sweep;
        let used = quota_used(self.records, agent, self.at);
        let mut row = json!({"agent": agent, "model": model, "attempts": attempts,
            "effort_sweep_attempts": sweep,
            "est_tokens": attempts * EST_TOKENS_PER_ATTEMPT,
            "est_usd": self.cap(agent).map(|c| (attempts as f64 * UNKNOWN_ATTEMPT_USD).min(c)),
            "max_usd": self.cap(agent), "quota_used_pct": used,
            "quota_share_pct": null,
            "suites": tiers.iter().filter(|t| runner.has_set(**t)).map(|t| {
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

    /// The effort sweep: each effort level over every tier's set with the
    /// placed template; per task (2 of 3 trials) pass against difficulty by
    /// the shared spec; the critical points become the cut-offs planning's
    /// classifier reads (`tune.effort_cutoffs.MODEL`).
    fn sweep_effort(
        &self,
        runner: &mut dyn Runner,
        agent: &str,
        model: &str,
        template: &str,
        cost: &mut Spend,
    ) -> io::Result<Value> {
        let tasks: BTreeMap<String, Value> = [Tier::T3, Tier::T2, Tier::T1]
            .iter()
            .flat_map(|t| crate::bench::tier_suites(*t).iter())
            .filter_map(|s| crate::bench::suite(s))
            .flat_map(|s| s["tasks"].as_array().cloned().unwrap_or_default())
            .filter_map(|t| Some((t["id"].as_str()?.to_owned(), t)))
            .collect();
        let mut levels: Vec<(&str, Vec<(f64, bool)>)> = vec![];
        let mut rates = vec![];
        for (i, e) in super::effort::EFFORTS.iter().enumerate() {
            runner.set_budget(self.cap(agent).map(|c| (c - cost.charged()).max(0.0)));
            let doc = runner.calibrate_effort(agent, model, template, e)?;
            cost.record(&doc)?;
            if let Some(cap) = self.cap(agent)
                && cost.charged() > cap
            {
                return Err(io::Error::other(format!(
                    "effort sweep of {agent} ({model}) stopped at the spend cap"
                )));
            }
            check_judged(&doc, &format!("effort sweep of {agent} ({model}) at {e}"))?;
            let mut diff: BTreeMap<String, f64> = BTreeMap::new();
            for a in doc["attempts"].as_array().into_iter().flatten() {
                if let Some(id) = a["task"].as_str() {
                    let d = tasks.get(id).map_or_else(
                        || a["difficulty"].as_f64().unwrap_or(0.5),
                        |t| super::effort::difficulty(&self.spec, &super::effort::task_features(t)),
                    );
                    diff.insert(id.to_owned(), d);
                }
            }
            let points: Vec<(f64, bool)> = task_trials(&doc)
                .into_iter()
                .filter(|(_, (j, _))| *j > 0)
                .map(|(id, (j, p))| (diff.get(&id).copied().unwrap_or(0.5), 2 * p > j))
                .collect();
            let (k, n) = task_rate(&doc);
            rates.push((e.to_string(), k, n, i as f64));
            levels.push((e, points));
        }
        let boundaries =
            super::effort::critical_points(&levels, self.setpoint, super::effort::CALIBRATION_SEED);
        let mut cut = super::effort::cutoffs(&boundaries);
        cut["cheapest_overall"] = json!(super::effort::cheapest_passing(&rates, self.setpoint));
        cut["tasks_per_effort"] = json!(levels.first().map_or(0, |l| l.1.len()));
        cut["at"] = json!(self.now);
        Ok(cut)
    }

    /// The tiers and templates a context sweep of a tuned agent runs: T3,
    /// plus T2 when the model is placed at T2 or above.
    fn context_tiers(runner: &dyn Runner, a: &Value) -> Vec<(Tier, String)> {
        let placed = a["tune"]["tier"]
            .as_str()
            .and_then(tier_named)
            .unwrap_or(Tier::T3);
        let mut tiers = vec![Tier::T3];
        if tier_level(placed) < tier_level(Tier::T3) {
            tiers.push(Tier::T2);
        }
        tiers
            .into_iter()
            .filter(|t| runner.has_set(*t))
            .filter_map(|t| Some((t, ab::candidates(t).into_iter().next()?)))
            .collect()
    }

    /// `--context-sweep`: the context grid of a tuned agent, settings
    /// interleaved inside each trial (trial loop outside, so every setting
    /// sees the same tasks at about the same time); the best setting per
    /// model by paired per-task comparison is stored as advice
    /// (`tune.context_best.MODEL`), never applied by dispatch.
    fn context_sweep(
        &mut self,
        runner: &mut dyn Runner,
        a: &mut Value,
        agent: &str,
        model: &str,
    ) -> io::Result<Value> {
        let why = "context sweep";
        let grid = super::context::grid(agent);
        let tiers = Self::context_tiers(runner, a);
        let tasks: u64 = tiers
            .iter()
            .flat_map(|(t, _)| crate::bench::tier_suites(*t).iter())
            .filter_map(|s| crate::bench::suite(s))
            .map(|s| s["tasks"].as_array().map_or(0, Vec::len) as u64)
            .sum();
        let trials = crate::bench::CALIBRATION_TRIALS;
        let attempts = grid.len() as u64 * tasks * trials as u64;
        let per_attempt = model_price(self.root, model).map(|(i, o)| {
            let t = EST_TOKENS_PER_ATTEMPT as f64;
            (t * 0.9 * i + t * 0.1 * o) / 1e6
        });
        let used = quota_used(self.records, agent, self.at);
        let mut plan = json!({"agent": agent, "model": model, "kind": "context_sweep",
            "tiers": tiers.iter().map(|(t, tpl)| json!({"tier": t.name(), "template": tpl})).collect::<Vec<_>>(),
            "grid": grid.iter().map(super::context::Setting::spec).collect::<Vec<_>>(),
            "settings": grid.len(), "tasks": tasks, "trials": trials,
            "attempts": attempts, "est_tokens": attempts * EST_TOKENS_PER_ATTEMPT,
            "est_usd_per_attempt": per_attempt.unwrap_or(UNKNOWN_ATTEMPT_USD),
            "est_usd_priced": per_attempt.is_some(),
            "est_usd": attempts as f64 * per_attempt.unwrap_or(UNKNOWN_ATTEMPT_USD),
            "max_usd": self.cap(agent), "quota_used_pct": used});
        let refused = if grid.is_empty() {
            Some(format!("{agent}: its CLI has no context lever"))
        } else if !placed(a) {
            Some("not tuned yet: calibrate first (the sweep runs at the placed tiers)".to_owned())
        } else if tiers.is_empty() {
            Some("no calibration set to sweep on".to_owned())
        } else {
            self.refused(agent, used)
        };
        if let Some(r) = refused {
            plan["refused"] = json!(r);
        }
        if let Some(r) = self.refusal(&plan, why) {
            return Ok(r);
        }
        if self.dry {
            return Ok(
                json!({"agent": agent, "model": model, "action": "would sweep context",
                       "why": why, "plan": plan}),
            );
        }
        runner.preflight(agent, model)?;
        let mut cost = Spend::default();
        let mut runs: Vec<(String, Vec<Value>)> = grid.iter().map(|g| (g.spec(), vec![])).collect();
        let mut fingerprints = BTreeMap::new();
        let res = (|| -> io::Result<()> {
            for trial in 1..=trials {
                for (tier, tpl) in &tiers {
                    for i in super::context::interleave(grid.len(), trial) {
                        runner.set_budget(self.cap(agent).map(|c| (c - cost.charged()).max(0.0)));
                        let doc =
                            runner.calibrate_context(agent, model, tpl, *tier, &grid[i], trial)?;
                        cost.record(&doc)?;
                        if let Some(cap) = self.cap(agent)
                            && cost.charged() > cap
                        {
                            return Err(io::Error::other(format!(
                                "context sweep of {agent} ({model}) stopped at the spend cap: ${:.2} charged of ${cap:.2}; no setting selected",
                                cost.charged()
                            )));
                        }
                        fingerprints.insert(grid[i].spec(), doc["harness"].clone());
                        runs[i]
                            .1
                            .extend(doc["attempts"].as_array().cloned().unwrap_or_default());
                    }
                }
            }
            // Judged enough once every trial ran (one call holds one trial).
            for (spec, attempts) in &runs {
                check_judged(
                    &json!({"attempts": attempts}),
                    &format!("context sweep of {agent} ({model}) at {spec}"),
                )?;
            }
            Ok(())
        })();
        if let Err(e) = res {
            self.failed(a, agent, model, why, &cost, &e);
            return Err(e);
        }
        self.charge(agent, model, why, &cost, None);
        evidence::retain(a, model, &cost.batches, self.at.timestamp() as u64, None);
        let best = super::context::best(&runs, UNKNOWN_ATTEMPT_USD, MIN_EFFECT);
        if let Some(b) = &best {
            let mut stored = b.clone();
            stored["at"] = json!(self.now);
            stored["tiers"] = plan["tiers"].clone();
            stored["harness"] = json!(fingerprints);
            stored["cost"] = cost.to_json();
            stored["applied"] = json!(false);
            if !a["tune"]["context_best"].is_object() {
                a["tune"]["context_best"] = json!({});
            }
            a["tune"]["context_best"][model] = stored;
        }
        let ev = json!({"ts": self.now, "event": "tune", "action": "context_sweep",
                        "agent": agent, "model": model, "best": best, "cost": cost.to_json()});
        self.log(a, ev);
        Ok(
            json!({"agent": agent, "model": model, "action": "context swept",
                  "why": why, "context_best": best}),
        )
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
        let plan = self.gate(runner, agent, model, &[Tier::T3, Tier::T2, Tier::T1]);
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
        set_gains(a, model, &c.gains);
        let measurements = a["tune"]["measurements"].take();
        let prompt_best = a["tune"]["prompt_best"].take();
        let prompt_sweeps = a["tune"]["prompt_sweeps"].take();
        a["tune"] = json!({
            "model": model, "role":"coder", "suite": "calibration", "suite_version": suite_version(),
            "calibrated_at": self.now, "tier": c.tier.name(), "template": c.template,
            "level": level, "rate": c.rate, "gains": c.gains, "results": c.results,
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
                        "gains": c.gains, "results": c.results, "harness": c.cost["harness"]});
        self.log(a, ev);
        Ok(
            json!({"agent": agent, "model": model, "action": "calibrated", "why": why,
                  "tune": a["tune"]}),
        )
    }

    /// (e): graduate, demote or wait.
    fn probation(&mut self, a: &mut Value, agent: &str, model: &str) -> Value {
        let p = a["tune"]["probation"].clone();
        // Probations kept before T661 counted by position; they restart
        // from the calibration time.
        let since = p["since"]
            .as_str()
            .or(a["tune"]["calibrated_at"].as_str())
            .unwrap_or("")
            .to_owned();
        let need = p["need"].as_u64().unwrap_or(PROBATION_RUNS as u64) as usize;
        let tier = tier_named(p["tier"].as_str().unwrap_or("")).unwrap_or(Tier::T3);
        // PID joins final outcomes by run id but does not retain dispatch tags.
        // Legacy ledgers omitted tier. Explicit advisory/null is not a tier.
        let excluded: std::collections::BTreeSet<&str> = self
            .ledger
            .iter()
            .filter(|e| matches!(e["event"].as_str(), Some("start" | "end" | "outcome")))
            .filter(|e| {
                e["calibration"] == true
                    || e["result"] == "calibration"
                    || e["cross_repo"] == true
                    || e["reviewed"] == false
                    || e.get("tier").is_some_and(|t| t != tier.name())
            })
            .filter_map(|e| e["run_id"].as_str())
            .collect();
        let runs = pid::judged_runs(self.ledger)
            .remove(&(agent.to_owned(), model.to_owned()))
            .unwrap_or_default();
        let window: Vec<&pid::Run> = runs
            .iter()
            .filter(|r| since.is_empty() || r.start.as_str() > since.as_str())
            .filter(|r| !excluded.contains(r.id.as_str()))
            .take(PROBATION_MAX)
            .collect();
        let (n, k) = (window.len(), window.iter().filter(|r| r.landed).count());
        let Some(pass) = probation_verdict(k, n, need, self.setpoint) else {
            return json!({"agent": agent, "model": model, "action": "probation",
                          "done": n, "need": need, "max": PROBATION_MAX, "landed": k,
                          "tier": tier.name(), "limits": p["limits"]});
        };
        let rate = k as f64 / n as f64;
        let ci = crate::profile::wilson(k as u32, n as u32);
        let mut alert = Value::Null;
        let action = if pass {
            a["tune"]["status"] = json!("graduated");
            a["tune"]["probation"] = Value::Null;
            a["tune"]["graduated_at"] = json!(self.now);
            "graduated"
        } else {
            let to = drop_tier(tier);
            let level = if to == tier {
                pid::MAX_LEVEL
            } else {
                tier_level(to)
            };
            let template = a["tune"]["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["tier"] == to.name())
                .fold(None::<&Value>, |best, r| {
                    let rate = |v: &Value| v["pass_rate"].as_f64().unwrap_or(0.0);
                    // Oldest template on a tie: only a strictly better one replaces it.
                    match best {
                        Some(b) if rate(r) <= rate(b) => Some(b),
                        _ => Some(r),
                    }
                })
                .and_then(|r| r["template"].as_str().map(str::to_owned))
                .unwrap_or_else(|| ab::candidates(to)[0].clone());
            let demotions = p["demotions"].as_u64().unwrap_or(0) + 1;
            let t3_failed = p["t3_failed"].as_u64().unwrap_or(0) + u64::from(tier == Tier::T3);
            apply(a, model, to, &template, level, self.now);
            a["tune"]["tier"] = json!(to.name());
            a["tune"]["template"] = json!(template);
            a["tune"]["level"] = json!(level);
            if t3_failed >= T3_FAIL_CAP {
                // No more scaffolding to add: stop retrying and tell the owner.
                alert = json!({"ts": self.now, "agent": agent, "model": model,
                               "t3_failed": t3_failed,
                               "message": format!("{agent} ({model}) failed {t3_failed} probations at T3; the tune loop stopped: review the agent or its model")});
                a["tune"]["status"] = json!("stuck");
                a["tune"]["probation"] = Value::Null;
                a["tune"]["alert"] = alert.clone();
                "stuck"
            } else {
                a["tune"]["probation"] = probation(to, self.now, need, demotions, t3_failed);
                "demoted"
            }
        };
        let ev = json!({"ts": self.now, "event": "tune", "action": action, "agent": agent,
                        "model": model, "probation_rate": rate, "n": n, "landed": k,
                        "ci95": [ci.0, ci.1], "alert": alert,
                        "tier": a["tune"]["tier"], "template": a["tune"]["template"],
                        "level": a["tune"]["level"]});
        self.log(a, ev);
        json!({"agent": agent, "model": model, "action": action, "probation_rate": rate,
               "n": n, "alert": alert, "tune": a["tune"]})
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
        let plan = self.gate(runner, agent, model, &tiers);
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
            if !runner.has_set(old) {
                results.push(json!({"role":"coder", "tier": old.name(), "outcome": "no set"}));
                return Ok(());
            }
            let r = measure(runner, agent, model, old, self.setpoint, cap, &mut cost)?;
            let here = outcome_of(&r);
            results.push(r);
            match here {
                Outcome::Fail if drop_tier(old) != old => target = Some(drop_tier(old)),
                Outcome::Pass if up != old && runner.has_set(up) => {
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
        t["gains"] = gains(&[]);
        t["results"] = json!(results);
        t["cost"] = cost;
        t["pending_move"] = match (&held, target) {
            (Some(_), Some(x)) => json!(dir(x)),
            _ => Value::Null,
        };
        t["stability"] = json!({"old_tier": old.name(), "target": target.map(|x| x.name()),
                                "held": held});
        set_gains(a, model, &gains(&[]));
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
    append_to(root, ab::EVENTS, evs)
}

fn append_to(root: &Path, rel: &str, evs: &[Value]) -> io::Result<()> {
    if evs.is_empty() {
        return Ok(());
    }
    let path = root.join(rel);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for ev in evs {
        writeln!(f, "{}", serde_json::to_string(ev)?)?;
    }
    Ok(())
}

/// One `tune` pass over the state dir.
pub fn run(root: &Path, runner: &mut dyn Runner, o: &Opts) -> io::Result<Value> {
    let events = ab::read_ledger(root)?;
    let records = hourly::read_records(root).unwrap_or_default();
    run_on(root, &events, &records, runner, o)
}

/// The approval token of a plan made at `made` (unix seconds): only that
/// plan, at that time, produces it.
pub fn plan_token(plan: &Value, made: i64) -> String {
    let h = crate::bench::fnv1a(format!("{plan}|{made}").as_bytes());
    format!("{h:016x}-{made}")
}

/// Whether `token` approves `plan` at `now`: made by a dry run of this
/// same plan, under `APPROVAL_TTL_S` old.
pub fn token_approves(token: &str, plan: &Value, now: DateTime<Utc>) -> bool {
    let Some((_, made)) = token.rsplit_once('-') else {
        return false;
    };
    let Ok(made) = made.parse::<i64>() else {
        return false;
    };
    let age = now.timestamp() - made;
    (0..=APPROVAL_TTL_S).contains(&age) && plan_token(plan, made) == token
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
    "gains",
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
        let agent = hourly::agent_name(x);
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
                // Capped T3 failures: only the owner or a new model restarts it.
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
                    "reset": r.map(stamp), "calibrated_at": a["tune"]["calibrated_at"]})),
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

/// One pass. A dry run (the default the CLI and the heartbeat use) prints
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
    let now = stamp(o.now);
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
    if calibrates && !o.approved.is_some_and(|t| token_approves(t, &plan, o.now)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "a real tune pass needs the owner's yes: run it with --dry-run, show the owner the plan, and pass --approved TOKEN from that same plan (under 24 h old)",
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
    append_to(root, COST_LEDGER, &cx.costs)?;
    saved?;
    res?;
    Ok(json!({"dry_run": false, "setpoint": o.setpoint, "now": now,
              "rows": rows, "retune": retune, "approved": o.approved}))
}

/// Each agent's tune state for the profile and the Profiles slide.
pub fn summary(root: &Path) -> Value {
    let state = ab::load_state(root).unwrap_or_else(|_| json!({}));
    let rows: Vec<Value> = state["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, a)| a["tune"].is_object())
        .map(|(k, a)| {
            let t = &a["tune"];
            json!({"agent": k, "model": t["model"], "role":t["role"].as_str().unwrap_or("coder"), "tier": t["tier"], "template": t["template"],
                   "level": t["level"], "status": t["status"], "calibrated_at": t["calibrated_at"],
                   "rate": t["rate"], "gains": t["gains"], "retune": t["retune"],
                   "partial": t["partial"], "reason": t["reason"], "last_partial":t["last_partial"],
                   "probation": t["probation"]})
        })
        .collect();
    json!({"rows": rows})
}

#[cfg(test)]
mod probation_tests {
    use super::*;

    #[test]
    fn oversize_off_json_reads_as_null() {
        let root = crate::bounded::scratch("tune-off");
        fs::create_dir_all(crate::store::config_dir(&root)).unwrap();
        let path = crate::store::config(&root, "off.json");
        fs::write(&path, r#"{"Codex":true}"#).unwrap();
        assert!(read_off(&root).is_object());
        let big = format!(
            r#"{{"Codex":true}}{}"#,
            " ".repeat(crate::bounded::STATE_MAX as usize)
        );
        fs::write(&path, big).unwrap();
        assert!(read_off(&root).is_null());
    }

    const START: &str = "2026-12-18T00:00:00Z";
    const NOW: &str = "2026-12-18T01:00:00Z";

    fn records(tier: &str, result: &str, count: usize) -> Vec<Value> {
        (0..count)
            .flat_map(|i| {
                let id = format!("{tier}-{i}");
                [
                    json!({"event":"end","run_id":id,"agent":"Claude","model":"m","tier":tier,
                       "ts":"2026-12-18T00:30:00Z"}),
                    json!({"event":"outcome","run_id":id,"result":result}),
                ]
            })
            .collect()
    }

    struct Fixture;

    impl Runner for Fixture {
        fn calibrate(&mut self, _: &str, model: &str, _: &str) -> io::Result<Value> {
            assert_eq!(model, "m2");
            let attempts: Vec<Value> = (0..60)
                .map(|i| json!({"task": format!("t{}", i / 3), "pass": true, "usd": 0.0}))
                .collect();
            Ok(json!({"attempts": attempts}))
        }
        fn has_set(&self, _: Tier) -> bool {
            true
        }
    }

    fn step(a: &mut Value, events: &[Value]) -> Value {
        let quota = [
            json!({"event":"probe","window":"weekly","agent":"Claude","used_pct":5,
                            "ts":START,"resets_at":"2026-12-24T00:00:00Z"}),
        ];
        let mut cx = Ctx {
            ledger: events,
            records: &quota,
            off: Value::Null,
            events: vec![],
            costs: vec![],
            now: NOW,
            at: hourly::parse_time(NOW).unwrap(),
            setpoint: 0.7,
            max_usd: DEFAULT_MAX_USD,
            dry: false,
            spec: Value::Null,
            sweep: false,
            root: Path::new("."),
        };
        let model = current_model(events, "Claude").unwrap();
        cx.tune_agent(&mut Fixture, a, "Claude", &model).unwrap()
    }

    fn initial() -> Value {
        json!({"tune":{"model":"m","status":"probation","probation":probation(Tier::T1, START, 10, 0, 0)}})
    }

    #[test]
    fn demotion_restarts_the_window_and_model_change_replaces_it() {
        let mut a = initial();
        let mut events = records("T1", "failed", 10);
        assert_eq!(step(&mut a, &events)["action"], "demoted");
        let p = &a["tune"]["probation"];
        assert_eq!(p["tier"], "T2");
        assert_eq!(p["need"], 10);
        assert_eq!(p["limits"], initial()["tune"]["probation"]["limits"]);
        events.extend(records("T2", "landed", 10));
        assert_eq!(step(&mut a, &events)["done"], 0);

        events.push(json!({"event":"start","agent":"Claude","model":"m2","ts":NOW}));
        events.push(
            json!({"event":"end","agent":"Claude","model":"bench","calibration":true,"ts":NOW}),
        );
        let row = step(&mut a, &events);
        assert_eq!(row["why"], "model changed");
        assert_eq!(a["tune"]["model"], "m2");
        assert_eq!(a["tune"]["probation"], probation(Tier::T1, NOW, 10, 0, 0));
    }

    #[test]
    fn only_real_runs_at_the_chosen_tier_advance_probation() {
        let mut a = initial();
        let mut events = records("T2", "landed", 40);
        events.extend(records("advisory", "landed", 1));
        for (i, (key, value)) in [
            ("calibration", true),
            ("cross_repo", true),
            ("reviewed", false),
        ]
        .into_iter()
        .enumerate()
        {
            let mut pair = records("T1", "landed", 1);
            for record in &mut pair {
                record["run_id"] = json!(format!("excluded-{i}"));
            }
            pair[0][key] = json!(value);
            events.extend(pair);
        }
        events.extend(records("T1", "landed", 9));
        let row = step(&mut a, &events);
        assert_eq!(row["done"], 9, "{row}");
        assert_eq!(
            row["limits"],
            json!({"stall_minutes":15,"cross_repo":false,"review":"every"})
        );
        events.extend(records("T1", "landed", 10).into_iter().skip(18));
        assert_eq!(step(&mut a, &events)["action"], "graduated");
        assert!(a["tune"]["probation"].is_null());
    }
}
