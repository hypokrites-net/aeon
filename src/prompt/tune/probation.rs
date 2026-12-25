// SPDX-License-Identifier: BSD-3-Clause
//! Probation: the real runs that confirm a placement or undo it.
use super::*;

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

pub(super) fn probation(
    tier: Tier,
    since: &str,
    need: usize,
    demotions: u64,
    t3_failed: u64,
) -> Value {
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
    let (lo, hi) = crate::profile::wilson(k as u64, n as u64);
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

impl Ctx<'_> {
    /// (e): graduate, demote or wait.
    pub(super) fn probation(&mut self, a: &mut Value, agent: &str, model: &str) -> Value {
        let p = a["tune"]["probation"].clone();
        // Older probations counted by position; they restart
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
        let ci = crate::profile::wilson(k as u64, n as u64);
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
                // No more scaffolding to add: stop retrying and tell the user.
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
}

#[cfg(test)]
mod tests {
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
