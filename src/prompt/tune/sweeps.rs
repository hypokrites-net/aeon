// SPDX-License-Identifier: BSD-3-Clause
//! The sweeps of an agent already placed: effort levels and context settings.
use super::*;

impl Ctx<'_> {
    /// The effort sweep: each effort level over every tier's set with the
    /// placed template; per task (2 of 3 trials) pass against difficulty by
    /// the shared spec; the critical points become the cut-offs
    /// `tune.effort_cutoffs.MODEL`.
    pub(super) fn sweep_effort(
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
        for (i, e) in crate::prompt::effort::EFFORTS.iter().enumerate() {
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
                        |t| {
                            crate::prompt::effort::difficulty(
                                &self.spec,
                                &crate::prompt::effort::task_features(t),
                            )
                        },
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
        let boundaries = crate::prompt::effort::critical_points(
            &levels,
            self.setpoint,
            crate::prompt::effort::CALIBRATION_SEED,
        );
        let mut cut = crate::prompt::effort::cutoffs(&boundaries);
        cut["cheapest_overall"] = json!(crate::prompt::effort::cheapest_passing(
            &rates,
            self.setpoint
        ));
        cut["tasks_per_effort"] = json!(levels.first().map_or(0, |l| l.1.len()));
        cut["at"] = json!(self.now);
        Ok(cut)
    }

    /// The tiers and templates a context sweep of a tuned agent runs: T3,
    /// plus T2 when the model is placed at T2 or above.
    pub(super) fn context_tiers(a: &Value) -> Vec<(Tier, String)> {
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
            .filter_map(|t| Some((t, ab::candidates(t).into_iter().next()?)))
            .collect()
    }

    /// `--context-sweep`: the context grid of a tuned agent, settings
    /// interleaved inside each trial (trial loop outside, so every setting
    /// sees the same tasks at about the same time); the best setting per
    /// model by paired per-task comparison is stored as advice
    /// (`tune.context_best.MODEL`), never applied by dispatch.
    pub(super) fn context_sweep(
        &mut self,
        runner: &mut dyn Runner,
        a: &mut Value,
        agent: &str,
        model: &str,
    ) -> io::Result<Value> {
        let why = "context sweep";
        let grid = crate::prompt::context::grid(agent);
        let tiers = Self::context_tiers(a);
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
            "grid": grid.iter().map(crate::prompt::context::Setting::spec).collect::<Vec<_>>(),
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
                    for i in crate::prompt::context::interleave(grid.len(), trial) {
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
                        fingerprints.insert(grid[i].spec(), doc["batches"][0]["harness"].clone());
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
        let best = crate::prompt::context::best(&runs, UNKNOWN_ATTEMPT_USD, MIN_EFFECT);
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
}
