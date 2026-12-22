// SPDX-License-Identifier: BSD-3-Clause
use super::*;

pub(super) fn read(root: &Path, now: u64) -> io::Result<Value> {
    let dirs = match fs::read_dir(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!([])),
        other => other?,
    };
    let mut groups = BTreeMap::new();
    for entry in dirs {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry.file_name().to_string_lossy().starts_with("bench-")
        {
            continue;
        }
        let path = entry.path().join("result.json");
        if !path.try_exists()? {
            continue;
        }
        let data: Value = serde_json::from_str(&bounded(&path)?)?;
        // Batch rates require complete trial sets. Partial evidence is
        // available to tuning and profiling, even before a resume.
        if data["partial"] == true
            || data["error"].is_string()
            || (!data["void"].is_null() && data["void"] != false)
        {
            continue;
        }
        let label = |k: &str| data[k].as_str().map(String::from).ok_or_else(invalid);
        let stamp = data["timestamp"].as_u64().ok_or_else(invalid)?;
        if stamp > now {
            continue;
        }
        let key = (
            label("suite")?,
            role(&data)?,
            data["version"].as_u64().ok_or_else(invalid)?,
            label("agent")?,
            label("model")?,
            data["provider"].as_str().unwrap_or("unknown").to_owned(),
            data["trials"].as_u64().ok_or_else(invalid)?,
            fingerprint_key(&data),
        );
        let metrics = summarize(&data)?;
        groups
            .entry(key)
            .or_insert_with(Vec::new)
            .push((now - stamp, metrics));
    }
    let mut output = vec![];
    for ((suite, role, version, agent, model, provider, trials, measurement), rows) in groups {
        let mut row = json!({"suite":suite,"version":version,"agent":agent,"model":model,"provider":provider,"trials":trials,"last_run":now-rows.iter().map(|r|r.0).min().unwrap()});
        row["measurement"] = serde_json::from_str(&measurement)?;
        row["role"] = json!(role);
        for (window, limit) in [
            ("week", 7 * 86400),
            ("month", 30 * 86400),
            ("all", u64::MAX),
        ] {
            let batches = rows.iter().filter(|(age, _)| *age <= limit);
            row[window] = json!({"n":batches.clone().count()});
            // Every group has a batch with the full metric schema, even for empty windows.
            for name in rows[0].1.as_object().unwrap().keys() {
                if name != "solved" {
                    let samples = batches.clone().filter_map(|(_, m)| m[name].as_f64());
                    row[window][name] = stats(samples.collect());
                }
            }
            // Keep task uncertainty separate from between-batch median intervals.
            for k in ["pass@1", "pass@3"] {
                let mut successes = 0;
                let mut n = 0;
                for (_, metrics) in batches.clone() {
                    if let Some(count) = metrics["solved"][k].as_u64() {
                        successes += count;
                        n += metrics["solved"]["tasks"].as_u64().unwrap();
                    }
                }
                if n > 0 {
                    row[window]["task_rates"][k] = wilson(successes, n);
                }
            }
        }
        if role == "coder"
            && let Some(mut reference) = schedule::reference(&model)?
            && !reference["pass@1"].is_null()
        {
            let public = reference["pass@1"]
                .as_f64()
                .filter(|p| (0.0..=1.0).contains(p))
                .ok_or_else(invalid)?;
            let n = reference["n"]
                .as_u64()
                .filter(|&n| n > 0)
                .ok_or_else(invalid)?;
            // Recover the integer first-pass count from the rounded leaderboard fraction.
            let solved = (public * n as f64).round() as u64;
            let [lo, hi] = wilson_bounds(solved, n);
            reference["ci95"] = json!([lo, hi]);
            let local = row["all"]["pass@1"]["median"]
                .as_f64()
                .ok_or_else(invalid)?;
            row["calibration"] = json!({
                "reference":reference,
                "local_minus_public":local - public,
                "harness_flagged":!(lo..=hi).contains(&local)
            });
        }
        output.push(row);
    }
    Ok(json!(output))
}

fn summarize(data: &Value) -> io::Result<Value> {
    let rows = data["attempts"].as_array().ok_or_else(invalid)?;
    let batch_role = role(data)?;
    if rows.iter().any(|r| role(r).ok() != Some(batch_role)) {
        return Err(invalid());
    }
    let trials = data["trials"]
        .as_u64()
        .filter(|n| (1..=10).contains(n))
        .ok_or_else(invalid)? as usize;
    if rows.is_empty() || !rows.len().is_multiple_of(trials) {
        return Err(invalid());
    }
    let mut ids = std::collections::BTreeSet::new();
    for chunk in rows.chunks_exact(trials) {
        let task = chunk[0]["task"].as_str().ok_or_else(invalid)?;
        if !ids.insert(task)
            || chunk
                .iter()
                .enumerate()
                .any(|(i, r)| r["task"] != task || r["trial"] != i + 1 || !r["pass"].is_boolean())
        {
            return Err(invalid());
        }
    }
    let tasks = rows.len() / trials;
    let solved = |k: usize| {
        rows.chunks_exact(trials)
            .filter(|chunk| chunk.iter().take(k).any(|r| r["pass"] == true))
            .count()
    };
    let rate = |k| solved(k) as f64 / tasks as f64;
    let count = |key: &str| rows.iter().filter(|r| r[key] == true).count();
    let per_solve = |key: &str| {
        rows.iter()
            .map(|r| r[key].as_f64())
            .sum::<Option<f64>>()
            .filter(|_| solved(trials) > 0)
            .map(|sum| sum / solved(trials) as f64)
    };
    let median =
        |key: &str| stats(rows.iter().filter_map(|r| r[key].as_f64()).collect())["median"].clone();
    // A partial set of trial durations would understate the time spent on a task.
    let task_minutes = rows.chunks_exact(trials).filter_map(|chunk| {
        chunk
            .iter()
            .map(|r| r["wall_minutes"].as_f64())
            .sum::<Option<f64>>()
    });
    let mut metrics = json!({
        "solved":{"tasks":tasks,"pass@1":solved(1),"pass@3":(trials>=3).then(||solved(3))},
        "pass@1": rate(1),
        "pass@3": (trials>=3).then(||rate(3)),
        "usd_per_solved": per_solve("usd"),
        "tokens_per_solved": per_solve("tokens"),
        "wall_minutes": stats(task_minutes.collect())["median"],
        "first_output_ms": median("first_output_ms"),
        "output_tokens_s": median("output_tokens_s"),
        "stalls": count("stall"),
        "outside_scope": count("outside_scope"),
        "test_only": count("test_only"),
        "timeouts": count("timeout")
    });
    if reviewer::supports(batch_role) {
        let score = reviewer::summary(rows);
        for key in [
            "recall",
            "precision",
            "false_alarms",
            "matched",
            "planted",
            "invalid",
        ] {
            metrics[key] = score[key].clone();
        }
    }
    Ok(metrics)
}

fn wilson(solved: u64, n: u64) -> Value {
    if n == 0 {
        return Value::Null;
    }
    let rate = solved as f64 / n as f64;
    json!({"n":n,"solved":solved,"rate":rate,"ci95":wilson_bounds(solved, n)})
}

pub(super) fn wilson_bounds(solved: u64, n: u64) -> [f64; 2] {
    let total = n as f64;
    let p = solved as f64 / total;
    let z = 1.959963984540054;
    let d = 1. + z * z / total;
    let center = (p + z * z / (2. * total)) / d;
    let radius = z * ((p * (1. - p) + z * z / (4. * total)) / total).sqrt() / d;
    // Rounding can push a bound just past p at the extremes; keep lo <= p <= hi.
    let lo = (center - radius).clamp(0., p);
    let hi = (center + radius).clamp(p, 1.);
    [lo, hi]
}

// Distribution-free median interval from the binomial sign test.
// For fewer than six observations even the entire sample range is too narrow.
fn stats(mut xs: Vec<f64>) -> Value {
    xs.sort_by(f64::total_cmp);
    let n = xs.len();
    let median = (n > 0).then(|| xs[(n - 1) / 2] / 2. + xs[n / 2] / 2.);
    let mut tail = 0.;
    let mut log_p = -(n as f64) * std::f64::consts::LN_2;
    let mut interval = None;
    for i in 0..n / 2 {
        tail += log_p.exp();
        if tail > 0.025 {
            break;
        }
        interval = Some([xs[i], xs[n - 1 - i]]);
        log_p += ((n - i) as f64 / (i + 1) as f64).ln();
    }
    json!({"n":n,"median":median,"ci95":interval})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bench-report-{id}"));
        fs::create_dir(&root).unwrap();
        let _cleanup = Scratch(&root);
        let now = 50 * 86400;
        for (i, days) in [7, 30, 31, 32, 33, 34, 8].into_iter().enumerate() {
            let version = if days == 8 { 2 } else { 1 };
            let mut attempts = vec![];
            for (task, minutes) in [("a", 1), ("b", 2), ("c", 9)] {
                for trial in 1..=3 {
                    attempts.push(json!({
                        "task":task, "trial":trial, "wall_minutes":minutes,
                        "usd":1, "tokens":10,
                        "pass":version == 1 && (task == "a" || (task == "b" && trial == 3))
                    }));
                }
            }
            let result = json!({
                "suite":"tiny", "version":version, "timestamp":now-days*86400,
                "agent":"fixture", "model":"fixture", "trials":3, "attempts":attempts
            });
            let dir = root.join(format!("bench-{i}"));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("result.json"), result.to_string()).unwrap();
        }
        read(&root, now).unwrap()
    }

    #[test]
    fn empty_windows_and_unsolved_batches_have_explicit_missing_stats() {
        let report = fixture();
        assert_eq!(report.as_array().unwrap().len(), 2);
        let second = &report[1];
        assert_eq!(second["version"], 2);
        assert_eq!(
            second["month"]["pass@1"],
            json!({"n":1,"median":0.,"ci95":null})
        );
        let empty = json!({"n":0,"median":null,"ci95":null});
        for key in [
            "pass@1",
            "pass@3",
            "usd_per_solved",
            "tokens_per_solved",
            "wall_minutes",
        ] {
            assert_eq!(second["week"][key], empty, "{key}");
        }
        for key in ["usd_per_solved", "tokens_per_solved"] {
            assert_eq!(second["all"][key], empty);
        }
    }

    #[test]
    fn window_medians_and_tied_intervals_stay_within_version() {
        let report = fixture();
        let first = &report[0];
        assert_eq!(first["version"], 1);
        for (key, value) in [
            ("pass@1", 1. / 3.),
            ("pass@3", 2. / 3.),
            ("usd_per_solved", 4.5),
            ("tokens_per_solved", 45.),
            ("wall_minutes", 6.),
        ] {
            for (window, n) in [("week", 1), ("month", 2), ("all", 6)] {
                let ci = (n == 6).then_some([value, value]);
                assert_eq!(
                    first[window][key],
                    json!({"n":n,"median":value,"ci95":ci}),
                    "{window} {key}"
                );
            }
        }
    }

    #[test]
    fn fourth_trial_cannot_rescue_pass_at_three() {
        let data = json!({"trials":4,"attempts":(1..=4).map(|i|json!({"trial":i,"task":"one","pass":i==4})).collect::<Vec<_>>()});
        assert_eq!(summarize(&data).unwrap()["pass@3"], 0.);
    }

    #[test]
    fn sign_interval_and_missing_measurements() {
        assert_eq!(
            stats(vec![1., 0., 3., 2., 4.]),
            json!({"n":5,"median":2.,"ci95":null})
        );
        assert_eq!(
            stats((0..10).map(f64::from).collect()),
            json!({"n":10,"median":4.5,"ci95":[1.,8.]})
        );
        let mut data = json!({"trials":1,"attempts":[{"task":"a","trial":1,"pass":true}]});
        let s = summarize(&data).unwrap();
        for key in [
            "pass@3",
            "usd_per_solved",
            "tokens_per_solved",
            "first_output_ms",
        ] {
            assert!(s[key].is_null())
        }
        data["attempts"][0]["trial"] = 2.into();
        assert!(summarize(&data).is_err());
    }

    #[test]
    fn wilson_zero_over_zero_is_none() {
        let w = wilson(0, 0);
        assert!(w.is_null());
        assert!(w["ci95"].is_null());
        assert!(w["rate"].is_null());
    }

    #[test]
    fn wilson_extremes_stay_inside_unit_interval() {
        for n in [1_u64, 2, 3, 10, 100] {
            for solved in [0, n] {
                let w = wilson(solved, n);
                assert_eq!(w["n"], n);
                assert_eq!(w["solved"], solved);
                let rate = w["rate"].as_f64().unwrap();
                assert_eq!(rate, if solved == 0 { 0. } else { 1. });
                let ci = w["ci95"].as_array().unwrap();
                assert_eq!(ci.len(), 2);
                let lo = ci[0].as_f64().unwrap();
                let hi = ci[1].as_f64().unwrap();
                assert!((0. ..=1.).contains(&lo), "{lo} for {solved}/{n}");
                assert!((0. ..=1.).contains(&hi), "{hi} for {solved}/{n}");
                assert!(lo <= rate && rate <= hi, "{lo}..{hi} for {solved}/{n}");
                assert!(lo < hi);
                if solved == 0 {
                    assert!(lo.abs() < 1e-12, "{lo} for 0/{n}");
                } else {
                    assert!((hi - 1.).abs() < 1e-12, "{hi} for {n}/{n}");
                }
            }
        }
    }

    #[test]
    fn wilson_n_equals_one() {
        let zero = wilson(0, 1);
        assert_eq!(zero["rate"].as_f64(), Some(0.));
        let zero_ci = zero["ci95"].as_array().unwrap();
        assert!(zero_ci[0].as_f64().unwrap().abs() < 1e-12);
        assert!((zero_ci[1].as_f64().unwrap() - 0.793_4).abs() < 1e-3);
        let one = wilson(1, 1);
        assert_eq!(one["rate"].as_f64(), Some(1.));
        let one_ci = one["ci95"].as_array().unwrap();
        assert!((one_ci[0].as_f64().unwrap() - 0.206_6).abs() < 1e-3);
        assert!((one_ci[1].as_f64().unwrap() - 1.).abs() < 1e-12);
    }

    #[test]
    fn wilson_half_rates_are_not_rounded_away() {
        // A printed percent at .5 must come from an unrounded rate:
        // 1/2 is exactly 50% and 1/8 is exactly 12.5%.
        let half = wilson(1, 2);
        assert_eq!(half["rate"].as_f64(), Some(0.5));
        assert_eq!(half["rate"].as_f64().unwrap() * 100., 50.);
        let ci = half["ci95"].as_array().unwrap();
        let lo = ci[0].as_f64().unwrap();
        let hi = ci[1].as_f64().unwrap();
        assert!(lo < 0.5 && 0.5 < hi);
        assert!((0. ..=1.).contains(&lo));
        assert!((0. ..=1.).contains(&hi));
        let eighth = wilson(1, 8);
        assert_eq!(eighth["rate"].as_f64().unwrap() * 100., 12.5);
    }
}
