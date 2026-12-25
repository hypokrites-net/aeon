// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::strike::{self, Strikes};

pub(super) fn read(root: &Path, now: u64) -> io::Result<Value> {
    let dirs = match fs::read_dir(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!([])),
        other => other?,
    };
    let strikes = Strikes::load(strike::state_of(root))?;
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
        let mut data = stored(&path)?;
        // Batch rates require complete trial sets. Partial evidence is
        // available to tuning and profiling, even before a resume.
        if data["partial"] == true
            || data["error"].is_string()
            || (!data["void"].is_null() && data["void"] != false)
        {
            continue;
        }
        let left = strikes.mark(&entry.path(), &mut data);
        if left.n > 0
            && let Some(rows) = data["attempts"].as_array_mut()
        {
            // A rate needs every trial of a task: without one, none counts.
            let void: Vec<Value> = rows
                .iter()
                .filter(|r| r["void"] == true)
                .map(|r| r["task"].clone())
                .collect();
            rows.retain(|r| !void.contains(&r["task"]));
        }
        let rows = data["attempts"].as_array();
        let measured = left.n == 0 || rows.is_some_and(|rows| !rows.is_empty());
        // Older completed passes only recorded the individual diffs.
        if measured && role(&data)? == "coder" && rows.is_some_and(|rows| all_unchanged(rows)) {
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
        let group = groups.entry(key).or_insert_with(|| {
            let left = strike::Left::default();
            (Vec::new(), left, now - stamp, BTreeMap::new())
        });
        if measured {
            group.0.push((now - stamp, summarize(&data)?));
            let host = crate::host::say(strikes.book.hosts.of(&data).as_ref());
            *group.3.entry(host).or_default() += 1;
        }
        group.1.merge(&left);
        group.2 = group.2.min(now - stamp);
    }
    let mut output = vec![];
    for (
        (suite, role, version, agent, model, provider, trials, measurement),
        (rows, left, age, hosts),
    ) in groups
    {
        let mut row = json!({"suite":suite,"version":version,"agent":agent,"model":model,"provider":provider,"trials":trials,"last_run":now-rows.iter().map(|r|r.0).min().unwrap_or(age)});
        row["measurement"] = serde_json::from_str(&measurement)?;
        row["role"] = json!(role);
        left.note(&mut row);
        if hosts.len() > 1 {
            row["hosts"] = json!({"results": hosts, "text": crate::host::together(&hosts)});
        }
        if rows.is_empty() {
            for window in ["week", "month", "all"] {
                row[window] = json!({"n":0});
            }
            row["measured"] = json!(false);
            row["note"] = json!("not measured");
            output.push(row);
            continue;
        }
        for (window, limit) in [
            ("week", 7 * 86400),
            ("month", 30 * 86400),
            ("all", u64::MAX),
        ] {
            let batches = rows.iter().filter(|(age, _)| *age <= limit);
            row[window] = json!({"n":batches.clone().count()});
            // Every group has a batch with the full metric schema, even for empty windows.
            for name in rows[0].1.as_object().unwrap().keys() {
                if name != "solved" && (trials >= 3 || name != "pass@3") {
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
            && row["all"]["pass@1"]["median"].is_number()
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
            let (lo, hi) = crate::profile::wilson(solved, n);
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
    let first = data["first_trial"].as_u64().unwrap_or(1);
    let mut ids = std::collections::BTreeSet::new();
    for chunk in rows.chunks_exact(trials) {
        let task = chunk[0]["task"].as_str().ok_or_else(invalid)?;
        if !ids.insert(task)
            || chunk.iter().enumerate().any(|(i, r)| {
                r["task"] != task
                    || r["trial"] != first.saturating_add(i as u64)
                    || !r["pass"].is_boolean()
            })
        {
            return Err(invalid());
        }
    }
    // A lost trial cannot supply a failure or be replaced by a later try.
    let refused = rows.iter().filter(|r| r["harness"] == "permission").count();
    let judged: Vec<_> = rows
        .chunks_exact(trials)
        .filter(|chunk| chunk.iter().all(|r| r["harness"].is_null()))
        .flatten()
        .cloned()
        .collect();
    let rows = judged.as_slice();
    let tasks = rows.len() / trials;
    let solved = |k: usize| {
        rows.chunks_exact(trials)
            .filter(|chunk| chunk.iter().take(k).any(|r| r["pass"] == true))
            .count()
    };
    let rate = |k| (tasks > 0).then(|| solved(k) as f64 / tasks as f64);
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
        "refused_commands":refused,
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
    json!({"n":n,"solved":solved,"rate":rate,"ci95":crate::profile::wilson(solved, n)})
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
        let root = crate::scratch::test_dir("bench-report");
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
    fn a_refusal_is_missing_evidence_even_for_a_single_trial() {
        let doc = json!({"trials":1,"attempts":[
            {"trial":1,"task":"one","pass":true},
            {"trial":1,"task":"two","pass":false,"harness":"permission"}
        ]});
        let metrics = summarize(&doc).unwrap();
        assert_eq!(metrics["solved"]["tasks"], 1);
        assert_eq!(metrics["pass@1"], 1.);
        assert_eq!(metrics["refused_commands"], 1);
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
