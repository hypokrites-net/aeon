// SPDX-License-Identifier: BSD-3-Clause
//! Independent prompt measurements. Never change placement or probation.
use super::{Ctx, Runner, Spend, UNKNOWN_ATTEMPT_USD, evidence};
use crate::{
    bench::{self, CALIBRATION_TRIALS},
    prompt::sweep::{self, Setting},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io};

#[derive(Serialize)]
struct Cell {
    #[serde(flatten)]
    setting: Setting,
    passed: u32,
    judged: u32,
    accuracy: f64,
    repeat_rates: Vec<f64>,
    stddev: f64,
    ci95: (f64, f64),
    charged_usd: f64,
}

impl Cell {
    fn measure(setting: Setting, doc: &Value) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "prompt cell needs three judged repeats",
            )
        };
        let mut trials = [(0u32, 0u32); CALIBRATION_TRIALS];
        let mut seen = BTreeSet::new();
        let mut charged_usd = 0.;
        for a in doc["attempts"].as_array().ok_or_else(invalid)? {
            let trial = a["trial"]
                .as_u64()
                .and_then(|n| n.checked_sub(1))
                .ok_or_else(invalid)?;
            let (passed, judged) = trials.get_mut(trial as usize).ok_or_else(invalid)?;
            let task = a["task"].as_str().ok_or_else(invalid)?;
            charged_usd += a["usd"].as_f64().unwrap_or(UNKNOWN_ATTEMPT_USD);
            // Never promote a subsequent retry, even after a spoiled first try.
            if !seen.insert((task, trial)) || !a["harness"].is_null() {
                continue;
            }
            *judged += 1;
            *passed += u32::from(a["pass"].as_bool().ok_or_else(invalid)?);
        }
        if trials.iter().any(|&(_, n)| n == 0) {
            return Err(invalid());
        }
        let passed = trials.iter().map(|p| p.0).sum();
        let judged = trials.iter().map(|p| p.1).sum();
        let repeat_rates: Vec<_> = trials
            .iter()
            .map(|&(p, n)| f64::from(p) / f64::from(n))
            .collect();
        let mut rates = repeat_rates.clone();
        rates.sort_by(f64::total_cmp);
        let mean = rates.iter().sum::<f64>() / rates.len() as f64;
        let variance =
            rates.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (rates.len() - 1) as f64;
        Ok(Self {
            setting,
            passed,
            judged,
            accuracy: f64::from(passed) / f64::from(judged),
            repeat_rates,
            stddev: variance.sqrt(),
            ci95: crate::profile::wilson(passed.into(), judged.into()),
            charged_usd,
        })
    }

    fn best(cells: &[Self]) -> &Self {
        cells
            .iter()
            .min_by(|a, b| {
                b.accuracy
                    .total_cmp(&a.accuracy)
                    .then_with(|| a.stddev.total_cmp(&b.stddev))
                    .then_with(|| a.charged_usd.total_cmp(&b.charged_usd))
            })
            .unwrap()
    }
}

impl Ctx<'_> {
    pub(super) fn prompt_sweep(
        &mut self,
        runner: &mut dyn Runner,
        a: &mut Value,
        agent: &str,
        model: &str,
        role: &str,
    ) -> io::Result<Value> {
        let why = "prompt sweep";
        let roles = if role == "all" {
            &sweep::ROLES[..]
        } else {
            std::slice::from_ref(&role)
        };
        let used = super::quota_used(self.records, agent, self.at);
        let mut plan = json!({"agent":agent,"model":model,"kind":"prompt_sweep","roles":roles,
            "trials":CALIBRATION_TRIALS,"quota_used_pct":used,"max_usd":self.cap(agent)});
        let window = crate::agents::context_window(self.root, agent, model);
        if let Some(reason) = self
            .refused(agent, used)
            .or_else(|| window.as_ref().err().map(ToString::to_string))
        {
            plan["refused"] = json!(reason);
            return Ok(self.refusal(&plan, why).unwrap());
        }
        let window = window?;
        let grid = sweep::grid(window);
        let mut tasks = 0;
        let mut hashes = json!({});
        for &role in roles {
            if sweep::suites(role).is_empty() {
                return Err(io::Error::other("unknown prompt role"));
            }
            for &name in sweep::suites(role) {
                bench::check_verified(name)?;
                let suite = bench::suite(name).unwrap();
                hashes[name] = json!(bench::suite_hash(&suite));
                for task in suite["tasks"].as_array().unwrap() {
                    tasks += 1;
                    // Check every style at the smallest size before spending anything.
                    for &setting in grid.iter().take_while(|s| s.size == grid[0].size) {
                        if let Err(e) = bench::sweep_prompt(task, setting, window) {
                            plan["refused"] = json!(format!("{name} {}: {e}", task["id"]));
                            return Ok(self.refusal(&plan, why).unwrap());
                        }
                    }
                }
            }
        }
        let repeats = tasks * CALIBRATION_TRIALS;
        let attempts = repeats * grid.len();
        let tokens = grid.iter().map(|s| s.size).sum::<usize>() * repeats;
        let price = super::model_price(self.root, model);
        plan["suites"] = hashes;
        plan["reference_hash"] = json!(bench::reference_hash());
        plan["context_window"] = json!(window);
        plan["grid"] = json!(grid);
        plan["attempts"] = json!(attempts);
        plan["est_prompt_tokens"] = json!(tokens);
        plan["est_usd"] = json!(price.map_or(
            attempts as f64 * UNKNOWN_ATTEMPT_USD,
            |(i, o)| (tokens as f64 * i + attempts as f64 * 3000. * o) / 1e6
        ));
        if self.dry {
            return Ok(
                json!({"agent":agent,"model":model,"action":"would sweep prompts","plan":plan}),
            );
        }
        runner.preflight(agent, model)?;
        let mut cost = Spend::default();
        let mut results = json!({});
        let mut best = json!({});
        let res = (|| -> io::Result<()> {
            for &role in roles {
                let mut cells = Vec::new();
                for &setting in &grid {
                    let remaining = self.cap(agent).map(|cap| (cap - cost.charged()).max(0.));
                    if remaining == Some(0.) {
                        return Err(io::Error::other("prompt sweep reached spend cap"));
                    }
                    runner.set_budget(remaining);
                    let doc = runner.calibrate_prompt(agent, model, role, setting, window)?;
                    cost.record(&doc)?;
                    if self.cap(agent).is_some_and(|cap| cost.charged() > cap) {
                        return Err(io::Error::other("prompt sweep exceeded spend cap"));
                    }
                    super::check_judged(&doc, &format!("prompt sweep {role} {}", setting.id()))?;
                    cells.push(Cell::measure(setting, &doc)?);
                }
                best[role] = json!(Cell::best(&cells).setting);
                results[role] = json!({"at":self.now,"context_window":window,"cells":cells});
            }
            Ok(())
        })();
        if let Err(e) = res {
            self.failed(a, agent, model, why, &cost, &e);
            return Err(e);
        }
        self.charge(agent, model, why, &cost, None);
        evidence::retain(a, model, &cost.batches, self.at.timestamp() as u64, None);
        for &role in roles {
            a["tune"]["prompt_best"][model][role] = best[role].clone();
            a["tune"]["prompt_sweeps"][model][role] = results[role].clone();
        }
        self.log(
            a,
            json!({"ts":self.now,"event":"tune","action":"prompt_sweep","agent":agent,
            "model":model,"best":best,"cost":cost.to_json()}),
        );
        Ok(
            json!({"agent":agent,"model":model,"action":"prompt_sweep","prompt_best":best,"results":results,"cost":cost.to_json()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompt_sweep_never_credits_a_retry_or_a_spoiled_repeat() {
        let s = sweep::grid(2000)[0];
        let mut doc = json!({"attempts":[
            {"task":"a","trial":1,"pass":false},
            {"task":"a","trial":1,"pass":true},
            {"task":"a","trial":2,"pass":true},
            {"task":"a","trial":3,"pass":true}
        ]});
        let cell = Cell::measure(s, &doc).unwrap();
        assert_eq!((cell.passed, cell.judged), (2, 3));
        doc["attempts"][0]["harness"] = json!("provider");
        assert!(Cell::measure(s, &doc).is_err());
    }
}
