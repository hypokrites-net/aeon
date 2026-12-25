// SPDX-License-Identifier: BSD-3-Clause
//! What calibrations cost, and the caps that hold them back.
use super::*;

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
    pub(super) batches: Vec<Value>,
}

impl Spend {
    /// Keep suite boundaries for pooling. Account for the interrupted suite
    /// before propagating its error, even when no trial could be judged.
    pub(super) fn record(&mut self, doc: &Value) -> io::Result<()> {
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

/// Attempts a calibration of `tiers` (from T3) costs at most.
pub(super) fn planned_attempts(tiers: &[Tier]) -> u64 {
    tiers
        .iter()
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
