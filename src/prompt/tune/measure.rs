// SPDX-License-Identifier: BSD-3-Clause
//! A calibration's pass rate and what follows from it.
use super::*;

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
    let (lo, hi) = crate::profile::wilson(k as u64, n as u64);
    if n > 0 && lo >= setpoint - MARGIN {
        Outcome::Pass
    } else if hi < setpoint {
        Outcome::Fail
    } else {
        Outcome::Unresolved
    }
}

/// Fewest judged tasks a tier's result needs; the smallest set has 21.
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

/// A calibration's outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    pub tier: Tier,
    pub template: String,
    pub rate: f64,
    pub results: Vec<Value>,
    /// `{tokens: {in, out}, usd, attempts, harness}` over every pass.
    pub cost: Value,
}

/// Smallest pass-rate change between adjacent tiers that counts as an effect.
pub const MIN_EFFECT: f64 = 0.1;

/// One template on one tier's set: the result row, or Err when the pass is
/// void, or the spend cap is reached. Spend is added
/// to `cost` before any check, so it is kept on every exit.
pub(super) fn measure(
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
    let ci = crate::profile::wilson(k as u64, n as u64);
    let outcome = decide(k, n, setpoint);
    let (_, attempts_judged) = pass_rate(&doc);
    Ok(
        json!({"role":"coder", "tier": tier.name(), "template": t, "pass_rate": k as f64 / n as f64,
               "n": n, "passed": k, "unit": "task", "attempts_judged": attempts_judged,
               "ci95": [ci.0, ci.1], "outcome": outcome.name(),
               "harness": harness_errors(&doc), "suite": doc["suite"], "hashes": doc["hashes"]}),
    )
}

pub(super) fn outcome_of(r: &Value) -> Outcome {
    match r["outcome"].as_str() {
        Some("pass") => Outcome::Pass,
        Some("fail") => Outcome::Fail,
        _ => Outcome::Unresolved,
    }
}

/// A new agent: T3 first, a tier up only while the tier measured passes
/// (Wilson rule, `decide`); placed at the highest tier that passed, else T3.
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
    Ok(Calibration {
        tier: place.0,
        template: place.1,
        rate: place.2,
        results,
        cost: cost.to_json(),
    })
}
