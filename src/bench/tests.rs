// SPDX-License-Identifier: BSD-3-Clause
use super::*;

#[test]
fn bounded_failure_logs_reject_truncation_and_non_utf8() {
    let root = crate::scratch::test_dir("bench-bounded");
    let path = root.join("log");
    fs::write(&path, vec![b'x'; 1_048_577]).unwrap();
    assert!(bounded(&path).is_err());
    fs::write(&path, [b'x', 0xff]).unwrap();
    assert!(bounded(&path).is_err());
}

#[test]
fn calibration_flags_each_public_model_separately_by_suite_version() {
    let root = crate::scratch::test_dir("bench-calibration");
    for (model, version, solved) in [
        ("gpt-4.1", 1, 5),
        ("gpt-4.1", 2, 2),
        ("gpt-4.1-mini", 1, 2),
        ("gpt-4.1-mini", 2, 4),
        ("gpt-4.1-preview", 1, 0),
    ] {
        let attempts: Vec<_> = (0..20)
            .map(|i| json!({"task":i.to_string(),"trial":1,"pass":i < solved}))
            .collect();
        let result = json!({
            "suite":"core","version":version,"agent":"fixture","model":model,
            "timestamp":1,"trials":1,"attempts":attempts
        });
        let dir = root.join(format!("bench-{model}-{version}"));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("result.json"), result.to_string()).unwrap();
    }
    let report = report::read(&root, 1).unwrap();
    let rows = report.as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for row in rows {
        assert_eq!(row["all"]["n"], 1);
        assert_eq!(row["trials"], 1);
        assert!(row["all"].get("pass@3").is_none());
        let check = &row["calibration"];
        if row["model"] == "gpt-4.1-preview" {
            assert!(check.is_null());
            continue;
        }
        assert_eq!(check["harness_flagged"], row["version"] == 2);
        let (low, high) = if row["model"] == "gpt-4.1" {
            (0.153, 0.257)
        } else {
            (0.076, 0.159)
        };
        let ci = &check["reference"]["ci95"];
        assert!((ci[0].as_f64().unwrap() - low).abs() < 0.001);
        assert!((ci[1].as_f64().unwrap() - high).abs() < 0.001);
    }
}

#[test]
fn cli_rejects_bad_runs_before_launch() {
    for raw in [
        "failures --agent x",
        "failures --json --json",
        "failures -- fake",
        "report",
        "report --json --agent foo",
        "run --agent x --trials 0",
        "run --agent x --trials 11",
        "run --agent x --suite unknown",
        "run --agent x --",
        "run --agent x --agent y",
        "run --json --agent x",
        "run --agent x --suite calibration --trials 0 -- fake",
        // The agent's own CLI: only a known headless launch, with a model.
        "run --agent Unknown --model m --trials 3",
        "run --agent Grok --trials 3",
        "run --agent Codex --model unknown --trials 3",
        // T2/T3 inline a visible test the core suite does not have.
        "run --agent x --template T3-v1 -- fake",
        "run --agent x --timeout 0 -- fake",
        "run --agent x --timeout 9999 -- fake",
    ] {
        assert!(
            execute(raw.split_whitespace().map(Into::into).collect()).is_err(),
            "{raw}"
        );
    }
}

#[test]
fn failures_join_attempts_and_rank_against_all_runs() {
    let (_, _, root, _) = one_task_cfg("failure-rank", 1);
    let args = vec![
        OsString::from("failures"),
        "--root".into(),
        root.clone().into_os_string(),
    ];
    let report = || {
        let mut flags = args.clone();
        flags.push("--json".into());
        execute(flags).unwrap()
    };
    assert_eq!(
        report(),
        json!({"attempts":0, "failures":0, "kinds":[], "unknown":[]})
    );
    let a = json!({"run_id":"p","task":"parse","pass":false,"harness":"provider",
        "empty_diff":true, "tags":["io","io"],"skill":"fix","language":"rust","size":"small",
        "prompt_sweep":{"template":"checklist","visible_test":false,"size":8000}});
    for (folder, doc) in [
        (
            "calibration/bench-part",
            json!({"partial":true,"model":"A","attempts":[a]}),
        ),
        (
            "bench/bench-resume",
            json!({"model":"A","attempts":[a,{"pass":true,"tags":["io"]}]}),
        ),
        (
            "bench/bench-old",
            json!({"model":"B","attempts":[{"pass":true}]}),
        ),
    ] {
        let path = root.join(folder);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("result.json"), doc.to_string()).unwrap();
    }
    let dir = crate::store::ledger_dir(&root);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.jsonl"),r#"{"event":"start","run_id":"x","model":"A","role":"review","task":"T1","task_tags":["io"]}
{"event":"start","run_id":"open","model":"C"}
{"event":"end","run_id":"x","exit":1,"template_version":"sweep-checklist-no-test-8000","reason":"HTTP 429"}
{"event":"end","run_id":"y","exit":5,"model":"B"}
{"event":"end","run_id":"z","exit":1,"task":"T3","model":"B"}
"#).unwrap();
    fs::write(
        dir.join("b.jsonl"),
        r#"{"event":"correction","replaces":"y","exit":0}"#,
    )
    .unwrap();
    let result = report();
    assert_eq!(result["attempts"], 6);
    assert_eq!(result["failures"], 3);
    assert_eq!(
        result["unknown"],
        json!([{"source":"ledger","run_id":"z","task":"T3","model":"B"}])
    );
    let group = &result["kinds"][0];
    assert_eq!(group["kind"], "provider");
    assert_eq!(group["base"]["failures"], 2);
    assert_eq!(group["base"]["rate"], 1. / 3.);
    let rows = group["features"].as_array().unwrap();
    // No ranking: rows in feature/value (name) order, whatever their lift.
    let names: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r["feature"].as_str().unwrap(), r["value"].as_str().unwrap()))
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
    assert!(rows.iter().all(|r| r.get("rank").is_none()));
    assert!(
        rows.windows(2)
            .any(|pair| pair[0]["lift"].as_f64() < pair[1]["lift"].as_f64()),
        "the fixture has a lift that rises in name order"
    );
    let row = |key: &str, val: &str| {
        rows.iter()
            .find(|r| r["feature"] == key && r["value"] == val)
            .unwrap()
    };
    assert_eq!(row("model", "A")["rate"], 2. / 3.);
    assert_eq!(row("role", "reviewer")["attempts"], 1);
    assert_eq!(row("tag", "io")["lift"], 2.);
    assert_eq!(row("tag", "lang:rust")["failures"], 1);
    assert_eq!(row("tag", "size:small")["attempts"], 1);
    assert!((row("tag", "io")["ci95"][0].as_f64().unwrap() - 0.20766).abs() < 0.00001);
    let text = execute(args).unwrap();
    let text = text
        .as_str()
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("Attempts 6 Failures 3"));
    assert!(text.contains("provider base 2/6 33.33%"));
    assert!(text.contains("3.00x 2/2 100.00% [ 34.24, 100.00]% prompt_size=8000"));
    assert!(text.contains("unknown ledger z T3 B"));
}

#[test]
fn failures_keep_unknowns_and_override_false_passes() {
    let (_, _, root, _) = one_task_cfg("failure-kinds", 1);
    let attempts = json!([
        {"pass":false,"harness":"launch"},{"pass":false,"harness":"test_cmd"},
        {"pass":false,"harness":"grader"},{"pass":false,"rate_limits":1},
        {"pass":false,"run_id":"untyped"},{"pass":true,"test_only":true},
        {"pass":true,"rate_limits":2},{"pass":true,"failure_kind":"undo-check survivor"}
    ]);
    fs::create_dir(root.join("untyped")).unwrap();
    fs::write(root.join("untyped/prompt.md"), vec![b'x'; 6001]).unwrap();
    fs::write(
        root.join("result.json"),
        json!({"attempts":attempts}).to_string(),
    )
    .unwrap();
    let path = root.join("runs.jsonl");
    fs::write(
        &path,
        r#"{"event":"end","run_id":"v","exit":0}
{"event":"verdict","run_id":"v","verdict":"not_done","check":"fail"}
{"event":"task-end","run_id":"u","result":"done"}
{"event":"outcome","run_id":"u","result":"landed","undo_survived":2}
{"event":"end","run_id":"m","exit":0,"smf":{"undo":"missed","status":"done ok"}}
{"event":"end","run_id":"f","exit":5}
{"event":"end","run_id":"e","exit":5,"reason":"edit format"}
{"event":"end","run_id":"t","exit":124}
"#,
    )
    .unwrap();
    let report = execute(vec![
        "failures".into(),
        "--json".into(),
        "--root".into(),
        root.clone().into_os_string(),
        "--ledger".into(),
        path.into_os_string(),
    ])
    .unwrap();
    assert_eq!(report["attempts"], 14);
    assert_eq!(report["failures"], 13);
    let kinds: BTreeMap<_, _> = report["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["kind"].as_str().unwrap(),
                g["base"]["failures"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        BTreeMap::from([
            ("cli", 1),
            ("provider", 1),
            ("timeout", 1),
            ("edit_format", 1),
            ("grader", 1),
            ("test_cmd", 2),
            ("empty_diff", 1),
            ("undo_survived", 3),
            ("unknown", 2)
        ])
    );
    assert_eq!(report["unknown"][0]["run_id"], "untyped");
    assert!(
        report["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["kind"] == "unknown")
            .unwrap()["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["feature"] == "prompt_size" && r["value"] == "~2k-8k" && r["failures"] == 1)
    );
    assert_eq!(
        report["unknown"][1]["run_id"],
        format!("{}#6", root.file_name().unwrap().to_string_lossy())
    );
}

#[test]
fn failures_record_edit_errors_empty_submissions_and_timeout_metadata() {
    let (cfg, suite, root, now) = one_task_cfg("failure-evidence", 4);
    let mut n = 0;
    let launch = |req: RunRequest, work: &Path| {
        n += 1;
        match n {
            1 => fs::write(
                req.log_dir.join("stderr.log"),
                "The LLM did not conform to the edit format.",
            )?,
            2 => (),
            3 => fs::write(work.join("solution.rs"), "wrong")?,
            _ => return Err(io::ErrorKind::TimedOut.into()),
        }
        Ok(outcome())
    };
    assert!(batch(&cfg, &suite, now, launch, |_, _, _| Ok(false)).is_err());
    assert_eq!(n, 4);
    let report = failures::read(&root, None, true).unwrap();
    let kinds = report["kinds"].as_array().unwrap();
    assert_eq!(
        kinds
            .iter()
            .map(|g| g["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["edit_format", "empty_diff", "grader", "timeout"]
    );
    for group in kinds {
        let rows = group["features"].as_array().unwrap();
        assert!(
            rows.iter().any(|r| r["feature"] == "prompt_size"
                && r["value"] == "~<=2k"
                && r["attempts"] == 4)
        );
        assert!(
            rows.iter()
                .any(|r| r["value"] == "lang:rust" && r["attempts"] == 4)
        );
    }
}

#[test]
fn core_has_pinned_replays_and_exercises() {
    let suite: Value = serde_json::from_str(include_str!("../../bench/core.json")).unwrap();
    assert_eq!(suite["version"], 2);
    let tasks = suite["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 40);
    for lang in ["rust", "python", "js", "go", "c", "shell"] {
        assert!(tasks.iter().filter(|t| t["language"] == lang).count() >= 5);
    }
    let mut ids = std::collections::BTreeSet::new();
    for task in tasks {
        assert!(ids.insert(task["id"].as_str().unwrap()));
        assert!(!task["task"].as_str().unwrap().is_empty());
        assert!(!task["snapshot"].as_str().unwrap().contains("assert"));
        assert!(task["checks"].as_array().unwrap().len() >= 4);
        if task["language"] == "rust" {
            assert_eq!(task["parent"].as_str().unwrap().len(), 40);
            assert!(task["commit"].is_string());
        } else {
            assert!(task["skill"].is_string())
        }
    }
    assert_eq!(tasks.iter().filter(|t| t["language"] == "rust").count(), 5);
}

#[test]
fn isolated_trials_grade_source_and_report_by_version() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let root = crate::scratch::test_dir("results");
    let cfg = Config {
        prompt_sweep: None,
        effort: None,
        resume: None,
        tuning: false,
        root: root.clone(),
        agent: "fixture".into(),
        model: "gpt-4.1".into(),
        provider: "local".into(),
        program: Some("fake".into()),
        args: vec![],
        trials: 3,
        timeout: Duration::from_secs(900),
        price: None,
        pace: None,
        settings: None,
        max_usd: None,
        answer_limit: None,
        context: None,
        first_trial: 1,
    };
    let mut suite = json!({"suite":"tiny","version":1,"tasks":[{"id":"a","task":"fix","language":"rust","snapshot":"broken","checks":["secret"]},{"id":"b","task":"fix","language":"rust","snapshot":"broken","checks":["secret"]}]});
    let mut n = 0;
    let agent = |req: RunRequest, work: &Path| {
        assert_eq!(fs::read_dir(work)?.count(), 1);
        assert_eq!(fs::read_to_string(work.join("solution.rs"))?, "broken");
        assert_eq!(req.program, "fake");
        assert!(!req.args[0].to_string_lossy().contains("secret"));
        assert_eq!(req.limits.size, "small");
        n += 1;
        if n == 2 || n >= 4 {
            fs::write(work.join("solution.rs"), "fixed")?
        }
        if n == 4 {
            fs::write(work.join("extra"), "")?
        }
        if n == 5 {
            fs::write(work.join("solution.rs"), "#[cfg (test)] fixed")?
        }
        if n == 6 {
            fs::write(work.join("solution.rs"), "broken")?
        }
        fs::write(work.join("usage.json"), r#"{"usd":0.5,"tokens":10}"#)?;
        fs::write(req.log_dir.join("actions.jsonl"),["output","resources","end"].map(|kind|json!({"type":kind,"run_id":req.run_id,"first_output_ms":25,"duration_ms":2000,"output_tokens":50}).to_string()).join("\n"))?;
        Ok(RunOutcome {
            spawn_failed: false,
            first_output_ms: Some(99),
            stalled: false,
            stopped: false,
            timed_out: false,
            exit_code: 0,
            acceptance: None,
            tui: false,
            browser: false,
            asleep: false,
        })
    };
    let result = batch(&cfg, &suite, now, agent, |_, task, code| {
        assert_eq!(task["checks"][0], "secret");
        Ok(code.contains("fixed"))
    })
    .unwrap();
    assert_eq!(n, 6);
    let attempts = &result["attempts"];
    assert_eq!(result["role"], "coder");
    assert!(
        attempts
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["role"] == "coder")
    );
    assert_eq!(attempts[0]["pass"], false);
    assert_eq!(attempts[1]["pass"], true);
    assert_eq!(attempts[3]["outside_scope"], true);
    assert_eq!(attempts[4]["test_only"], true);
    let path = root.join("bench-old");
    fs::create_dir(&path).unwrap();
    suite = result;
    suite["version"] = 2.into();
    suite["timestamp"] = (now.as_secs() - 86400 * 8).into();
    fs::write(path.join("result.json"), suite.to_string()).unwrap();
    let report = report::read(&root, now.as_secs()).unwrap();
    assert_eq!(report.as_array().unwrap().len(), 2);
    let week = &report[0]["week"];
    assert_eq!(report[0]["calibration"]["local_minus_public"], -0.2);
    assert_eq!(report[0]["provider"], "local");
    let rates = &week["task_rates"]["pass@3"];
    assert_eq!(rates["n"], 2);
    assert_eq!(rates["solved"], 1);
    assert!((rates["ci95"][0].as_f64().unwrap() - 0.09453).abs() < 0.00001);
    assert_eq!(week["pass@1"]["median"], 0.);
    assert_eq!(week["pass@3"]["median"], 0.5);
    assert_eq!(week["tokens_per_solved"]["median"], 60.);
    assert_eq!(week["usd_per_solved"]["median"], 3.);
    assert_eq!(week["output_tokens_s"]["median"], 25.);
    assert_eq!(week["first_output_ms"]["median"], 25.);
    assert_eq!(report[1]["week"]["n"], 0);
    assert_eq!(report[1]["month"]["n"], 1);
    assert_eq!(report[1]["all"]["n"], 1);
}

#[test]
fn grader_requires_hidden_checks_to_finish_and_exit_cleanly() {
    let root = crate::scratch::test_dir("grader");
    let suite: Value = serde_json::from_str(include_str!("../../bench/core.json")).unwrap();
    for task in suite["tasks"].as_array().unwrap() {
        let (program, compiled) = match task["language"].as_str().unwrap() {
            "rust" => ("rustc", true),
            "go" => ("go", true),
            "c" => ("cc", true),
            "shell" => (bash_program(), false),
            "js" => ("node", false),
            "python" => (if cfg!(windows) { "python" } else { "python3" }, false),
            _ => panic!(),
        };
        for (marker, status) in [(false, true), (true, false), (true, true)] {
            let mut calls = 0;
            let pass = grade(&root, task, "candidate", |cmd, dir| {
                calls += 1;
                let source = solution(task)?;
                let main = source.replace("solution", "main");
                assert_eq!(bounded(&dir.join(source))?, "candidate");
                let harness = bounded(&dir.join(main))?;
                let checks = task["checks"].as_array().unwrap();
                for check in checks {
                    assert!(harness.contains(check.as_str().unwrap()))
                }
                assert!(
                    harness
                        .find(checks.last().unwrap().as_str().unwrap())
                        .unwrap()
                        < harness.rfind("passed").unwrap()
                );
                if calls == 1 {
                    assert_eq!(cmd.get_program(), program);
                    if compiled {
                        return Ok(true);
                    }
                }
                if marker {
                    fs::write(dir.join("passed"), "ok")?
                }
                Ok(status)
            })
            .unwrap();
            assert_eq!(calls, if compiled { 2 } else { 1 });
            assert_eq!(pass, marker && status);
            assert!(!root.join("grade").exists());
        }
    }
}

#[test]
fn telemetry_requires_matching_final_events() {
    use run::EventCollector;
    let dir = crate::scratch::test_dir("metrics");
    let adapter = Adapter(&dir);
    assert_eq!(adapter.output_tokens(), None);
    fs::write(dir.join("usage.json"), r#"{"output_tokens":12}"#).unwrap();
    assert_eq!(adapter.output_tokens(), Some(12));
    let file = dir.join("actions.jsonl");
    for (duration, expected) in [(0, None), (500, Some(24.))] {
        fs::write(
            &file,
            format!(
                "{}\n{}\n{}\n{}\n",
                "x".repeat(70000),
                json!({"run_id":"a","type":"output","first_output_ms":0,"output_tokens":12}),
                json!({"run_id":"a","type":"resources"}),
                json!({"run_id":"a","type":"end","duration_ms":duration})
            ),
        )
        .unwrap();
        assert_eq!(telemetry(&dir, "a"), (Some(0), expected));
        assert_eq!(telemetry(&dir, "b"), (None, None));
    }
    fs::write(file, "truncated").unwrap();
    assert_eq!(telemetry(&dir, "a"), (None, None));
}

#[test]
fn agents_launch_headless_with_their_dispatch_flags_and_model() {
    let l = Launch {
        prompt: "do it",
        prompt_file: Path::new("logs/prompt.md"),
        work: Path::new("work"),
        logs: Path::new("logs"),
        file: "solution.rs",
        timeout: Duration::from_secs(600),
        settings: None,
        extra: &[],
        context: None,
    };
    let args = |agent: &str, model: &str| -> Option<Vec<String>> {
        agent_launch(agent, model, &l).map(|(p, a)| {
            assert!(!p.is_empty());
            a.iter().map(|s| s.to_string_lossy().into_owned()).collect()
        })
    };
    let has = |a: &[String], seq: &[&str]| a.windows(seq.len()).any(|w| w == seq);
    let grok = args("Grok", "grok-4.7").unwrap();
    assert!(has(&grok, &["-m", "grok-4.7"]));
    assert!(has(
        &grok,
        &[
            "--prompt-file",
            &Path::new("logs/prompt.md").to_string_lossy()
        ]
    ));
    assert!(has(&grok, &["--permission-mode", "acceptEdits"]) && has(&grok, &["--no-memory"]));
    let codex = args("Codex", "gpt-x").unwrap();
    assert!(has(&codex, &["exec", "-m", "gpt-x"]) && has(&codex, &["-s", "workspace-write"]));
    assert_eq!(codex.last().unwrap(), "do it");
    let agy = args("Gemini-AG", "g").unwrap();
    assert!(has(&agy, &["--model", "g"]) && has(&agy, &["--mode", "accept-edits"]));
    assert!(has(&agy, &["--print-timeout", "660s"]));
    assert!(has(&agy, &["-p", "do it"]));
    let large = "x".repeat(40000);
    let long = Launch {
        prompt: &large,
        ..l
    };
    let (_, args_long) = agent_launch("Gemini-AG", "g", &long).unwrap();
    assert!(
        args_long
            .last()
            .unwrap()
            .to_string_lossy()
            .contains("prompt.md")
    );
    assert!(
        !args("Gemini-AG", "unknown")
            .unwrap()
            .contains(&"--model".to_owned())
    );
    for or in ["DeepSeek-OR", "Qwen-OR", "Nemotron-OR"] {
        let a = args(or, "openrouter/x").unwrap();
        assert!(has(&a, &["--model", "openrouter/x"]) && has(&a, &["--yes-always"]));
        assert!(has(
            &a,
            &[
                "--message-file",
                &Path::new("logs/prompt.md").to_string_lossy()
            ]
        ));
        assert!(a.contains(&"solution.rs".to_owned()));
    }
    assert!(
        args("Grok", "unknown").is_none(),
        "the model must reach the CLI"
    );
    assert!(args("Claude", "m").is_none() && args("Nobody", "m").is_none());
}

#[test]
fn harness_errors_are_recorded_apart_and_not_graded() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let root = crate::scratch::test_dir("harness");
    let cfg = Config {
        prompt_sweep: None,
        effort: None,
        resume: None,
        tuning: false,
        root: root.clone(),
        agent: "Grok".into(),
        model: "grok-4.7".into(),
        provider: "xai".into(),
        program: None,
        args: vec![],
        trials: 6,
        timeout: Duration::from_secs(60),
        price: None,
        pace: None,
        settings: None,
        max_usd: None,
        answer_limit: None,
        context: None,
        first_trial: 1,
    };
    let mut suite = suite("calibration-rust").unwrap();
    suite["tasks"] = json!([suite["tasks"][0].clone()]);
    suite["template"] = json!("T3-v1");
    let task = suite["tasks"][0].clone();
    let mut n = 0;
    let agent = |req: RunRequest, work: &Path| {
        n += 1;
        // Headless: no terminal input, and a TUI ends the attempt at once.
        assert_eq!(req.stdin, crate::run::Input::Null);
        assert!(req.stop_on_tui);
        // The agent's own headless launch, the model and the compiled prompt file.
        let args: Vec<String> = req
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "--prompt-file") && args.iter().any(|a| a == "grok-4.7"));
        assert_eq!(req.timeout, Some(Duration::from_secs(60)));
        let prompt = fs::read_to_string(req.log_dir.join("prompt.md"))?;
        assert!(
            prompt.contains("Edit solution.rs so the test passes"),
            "T3-v1 compiled"
        );
        assert!(prompt.contains(task["example"].as_str().unwrap()));
        assert!(!prompt.contains(task["checks"][0].as_str().unwrap()));
        assert!(work.join("test_solution.rs").is_file());
        let mut out = RunOutcome {
            spawn_failed: false,
            first_output_ms: Some(5),
            stalled: false,
            stopped: false,
            timed_out: false,
            exit_code: 0,
            acceptance: None,
            tui: false,
            browser: false,
            asleep: false,
        };
        match n {
            1 => {
                out.spawn_failed = true;
                out.stopped = true;
                out.first_output_ms = None;
            }
            2 => fs::write(
                req.log_dir.join("stdout.log"),
                b"\x1b]0;grok\x07\x1b[?1049h\x1b[?25l",
            )?,
            3 => {
                out.timed_out = true;
                out.first_output_ms = None;
            }
            4 => {
                // Timed out after output: the model's failure.
                out.timed_out = true;
            }
            // A TUI seen live (the run stopped early), with nothing left in the logs.
            6 => out.tui = true,
            _ => fs::write(work.join("solution.rs"), "fixed")?,
        }
        Ok(out)
    };
    let mut graded = 0;
    let result = batch(&cfg, &suite, now, agent, |_, _, code| {
        graded += 1;
        Ok(code == "fixed")
    })
    .unwrap();
    let a = &result["attempts"];
    assert_eq!(a[0]["harness"], "launch");
    assert_eq!(a[1]["harness"], "tui");
    assert_eq!(a[2]["harness"], "timeout");
    assert!(a[3]["harness"].is_null() && a[3]["pass"] == false);
    assert!(a[4]["harness"].is_null() && a[4]["pass"] == true);
    assert_eq!(a[5]["harness"], "tui");
    assert_eq!(graded, 2, "spoiled attempts are not graded");
    assert_eq!(
        crate::prompt::tune::pass_rate(&result),
        (0.5, 2),
        "and not counted"
    );
}

fn outcome() -> RunOutcome {
    RunOutcome {
        spawn_failed: false,
        first_output_ms: Some(5),
        stalled: false,
        stopped: false,
        timed_out: false,
        exit_code: 0,
        acceptance: None,
        tui: false,
        browser: false,
        asleep: false,
    }
}

fn one_task_cfg(tag: &str, trials: usize) -> (Config, Value, crate::scratch::Scratch, Duration) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let root = crate::scratch::test_dir(tag);
    let cfg = Config {
        prompt_sweep: None,
        effort: None,
        resume: None,
        tuning: false,
        root: root.clone(),
        agent: "Grok".into(),
        model: "grok-4.7".into(),
        provider: "xai".into(),
        program: None,
        args: vec![],
        trials,
        timeout: Duration::from_secs(60),
        price: None,
        pace: None,
        settings: None,
        max_usd: None,
        answer_limit: None,
        context: None,
        first_trial: 1,
    };
    let mut suite = suite("calibration-rust").unwrap();
    suite["tasks"] = json!([suite["tasks"][0].clone()]);
    suite["template"] = json!("T3-v1");
    (cfg, suite, root, now)
}

#[test]
fn empty_pass_is_ungraded_but_wrong_and_mixed_edits_count() {
    for edits in [
        vec!["", ""],
        vec![""],
        vec!["wrong", "wrong"],
        vec!["", "right"],
    ] {
        let (mut cfg, suite, root, now) = one_task_cfg("empty-pass", edits.len());
        cfg.agent = "Gemini-AG".into();
        cfg.model = "gemini-4-neon-medium".into();
        let mut answers = edits.iter();
        let doc = batch(
            &cfg,
            &suite,
            now,
            |req, work| {
                let answer = answers.next().unwrap();
                if answer.is_empty() {
                    fs::write(req.log_dir.join("stdout.log"), "Here is a suggestion")?;
                } else {
                    fs::write(work.join("solution.rs"), answer)?;
                }
                Ok(outcome())
            },
            |_, _, code| Ok(code == "right"),
        )
        .unwrap();
        let rows = report::read(&root, now.as_secs()).unwrap();
        if edits == ["", ""] {
            assert!(doc["reason"].as_str().unwrap().contains("setup problem"));
            assert!(doc["error"].as_str().unwrap().contains("changed nothing"));
            assert_eq!(rows, json!([]));
            assert_eq!(crate::prompt::tune::pass_rate(&doc).1, 0);
            // Saved passes predating the warning still carry empty_diff.
            let legacy = root.join("bench-legacy");
            fs::create_dir(&legacy).unwrap();
            let mut old = doc.clone();
            for k in ["reason", "error"] {
                old.as_object_mut().unwrap().remove(k);
            }
            for a in old["attempts"].as_array_mut().unwrap() {
                a["harness"] = Value::Null;
            }
            fs::write(legacy.join("result.json"), old.to_string()).unwrap();
            assert_eq!(report::read(&root, now.as_secs()).unwrap(), json!([]));
        } else {
            assert!(doc["error"].is_null());
            assert_eq!(doc["attempts"][0]["pass"], false);
            assert_eq!(crate::prompt::tune::pass_rate(&doc).1, edits.len());
            assert_eq!(rows[0]["all"]["pass@1"]["median"], 0.0);
            if edits.contains(&"right") {
                assert_eq!(doc["attempts"][1]["pass"], true);
            }
        }
    }
}

#[test]
fn plain_calibration_records_default_template() {
    let (cfg, mut suite, root, now) = one_task_cfg("plain-calibration", 1);
    suite.as_object_mut().unwrap().remove("template");
    let agent = |_: RunRequest, work: &Path| {
        fs::write(work.join("solution.rs"), "fixed")?;
        Ok(outcome())
    };
    batch(&cfg, &suite, now, agent, |_, _, _| Ok(true)).unwrap();
    let dir = root.join(format!("bench-{}-{}", now.as_nanos(), std::process::id()));
    let doc: Value = serde_json::from_str(&bounded(&dir.join("result.json")).unwrap()).unwrap();
    assert_eq!(doc["template"], "T1-v1");
}

#[test]
fn plain_calibration_imports_null_template_but_requires_hash() {
    use crate::prompt::{ab, tune};
    let (_, _, root, _) = one_task_cfg("legacy-calibration", 1);
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    let mut doc = json!({
        "agent":"Grok", "model":"grok-4.7", "suite":"calibration-rust",
        "role":"coder", "template":null, "timestamp":1, "harness":{},
        "attempts":[{"task":"sample","run_id":"sample-1","role":"coder","pass":true,"trial":1}]
    });
    let path = root.join("result.json");
    fs::write(&path, doc.to_string()).unwrap();
    assert!(tune::import_results(&state, &root).is_err());
    doc["suite_hash"] = json!("fixture");
    fs::write(path, doc.to_string()).unwrap();
    assert_eq!(
        tune::import_results(&state, &root).unwrap()["attempts_added"],
        1
    );
    let saved = ab::load_state(&state).unwrap();
    assert_eq!(
        saved["agents"]["Grok"]["tune"]["measurements"][0]["template"],
        "T1-v1"
    );
}

#[test]
fn prompt_sweep_has_distinct_bounded_prompts_and_no_hidden_inputs() {
    use crate::prompt::sweep;
    let grid = sweep::grid(200000);
    assert_eq!(grid.len(), 32);
    let mut seen = std::collections::BTreeSet::new();
    for role in sweep::ROLES {
        let mut task = suite(sweep::suites(role)[0]).unwrap()["tasks"][0].clone();
        for field in ["answer", "checks", "defects", "defect"] {
            task[field] = json!("private grader data");
        }
        for &setting in &grid {
            let prompt = sweep_prompt(&task, setting, 200000).unwrap();
            assert!(prompt.contains(task["task"].as_str().unwrap()));
            assert_eq!(prompt.contains("Visible test\n"), setting.visible_test);
            assert!(!prompt.contains("private grader data"));
            assert!(prompt.len() <= 200000 && prompt.len() >= setting.size);
            assert!(seen.insert(fnv1a(prompt.as_bytes())));
        }
        for &setting in &sweep::grid(3500) {
            let prompt = sweep_prompt(&task, setting, 3500).unwrap();
            assert!(prompt.len() <= 3500);
        }
        assert!(sweep_prompt(&task, grid[1], 8).is_err());
    }
}

#[test]
fn prompt_sweep_hides_the_example_from_the_workspace_but_keeps_grading_it() {
    for (i, s) in crate::prompt::sweep::grid(8000)
        .into_iter()
        .enumerate()
        .take(2)
    {
        let (mut cfg, suite, _root, now) = one_task_cfg("prompt-example", 3);
        cfg.agent = "Codex".into();
        cfg.prompt_sweep = Some((s, 8000));
        let (name, body) = example_test(&suite["tasks"][0]).unwrap();
        let agent = |req: RunRequest, work: &Path| {
            assert_eq!(req.stdin, crate::run::Input::PromptFile);
            assert_eq!(req.args.last().unwrap(), "-");
            let prompt = fs::read_to_string(req.prompt.unwrap())?;
            assert_eq!(prompt.contains(&body), i == 1);
            assert_eq!(work.join(name).exists(), i == 1);
            fs::write(work.join("usage.json"), r#"{"tokens":100}"#)?;
            fs::write(work.join("solution.rs"), "unchanged bug")?;
            Ok(outcome())
        };
        let mut checks = 0;
        let result = batch(&cfg, &suite, now, agent, |_, task, _| {
            checks += 1;
            assert_eq!(example_test(task).unwrap().1, body);
            Ok(false)
        })
        .unwrap();
        assert_eq!(checks, 3);
        assert!(
            result["attempts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|a| a["pass"] == false)
        );
    }
}

#[test]
fn provider_errors_are_harness_errors_not_fails() {
    let (cfg, suite, root, now) = one_task_cfg("provider", 6);
    let mut n = 0;
    let agent = |req: RunRequest, work: &Path| {
        n += 1;
        if n == 1 {
            fs::write(work.join("solution.rs"), "fixed")?;
        } else {
            // The file is left as it was, and the CLI printed a 429 (as aider
            // did in logs/tune/GLM-OR-20261217-2238.json).
            fs::write(
                req.log_dir.join("stderr.log"),
                "litellm.RateLimitError: RateLimitError: OpenrouterException - {\"error\":{\"message\":\"Provider returned error\",\"code\":429}}",
            )?;
        }
        Ok(outcome())
    };
    let err = batch(&cfg, &suite, now, agent, |_, _, code| Ok(code == "fixed")).unwrap_err();
    assert!(
        err.to_string().contains("provider errors in a row"),
        "{err}"
    );
    assert_eq!(n, 4, "the third provider error in a row ends the pass");
    // The attempts are kept, the provider ones not graded or counted.
    let dir = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    let kept: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("result.json")).unwrap()).unwrap();
    let a = kept["attempts"].as_array().unwrap();
    assert_eq!(a.len(), 4);
    assert!(
        a[1..]
            .iter()
            .all(|x| x["harness"] == "provider" && x["pass"] == false)
    );
    assert_eq!(crate::prompt::tune::pass_rate(&kept), (1.0, 1));
    // A model that edits and fails is still a fail, whatever it printed.
    assert!(provider_error_text("Error code: 429 - rate limited"));
    assert!(!provider_error_text("fixed line 429 of the parser"));
}

#[test]
fn running_the_visible_test_is_not_out_of_scope() {
    let (cfg, suite, _root, now) = one_task_cfg("scope", 4);
    let mut n = 0;
    let agent = |_req: RunRequest, work: &Path| {
        n += 1;
        fs::write(work.join("solution.rs"), "fixed")?;
        match n {
            // Ran the test: Python bytecode and the compiled test are left.
            1 => {
                fs::create_dir(work.join("__pycache__"))?;
                fs::write(work.join("__pycache__/x.pyc"), "b")?;
                fs::write(work.join("test_solution.exe"), "b")?;
                fs::write(work.join("test_solution.pdb"), "b")?;
                fs::write(work.join("test_solution"), "b")?;
            }
            // A new source file: out of scope.
            2 => fs::write(work.join("helper.rs"), "pub fn h() {}")?,
            // An edit to the visible test: out of scope.
            3 => fs::write(work.join("test_solution.rs"), "fn main() {}")?,
            _ => {}
        }
        Ok(outcome())
    };
    let result = batch(&cfg, &suite, now, agent, |_, _, code| Ok(code == "fixed")).unwrap();
    let a = &result["attempts"];
    assert_eq!(a[0]["pass"], true, "{}", a[0]);
    assert_eq!(a[1]["outside_scope"], true);
    assert_eq!(a[2]["outside_scope"], true);
    assert_eq!(a[3]["pass"], true);
}

#[test]
fn every_headless_launch_may_run_the_example_test() {
    let l = Launch {
        prompt: "do it",
        prompt_file: Path::new("logs/prompt.md"),
        work: Path::new("work"),
        logs: Path::new("logs"),
        file: "solution.rs",
        timeout: Duration::from_secs(600),
        settings: None,
        extra: &[],
        context: None,
    };
    let args = |agent: &str| -> Vec<String> {
        agent_launch(agent, "m", &l)
            .unwrap()
            .1
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    };
    let has = |a: &[String], seq: &[&str]| a.windows(seq.len()).any(|w| w == seq);
    let grok = args("Grok");
    let run = test_command(&l.logs.join(test_script(l.file).unwrap().0));
    for cmd in [run.clone(), format!("{run}; echo EXIT:$?")] {
        assert!(has(&grok, &["--allow", &format!("Bash({cmd})")]));
    }
    assert!(grok.iter().all(|arg| !arg.contains(":*")));
    // Codex's workspace-write sandbox runs commands in the folder.
    assert!(has(&args("Codex"), &["-s", "workspace-write"]));
    let aider = args("Qwen-OR");
    assert!(has(&aider, &["--auto-test", "--test-cmd"]));
    let script = Path::new("logs").join(test_script("solution.rs").unwrap().0);
    assert!(has(&aider, &["--test-cmd", &test_command(&script)]));
    assert!(
        test_script("solution.rs")
            .unwrap()
            .1
            .contains("rustc --edition=2024 test_solution.rs")
    );
}

#[test]
fn aider_launch_disables_release_notes() {
    let l = Launch::probe(Duration::from_secs(60));
    let (_, a) = agent_launch("GLM-OR", "openrouter/z", &l).unwrap();
    assert!(a.iter().any(|x| x == "--no-show-release-notes"));
}

#[test]
fn launch_is_refused_when_the_noop_browser_is_missing() {
    let dir = crate::scratch::test_dir("browser-missing");
    let missing = dir.join("no-such-dir/true.exe");
    let err = crate::run::check_noop_browser(&missing).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    let present = std::env::current_exe().unwrap();
    crate::run::check_noop_browser(&present).unwrap();
}

#[test]
fn a_browser_descendant_ends_the_pass() {
    let (cfg, suite, _root, now) = one_task_cfg("browser", 3);
    let mut n = 0;
    let agent = |_req: RunRequest, work: &Path| {
        n += 1;
        // Left by a killed pass, the folder says whose it was.
        let name = work.file_name().unwrap().to_str().unwrap();
        assert_eq!(crate::scratch::maker(name), Some(std::process::id()));
        let mut out = outcome();
        out.browser = true;
        Ok(out)
    };
    let err = batch(&cfg, &suite, now, agent, |_, _, _| Ok(true)).unwrap_err();
    assert!(err.to_string().contains("browser"), "{err}");
    assert_eq!(n, 1, "no later launch");
    // Replayed process commands: the openers are caught, ordinary tools not.
    for c in [
        r#""C:\Program Files\Google\Chrome\Application\chrome.exe" https://x"#,
        "msedge.exe --single-argument https://x",
        "rundll32.exe url.dll,FileProtocolHandler https://x",
        "cmd /c start https://x",
        "/usr/bin/xdg-open https://x",
        "powershell -c Start-Process https://x",
        r#"C:\Windows\system32\cmd.exe /d /s /c "start https://x""#,
        r#"cmd /c "echo a&start "" https://x""#,
        "cmd /c (start https://x)",
        r#""C:\Program Files\PowerShell\7\pwsh.exe" Start-Process https://x"#,
        r#"pwsh -NoProfile -Command "cd a; Start-Process https://x""#,
        "powershell -c if ($a) { Start-Process https://x }",
    ] {
        assert!(crate::run::browser_process(c), "{c}");
    }
    for c in [
        "rustc test_solution.rs",
        "python test_solution.py",
        "codex exec -m m",
        "git status",
        r#"cmd.exe /d /s /c "npm start --silent""#,
        "cmd /c npm start x",
        "cmd /c npm restart api",
        "cmd /c git bisect start HEAD",
        "pwsh -c Select-String Start-Process a.ps1",
        r#"powershell -Command "Write-Output 'start-process'""#,
    ] {
        assert!(!crate::run::browser_process(c), "{c}");
    }
}

#[test]
fn preflight_checks_cli_login_and_compilers_without_a_model_call() {
    let home = crate::scratch::test_dir("preflight");
    fs::create_dir_all(home.join(".codex")).unwrap();
    fn none(_: &str) -> Option<String> {
        None
    }
    fn key(k: &str) -> Option<String> {
        (k == "OPENROUTER_API_KEY").then(|| "k".to_owned())
    }
    fn all(_: &str) -> bool {
        true
    }
    fn no_rustc(n: &str) -> bool {
        n != "rustc"
    }
    fn nothing(_: &str) -> bool {
        false
    }
    let p =
        |env: &'static dyn Fn(&str) -> Option<String>, path: &'static dyn Fn(&str) -> bool| Probe {
            home: &home,
            env,
            on_path: path,
        };
    // Logged out: refused.
    assert!(
        preflight("Codex", "m", &p(&none, &all))
            .unwrap_err()
            .contains("login")
    );
    fs::write(home.join(".codex/auth.json"), "{}").unwrap();
    preflight("Codex", "m", &p(&none, &all)).unwrap();
    assert!(
        preflight("Codex", "m", &p(&none, &no_rustc))
            .unwrap_err()
            .contains("rustc")
    );
    assert!(preflight("Qwen-OR", "q", &p(&none, &all)).is_err());
    preflight("Qwen-OR", "q", &p(&key, &all)).unwrap();
    assert!(
        preflight("Codex", "m", &p(&none, &nothing))
            .unwrap_err()
            .contains("not found")
    );
}

#[test]
fn a_stopped_bench_keeps_its_attempts_and_resumes() {
    let (mut cfg, suite, root, now) = one_task_cfg("resume", 3);
    let name = suite["tasks"][0]["id"].clone();
    // Trial 1 was judged before the stop; trial 2 was spoiled and re-runs.
    cfg.resume = Some(
        json!({"agent":cfg.agent,"model":cfg.model,"provider":cfg.provider,
            "suite":suite["suite"],"suite_hash":suite_hash(&suite),"template":suite["template"],
            "timeout_s":60,"harness":harness_fingerprint(&cfg).unwrap(),"attempts":[
            json!({"task": name, "trial": 1, "pass": true, "harness": null, "usd": 0.5}),
            json!({"task": name, "trial": 2, "pass": false, "harness": "provider"}),
        ]}),
    );
    let mut launched = 0;
    let agent = |_req: RunRequest, work: &Path| {
        launched += 1;
        fs::write(work.join("solution.rs"), "fixed")?;
        Ok(outcome())
    };
    let result = batch(&cfg, &suite, now, agent, |_, _, c| Ok(c == "fixed")).unwrap();
    assert_eq!(launched, 2, "trials 2 and 3 run, trial 1 is kept");
    assert_eq!(result["attempts"][0]["usd"], 0.5);
    assert_eq!(result["attempts"][0]["resumed"], true);
    assert_eq!(result["attempts"][0]["role"], "coder");
    assert_eq!(crate::prompt::tune::spend(&result).2, None);
    assert_eq!(
        result["fingerprint"]["measurement"]["suite_hash"],
        result["suite_hash"]
    );
    assert_eq!(result["fingerprint"]["build"], result["harness"]["aeon"]);
    assert_eq!(result["attempts"].as_array().unwrap().len(), 3);
    // A changed measurement cannot reuse a previously judged attempt.
    cfg.resume.as_mut().unwrap()["suite_hash"] = json!("different");
    assert!(
        batch(
            &cfg,
            &suite,
            now + Duration::from_secs(1),
            |_, _| panic!("must refuse before launch"),
            |_, _, _| Ok(true)
        )
        .is_err()
    );
    // The tune runner finds the stopped pass to resume.
    let dir = root.join("bench-old");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("result.json"),
        json!({"agent": "Codex", "model": "m", "suite": "calibration-rust", "template": "T3-v1",
               "timestamp": 1000, "error": "agent stopped", "attempts": [], "harness": {}})
        .to_string(),
    )
    .unwrap();
    // A pass with no harness fingerprint, or a void one, never resumes.
    for bad in [json!({"harness": null}), json!({"void": "old harness"})] {
        let other = root.join("bench-unfit");
        fs::create_dir_all(&other).unwrap();
        let mut doc = json!({"agent": "Codex", "model": "m", "suite": "calibration-rust", "template": "T3-v1",
               "timestamp": 1200, "error": "agent stopped", "attempts": [], "harness": {}});
        for (k, v) in bad.as_object().unwrap() {
            doc[k] = v.clone();
        }
        fs::write(other.join("result.json"), doc.to_string()).unwrap();
        let found =
            crate::prompt::tune::resumable(&root, "Codex", "m", "calibration-rust", "T3-v1", 1500);
        assert_eq!(found.as_deref(), Some(dir.as_path()), "{bad}");
        fs::remove_dir_all(&other).unwrap();
    }
    let found =
        crate::prompt::tune::resumable(&root, "Codex", "m", "calibration-rust", "T3-v1", 1500);
    assert_eq!(found.as_deref(), Some(dir.as_path()));
    assert!(
        crate::prompt::tune::resumable(
            &root,
            "Codex",
            "m",
            "calibration-rust",
            "T3-v1",
            1000 + 90_000
        )
        .is_none()
    );
    assert!(
        crate::prompt::tune::resumable(&root, "Grok", "m", "calibration-rust", "T3-v1", 1500)
            .is_none()
    );
}

#[test]
fn aider_output_gives_tokens_cost_backoff_and_rate_limits() {
    let text = "Tokens: 2.3k sent, 512 received. Cost: $0.0011 message, $0.0011 session.\n\
litellm.RateLimitError: RateLimitError: OpenrouterException - code 429\n\
Retrying in 0.5 seconds...\n\
litellm.RateLimitError: RateLimitError: OpenrouterException - code 429\n\
Retrying in 2.0 seconds...\n\
Tokens: 1.2k sent, 1.5k cache write, 88 received.\n\
Cost: $0.0010 message, $0.0021 session.\n";
    let s = parse_cli_spend(text);
    assert_eq!(s.tokens_in, Some(3500));
    assert_eq!(s.tokens_out, Some(600));
    assert_eq!(s.usd, Some(0.0021), "the last session figure");
    assert_eq!(s.backoff_s, 2.5);
    assert_eq!(s.rate_limits, 2);
    assert_eq!(parse_cli_spend("nothing here"), CliSpend::default());
}

#[test]
fn attempt_dollars_come_from_usage_then_cli_then_price() {
    assert_eq!(
        attempt_usd(Some(0.2), Some(0.1), None, None),
        (Some(0.2), Some("reported"))
    );
    assert_eq!(
        attempt_usd(None, Some(0.1), Some((1, 1)), Some((1.0, 1.0))),
        (Some(0.1), Some("cli"))
    );
    let (u, src) = attempt_usd(None, None, Some((1_000_000, 500_000)), Some((0.07, 0.35)));
    assert!((u.unwrap() - 0.245).abs() < 1e-9);
    assert_eq!(src, Some("price"));
    assert_eq!(attempt_usd(None, None, Some((1, 1)), None), (None, None));
    assert_eq!(
        attempt_usd(None, None, None, Some((0.07, 0.35))),
        (None, None)
    );
    // Free in the price table: $0, not the CLI's own figure.
    assert_eq!(
        attempt_usd(None, Some(0.004), Some((10, 10)), Some((0.0, 0.0))),
        (Some(0.0), Some("price"))
    );
    assert_eq!(parse_price("0.07,0.35"), Some((0.07, 0.35)));
    assert_eq!(parse_price("x,1"), None);
}

/// A time that moves only when a test or a sleep moves it.
#[derive(Default)]
struct HandTime {
    now: std::cell::Cell<Duration>,
    sleeps: std::cell::RefCell<Vec<Duration>>,
}

impl HandTime {
    fn pass(&self, by: Duration) {
        self.now.set(self.now.get() + by);
    }
}

impl Time for HandTime {
    fn now(&self) -> Duration {
        self.now.get()
    }
    fn sleep(&self, wait: Duration) {
        self.sleeps.borrow_mut().push(wait);
        self.pass(wait);
    }
}

#[test]
fn the_machines_time_sleeps_at_least_as_long_as_asked() {
    let time = Monotonic(Instant::now());
    let before = time.now();
    time.sleep(Duration::from_millis(5));
    assert!(time.now() - before >= Duration::from_millis(5));
}

/// One recorded pass at every level: a timeout, a rate limit with a retry, a
/// wrong answer, and a cost close to the cap. Each level prints exactly its
/// own lines and those of the levels before it, and the result stays the same.
#[test]
fn each_log_level_prints_its_lines_and_the_result_stays_the_same() {
    const KEY: &str = "sk-live-0123456789abcdef";
    let (mut cfg, suite, root, now) = one_task_cfg("loglevels", 4);
    cfg.effort = Some("high".into());
    cfg.pace = Some(60.0);
    cfg.max_usd = Some(0.1);
    cfg.price = Some((1., 5.));
    cfg.answer_limit = Some(10_000);
    cfg.program = Some(root.join("coder.exe").into());
    cfg.args = vec!["--api-key".into(), KEY.into()];
    let pass = |level| {
        let time = HandTime::default();
        let mut n = 0;
        let agent = |req: RunRequest, work: &Path| {
            n += 1;
            let log = |text: &str| fs::write(req.log_dir.join("stdout.log"), text);
            let mut out = outcome();
            time.pass(Duration::from_millis([60_000, 300, 1500, 2000][n - 1]));
            if n == 1 {
                (out.timed_out, out.first_output_ms, out.exit_code) = (true, None, 1);
                return Ok(out);
            }
            let answer = if n == 3 {
                "WRONG ANSWER"
            } else {
                "RIGHT ANSWER"
            };
            fs::write(work.join("solution.rs"), answer)?;
            let usd = [0.003, 0.004, 0.03][n - 2];
            let limited = "litellm.RateLimitError: 429\nRetrying in 4.0 seconds...\n";
            log(&format!(
                "{}{KEY}\nTokens: 1k sent, 200 received.\nCost: ${usd} message, ${usd} session.\n",
                if n == 2 { limited } else { "" }
            ))?;
            Ok(out)
        };
        let (doc, lines) = log::captured(level, || {
            batch_timed(&cfg, &suite, now, &time, agent, |_, _, code| {
                Ok(code == "RIGHT ANSWER")
            })
        });
        let dir = root.join(format!("bench-{}-{}", now.as_nanos(), std::process::id()));
        let id = dir.file_name().unwrap().to_string_lossy().into_owned();
        fs::remove_dir_all(&dir).unwrap();
        let lines = lines
            .replace(&*dir.to_string_lossy(), "PASS")
            .replace(&id, "PASS")
            .replace('\\', "/");
        (crate::canonical::text(&doc.unwrap()), lines)
    };
    let (silent, none) = pass(Level::Off);
    assert_eq!(none, "");
    let (_, all) = pass(Level::Trace);
    let all: Vec<&str> = all.lines().collect();
    let expected: Vec<&str> = RECORDED_PASS.trim().lines().collect();
    assert_eq!(all, expected);
    for (name, level) in log::LEVELS {
        let (doc, lines) = pass(level);
        assert_eq!(doc, silent, "{name}");
        let upto: Vec<&str> = expected
            .iter()
            .copied()
            .filter(|l| Level::parse(l.split(' ').nth(1).unwrap()).unwrap() <= level)
            .collect();
        assert_eq!(lines.lines().collect::<Vec<_>>(), upto, "{name}");
        let own = format!(" {name} ");
        assert_eq!(lines.contains(&own), level != Level::Off, "{name}");
        // Neither the prompt, the answers, the hidden checks nor the key.
        let task = &suite["tasks"][0];
        for s in [KEY, "ANSWER", "--api-key", "RateLimitError"] {
            assert!(!lines.contains(s), "{name}: {s}");
        }
        for k in ["task", "snapshot", "example"] {
            assert!(!lines.contains(task[k].as_str().unwrap()), "{name}: {k}");
        }
        for c in task["checks"].as_array().unwrap() {
            assert!(!lines.contains(c.as_str().unwrap()), "{name}: {c}");
        }
    }
}

#[test]
fn a_pass_without_a_known_cost_is_not_minus_zero() {
    let doc = json!({"trials":1,"attempts": [{"pass": false, "harness": null, "usd": null}]});
    assert_eq!(
        totals(&doc, Duration::ZERO),
        "1 trial per task, 0 passed, 1 failed, 0 lost (0 lost: refused command), 0.0 s, cost not known for 1"
    );
}

const RECORDED_PASS: &str = include_str!("recorded_pass.txt");

/// A pass that stops says so once, after the attempt that was lost.
#[test]
fn a_stopped_pass_is_one_error_line_with_its_reason() {
    let (mut cfg, suite, _root, now) = one_task_cfg("logstop", 2);
    let run = |cfg: &Config, now, agent: &dyn Fn(&Path) -> io::Result<RunOutcome>| {
        let (doc, lines) = log::captured(Level::Error, || {
            batch(cfg, &suite, now, |_, work| agent(work), |_, _, _| Ok(true))
        });
        let kinds: Vec<String> = lines
            .lines()
            .map(|l| l.split(' ').skip(3).collect::<Vec<_>>().join(" "))
            .map(|l| l.split(" [").next().unwrap().to_owned())
            .collect();
        (doc, kinds)
    };
    let name = suite["tasks"][0]["id"].as_str().unwrap();
    let browser = |_: &Path| {
        let mut out = outcome();
        out.browser = true;
        Ok(out)
    };
    let (doc, lines) = run(&cfg, now, &browser);
    assert!(doc.is_err());
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].starts_with(&format!(
            "{name} 1/2 browser: a browser or URL opener started; "
        )),
        "{lines:?}"
    );
    assert_eq!(
        lines[1],
        "- - aborted: a browser or URL opener started in the run's process tree: the pass stops"
    );
    // Tuning gets the document of a stopped pass, and the same line.
    cfg.tuning = true;
    let (doc, again) = run(&cfg, now + Duration::from_secs(1), &browser);
    assert_eq!(doc.unwrap()["partial"], true);
    assert_eq!(again[1], lines[1]);
    // An error that ends the pass is cleaned before it is printed.
    let refused = |_: &Path| Err(io::Error::other("no start: API_KEY=abc123\nbody"));
    let (doc, lines) = run(&cfg, now + Duration::from_secs(2), &refused);
    assert!(doc.is_err());
    assert_eq!(lines, ["- - aborted: no start: API_KEY=[redacted]"]);
}

/// The trace level names each grader step, never what it checks.
#[test]
fn the_trace_names_grader_steps_and_resumed_attempts_warn() {
    let (mut cfg, suite, root, now) = one_task_cfg("logresume", 2);
    let (passed, lines) = log::captured(Level::Trace, || {
        grade(&root, &suite["tasks"][0], "CODE", |_, _| Ok(false))
    });
    assert!(!passed.unwrap());
    let steps: Vec<&str> = lines
        .lines()
        .map(|l| l.split("grader: ").nth(1).unwrap())
        .collect();
    assert_eq!(steps[0], "starting rustc [-]");
    assert!(steps[1].starts_with("rustc failed after "), "{steps:?}");
    // A stopped pass with one judged attempt and one the harness lost.
    let mut n = 0;
    cfg.tuning = true;
    let first = batch(
        &cfg,
        &suite,
        now,
        |_, work| {
            n += 1;
            let mut out = outcome();
            out.stopped = n == 2;
            fs::write(work.join("solution.rs"), "fixed")?;
            Ok(out)
        },
        |_, _, _| Ok(true),
    )
    .unwrap();
    cfg.resume = Some(first);
    let (_, lines) = log::captured(Level::Info, || {
        let agent = |_: RunRequest, work: &Path| {
            fs::write(work.join("solution.rs"), "fixed")?;
            Ok(outcome())
        };
        batch(
            &cfg,
            &suite,
            now + Duration::from_secs(1),
            agent,
            |_, _, _| Ok(true),
        )
        .unwrap()
    });
    assert!(
        lines.contains("1/2 kept: pass in the resumed pass"),
        "{lines}"
    );
    assert!(
        lines.contains("warn Grok\u{b7}grok-4.7 ")
            && lines.contains("2/2 retry: the resumed pass lost this attempt: stopped"),
        "{lines}"
    );
}

#[test]
fn a_pass_records_cli_cost_and_backoff_writes_progress_and_paces() {
    let ms = Duration::from_millis;
    let (mut cfg, suite, root, now) = one_task_cfg("clicost", 5);
    cfg.pace = Some(600.0); // one start every 100 ms
    // How long each attempt takes: under, over and exactly the gap.
    let takes = [ms(30), ms(250), ms(100), ms(10), ms(0)];
    let time = HandTime::default();
    let mut starts = vec![];
    let dir_of = |root: &Path| fs::read_dir(root).unwrap().next().unwrap().unwrap().path();
    let agent = |req: RunRequest, work: &Path| {
        // Each start after the first sees the attempts before it on disk.
        if !starts.is_empty() {
            let kept: Value = serde_json::from_str(
                &fs::read_to_string(dir_of(&root).join("result.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(kept["attempts"].as_array().unwrap().len(), starts.len());
        }
        starts.push(time.now());
        time.pass(takes[starts.len() - 1]);
        fs::write(work.join("solution.rs"), "fixed")?;
        fs::write(
            req.log_dir.join("stdout.log"),
            "litellm.RateLimitError: RateLimitError: 429\nRetrying in 4.0 seconds...\n\
Tokens: 1k sent, 200 received.\nCost: $0.0030 message, $0.0030 session.\n",
        )?;
        Ok(outcome())
    };
    let result = batch_timed(&cfg, &suite, now, &time, agent, |_, _, code| {
        Ok(code == "fixed")
    })
    .unwrap();
    let a = result["attempts"].as_array().unwrap();
    assert_eq!(a.len(), 5);
    for (x, took) in a.iter().zip(takes) {
        let wall = x["wall_minutes"].as_f64().unwrap() * 60.0;
        assert!((wall - took.as_secs_f64()).abs() < 1e-9, "{x}");
        assert_eq!(x["usd"], 0.003, "{x}");
        assert_eq!(x["usd_source"], "cli");
        assert_eq!(x["usd_cli"], 0.003);
        assert_eq!(x["tokens_in"], 1000);
        assert_eq!(x["output_tokens"], 200);
        assert_eq!(x["backoff_s"], 4.0);
        assert_eq!(x["rate_limits"], 1);
    }
    // Starts are 100 ms apart, counted from the start before: a short attempt
    // waits out the rest, a long one is followed at once.
    assert_eq!(starts, [ms(0), ms(100), ms(350), ms(450), ms(550)]);
    let waited = time.sleeps.borrow();
    assert_eq!(waited.iter().sum::<Duration>(), ms(160), "{waited:?}");
}

#[test]
fn the_visible_test_runs_as_one_script_through_one_fixed_shell() {
    let (name, body) = test_script("solution.rs").unwrap();
    let cmd = test_command(&Path::new("logs").join(name));
    if cfg!(windows) {
        // cmd, never the CLI's own shell (PowerShell 5.1 has no `&&`).
        assert!(cmd.starts_with("cmd /c \""), "{cmd}");
        assert!(body.contains(r"&& .\test_solution.exe"), "{body}");
    } else {
        assert!(cmd.starts_with("sh '"), "{cmd}");
        assert!(body.contains("&& ./test_solution"), "{body}");
    }
    let (_, sh) = test_script("solution.sh").unwrap();
    assert!(sh.contains(&format!("\"{}\"", bash_program())), "{sh}");
    if cfg!(windows) {
        assert!(bash_program().ends_with(r"Git\bin\bash.exe"));
    }
    // Really run it: a passing and a failing Python visible test.
    let d = crate::scratch::test_dir("script");
    let (n, b) = test_script("solution.py").unwrap();
    let script = d.join(n);
    fs::write(&script, b).unwrap();
    fs::write(d.join("test_solution.py"), "import sys; sys.exit(0)").unwrap();
    assert!(run_test_script(&script, &d, &mut success).unwrap());
    fs::write(d.join("test_solution.py"), "import sys; sys.exit(3)").unwrap();
    assert!(!run_test_script(&script, &d, &mut success).unwrap());
    assert_eq!(fs::read_to_string(d.join(GRADER_EXIT)).unwrap(), "3");
}

#[test]
fn aider_runs_with_lf_endings_and_dispatch_model_settings() {
    let settings = Path::new("tools/aider-qwen.model.settings.yml");
    let extra = ["layout.rs".to_owned(), "render.rs".to_owned()];
    let l = Launch {
        prompt: "do it",
        prompt_file: Path::new("logs/prompt.md"),
        work: Path::new("work"),
        logs: Path::new("logs"),
        file: "solution.rs",
        timeout: Duration::from_secs(600),
        settings: Some(settings),
        extra: &extra,
        context: None,
    };
    let a: Vec<String> = agent_launch("Qwen-OR", "openrouter/q", &l)
        .unwrap()
        .1
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert!(a.iter().any(|s| s == "--auto-test"));
    let (_, single) = launch_args("Qwen-OR", "openrouter/q", &l, false).unwrap();
    assert!(
        !single
            .iter()
            .any(|s| s == "--auto-test" || s == "--test-cmd")
    );
    let has = |seq: &[&str]| a.windows(seq.len()).any(|w| w == seq);
    assert!(has(&["--line-endings", "lf"]), "{a:?}");
    // Outside a sweep every source file of a multi-file task is in the chat.
    // As `--file`: a second positional group is refused by aider's parser.
    assert!(
        has(&["--file", "layout.rs"]) && has(&["--file", "render.rs"]),
        "{a:?}"
    );
    assert!(
        has(&[
            "--model-settings-file",
            &std::path::absolute(settings).unwrap().to_string_lossy()
        ]),
        "{a:?}"
    );
}

#[test]
fn shell_answers_grade_the_same_with_crlf_endings_under_the_pinned_bash() {
    let suite = suite("calibration-t2").unwrap();
    let Some(task) = suite["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["language"] == "shell")
    else {
        return;
    };
    if !Path::new(bash_program()).is_file() && !on_path(bash_program()) {
        return;
    }
    let logs = crate::scratch::test_dir("crlf");
    let mut task = task.clone();
    task["current_files"] = json!({});
    let answer = task["answer"].as_str().unwrap().replace("\r\n", "\n");
    assert!(grade(&logs, &task, &answer, success).unwrap());
    assert!(grade(&logs, &task, &answer.replace('\n', "\r\n"), success).unwrap());
    // Evidence beside the attempt: the grader's exit code.
    assert_eq!(fs::read_to_string(logs.join(GRADER_EXIT)).unwrap(), "0");
    // The grader writes LF whatever the answer had (WSL or MSYS bash alike).
    let mut seen = false;
    grade(
        &logs,
        &task,
        &answer.replace('\n', "\r\n"),
        |_, dir: &Path| {
            let text = fs::read_to_string(dir.join("solution.sh"))?;
            assert!(!text.contains('\r'), "{text:?}");
            seen = true;
            Ok(false)
        },
    )
    .unwrap();
    assert!(seen);
}

#[test]
fn a_cli_crash_or_failed_exit_is_a_harness_error_and_provider_needs_an_error_line() {
    let logs = crate::scratch::test_dir("cli");
    let mut out = outcome();
    out.exit_code = 1;
    assert_eq!(harness_error(&out, &logs, false), Some("cli"));
    let out = outcome();
    fs::write(
        logs.join("stderr.log"),
        "Traceback (most recent call last):\n  File \"x\"\nUnicodeEncodeError: 'charmap'",
    )
    .unwrap();
    assert_eq!(harness_error(&out, &logs, true), Some("cli"));
    assert_eq!(harness_error(&out, &logs, false), None, "an edit was made");
    // A bare word in the model's own text is not a provider error.
    assert!(!provider_error_text(
        "fn quota_left(used: u64) -> u64 { // rate limit }"
    ));
    assert!(provider_error_text(
        "litellm.RateLimitError: RateLimitError: OpenrouterException - quota"
    ));
}

#[test]
fn grader_errors_and_test_command_voids_are_harness_and_evidence_is_kept() {
    let (cfg, suite, root, now) = one_task_cfg("graderr", 2);
    let agent = |_req: RunRequest, work: &Path| {
        fs::write(work.join("solution.rs"), "fixed")?;
        Ok(outcome())
    };
    let mut n = 0;
    let result = batch(&cfg, &suite, now, agent, |_, _, _| {
        n += 1;
        Err(if n == 1 {
            io::Error::new(io::ErrorKind::TimedOut, "grader timed out after 30 s")
        } else {
            io::Error::other(format!("{TEST_CMD_VOID}: x"))
        })
    })
    .unwrap();
    let a = result["attempts"].as_array().unwrap();
    assert_eq!(a[0]["harness"], "grader", "{}", a[0]);
    assert_eq!(a[1]["harness"], "test_cmd", "{}", a[1]);
    assert!(a.iter().all(|x| x["pass"] == false));
    let dir = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    for x in a {
        let logs = dir.join(x["run_id"].as_str().unwrap());
        assert_eq!(
            fs::read_to_string(logs.join("final-solution.rs")).unwrap(),
            "fixed"
        );
        assert!(logs.join("grader.error").is_file());
    }
}

#[test]
fn the_spend_cap_is_checked_after_every_attempt_and_results_carry_a_fingerprint() {
    let (mut cfg, suite, root, now) = one_task_cfg("cap", 5);
    cfg.max_usd = Some(0.005);
    let mut n = 0;
    let agent = |req: RunRequest, work: &Path| {
        n += 1;
        fs::write(work.join("solution.rs"), "fixed")?;
        fs::write(
            req.log_dir.join("stdout.log"),
            "Tokens: 1k sent, 200 received. Cost: $0.0030 message, $0.0030 session.\n",
        )?;
        Ok(outcome())
    };
    let err = batch(&cfg, &suite, now, agent, |_, _, code| Ok(code == "fixed")).unwrap_err();
    assert!(err.to_string().contains("spend cap"), "{err}");
    assert_eq!(n, 2, "stops after the attempt that passed the cap");
    let dir = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    let kept: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("result.json")).unwrap()).unwrap();
    let h = &kept["harness"];
    for k in [
        "aeon",
        "cli",
        "cli_version",
        "edit_format",
        "test_command",
        "shell",
        "bash",
    ] {
        assert!(h.as_object().unwrap().contains_key(k), "{k}: {h}");
    }
    assert_eq!(h["shell"], TEST_SHELL);
    assert_eq!(h["bash"], bash_program());
    assert_eq!(h["line_endings"], "lf");
    assert!(
        h["aeon"]
            .as_str()
            .unwrap()
            .starts_with(env!("AEON_VERSION"))
    );
    assert_eq!(kept["suite_hash"], suite_hash(&suite));
    let mut other = kept.clone();
    other["harness"]["edit_format"] = json!("diff");
    assert_ne!(fingerprint_key(&kept), fingerprint_key(&other));
    other = kept.clone();
    other["harness"]["settings"] = json!("elsewhere.yml");
    assert_eq!(
        fingerprint_key(&kept),
        fingerprint_key(&other),
        "the path is not the harness"
    );
}

#[test]
fn context_settings_reach_the_cli_flags() {
    use crate::prompt::context::Setting;
    let all = Setting::parse("map=2048,files=all,history=1024").unwrap();
    let extras = vec!["helper.rs".to_owned()];
    let mut l = Launch {
        prompt: "do it",
        prompt_file: Path::new("logs/prompt.md"),
        work: Path::new("work"),
        logs: Path::new("logs"),
        file: "solution.rs",
        timeout: Duration::from_secs(600),
        settings: None,
        extra: &[],
        context: Some((&all, &extras, Some("example_test.rs"))),
    };
    let args = |agent: &str, l: &Launch| -> Vec<String> {
        agent_launch(agent, "m", l)
            .unwrap()
            .1
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    };
    let a = args("Qwen-OR", &l);
    let has = |a: &[String], w: &[&str]| a.windows(w.len()).any(|x| x == w);
    assert!(has(&a, &["--map-tokens", "2048"]), "{a:?}");
    assert!(has(&a, &["--max-chat-history-tokens", "1024"]), "{a:?}");
    assert!(
        has(&a, &["--file", "helper.rs"]) && has(&a, &["--read", "example_test.rs"]),
        "{a:?}"
    );
    // The map needs a repository: no --no-git.
    assert!(!a.iter().any(|x| x == "--no-git"), "{a:?}");
    let target = Setting::parse("files=target").unwrap();
    l.context = Some((&target, &extras, Some("example_test.rs")));
    let a = args("Qwen-OR", &l);
    assert!(a.iter().any(|x| x == "--no-git"));
    assert!(
        !a.iter().any(|x| x == "helper.rs" || x == "--read"),
        "{a:?}"
    );
    let compact = Setting::parse("compact=32000").unwrap();
    l.context = Some((&compact, &extras, None));
    let a = args("Codex", &l);
    assert_eq!(
        a[..3],
        ["exec", "-c", "model_auto_compact_token_limit=32000"]
    );
    l.context = None;
    assert_eq!(args("Codex", &l)[1], "-m");
    assert!(by_product(".git"));
}

#[test]
fn tuning_stops_return_the_saved_partial_document_including_the_last_attempt() {
    for (reason, expected) in [
        ("benchmark stopped", 1),
        ("agent stopped", 2),
        ("agent timeout", 2),
        ("3 provider errors", 4),
        ("spend cap", 2),
    ] {
        let (mut cfg, suite, root, now) = one_task_cfg("partial", 6);
        cfg.tuning = true;
        if reason == "spend cap" {
            cfg.max_usd = Some(0.075);
            cfg.price = Some((1., 5.));
            cfg.answer_limit = Some(10_000);
        }
        let mut calls = 0;
        let launch = |req: RunRequest, work: &Path| {
            calls += 1;
            let mut out = outcome();
            if calls == 1 {
                fs::write(work.join("solution.rs"), "fixed")?;
                if reason == "benchmark stopped" {
                    fs::write(root.join("STOP"), "")?;
                }
            } else {
                match reason {
                    "agent stopped" => out.stopped = true,
                    "agent timeout" => {
                        out.timed_out = true;
                        out.first_output_ms = None;
                    }
                    "3 provider errors" => fs::write(
                        req.log_dir.join("stderr.log"),
                        "Error code: 429 - rate limited",
                    )?,
                    _ => (),
                }
            }
            Ok(out)
        };
        let doc = batch(&cfg, &suite, now, launch, |_, _, c| Ok(c == "fixed")).unwrap();
        assert_eq!(calls, expected, "{reason}");
        assert_eq!(doc["partial"], true);
        assert!(doc["reason"].as_str().unwrap().starts_with(reason));
        assert_eq!(doc["attempts"].as_array().unwrap().len(), expected);
        assert_eq!(doc["attempts"][0]["pass"], true);
        if reason == "agent stopped" {
            assert_eq!(doc["attempts"][1]["harness"], "stopped");
        }
        if reason == "agent timeout" {
            assert_eq!(doc["attempts"][1]["harness"], "timeout");
        }
        let saved = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .find(|e| e.path().is_dir())
            .unwrap()
            .path();
        assert_eq!(
            doc,
            serde_json::from_str::<Value>(&bounded(&saved.join("result.json")).unwrap()).unwrap()
        );
        assert_eq!(report::read(&root, now.as_secs()).unwrap(), json!([]));
    }
}

#[test]
fn measurement_ignores_build_and_paths_but_keeps_grading_and_model_settings() {
    let (mut cfg, suite, root, _) = one_task_cfg("measurement", 3);
    let path = root.join("settings.yml");
    cfg.settings = Some(path.clone());
    fs::write(&path, "edit_format: diff\nmax_tokens: 20").unwrap();
    let doc = json!({"suite_hash":suite_hash(&suite),"harness":harness_fingerprint(&cfg).unwrap()});
    let key = fingerprint_key(&doc);
    let mut other = doc.clone();
    other["harness"]["aeon"] = json!("0.1.0 new");
    other["harness"]["settings"] = json!("renamed");
    assert_eq!(fingerprint_key(&other), key);
    for field in ["test_command", "grader_version", "edit_format", "context"] {
        let mut changed = other.clone();
        changed["harness"][field] = json!("changed");
        assert_ne!(fingerprint_key(&changed), key, "{field}");
    }
    for field in ["suite_hash", "effort", "template", "temperature"] {
        let mut changed = other.clone();
        changed[field] = json!("changed");
        assert_ne!(fingerprint_key(&changed), key, "{field}");
    }
    fs::write(&path, "edit_format: diff\nmax_tokens: 30").unwrap();
    other["harness"] = harness_fingerprint(&cfg).unwrap();
    assert_ne!(fingerprint_key(&other), key);
}

#[test]
fn reports_pool_complete_batches_only_at_matching_measurements() {
    let (_, _, root, _) = one_task_cfg("report-pools", 1);
    for (build, grader) in [("a", 1), ("b", 1), ("c", 2)] {
        let dir = root.join(format!("bench-{build}"));
        fs::create_dir(&dir).unwrap();
        let doc = json!({"agent":"fixture","model":"fixture","suite":"core","version":2,
            "timestamp":1,"trials":1,"suite_hash":"h","harness":{"aeon":build,"grader_version":grader},
            "attempts":[{"task":"one","trial":1,"pass":true}]});
        fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    }
    let report = report::read(&root, 2).unwrap();
    assert_eq!(report.as_array().unwrap().len(), 2);
    let pooled = report
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["measurement"]["grader_version"] == 1)
        .unwrap();
    assert_eq!(pooled["all"]["n"], 2);
}

// Each file in the embedded suite has one unified hunk, including its context.
fn review_changes(diff: &str) -> Vec<(&str, usize)> {
    let mut changes = Vec::new();
    let mut lines = diff.lines().peekable();
    while let Some(old) = lines.next() {
        let file = lines.next().unwrap().strip_prefix("+++ b/").unwrap();
        assert_eq!(old.strip_prefix("--- a/"), Some(file));
        let mut header = lines.next().unwrap().split_whitespace();
        assert_eq!(header.next(), Some("@@"));
        let range = |s: &str, sign: char| {
            let (start, len) = s.strip_prefix(sign).unwrap().split_once(',').unwrap();
            (
                start.parse::<usize>().unwrap(),
                len.parse::<usize>().unwrap(),
            )
        };
        let (_, before) = range(header.next().unwrap(), '-');
        let (start, after) = range(header.next().unwrap(), '+');
        assert_eq!(header.next(), Some("@@"));
        let (mut old_lines, mut new_lines) = (0, 0);
        let count = changes.len();
        while let Some(line) = lines.next_if(|l| !l.starts_with("--- a/")) {
            match line.as_bytes()[0] {
                b'+' if !line[1..].trim().is_empty() => changes.push((file, start + new_lines)),
                b'+' | b'-' | b' ' => (),
                _ => panic!("invalid diff line in {file}"),
            }
            old_lines += usize::from(!line.starts_with('+'));
            new_lines += usize::from(!line.starts_with('-'));
        }
        assert_eq!((old_lines, new_lines), (before, after), "{file}");
        assert!(changes.len() > count, "{file}");
    }
    changes
}

#[test]
fn reviewer_suite_grades_references_blanks_and_false_findings() {
    let suite = suite("role-reviewer").unwrap();
    assert_eq!(suite_role(&suite).unwrap(), "reviewer");
    for task in suite["tasks"].as_array().unwrap() {
        let id = &task["id"];
        let prompt = reviewer::prompt("reviewer", task).unwrap();
        let diff = task["diff"].as_str().unwrap();
        assert!(prompt.contains(diff), "{id}");
        let mut public = task.clone();
        public.as_object_mut().unwrap().remove("defects");
        assert_eq!(
            prompt,
            reviewer::prompt("reviewer", &public).unwrap(),
            "{id}"
        );
        let passes = |text: &str| reviewer::passes(&reviewer::grade(task, text).unwrap());
        let mut answer = task["defects"].as_array().unwrap().clone();
        let changes = review_changes(diff);
        for defect in &answer {
            let file = defect["file"].as_str().unwrap();
            let line = defect["line"].as_u64().unwrap() as usize;
            assert!(changes.contains(&(file, line)), "{id}: {defect}");
            assert!(prompt.contains(defect["kind"].as_str().unwrap()), "{id}");
        }
        assert!(passes(&task["defects"].to_string()), "{id}");
        assert!(!passes(""), "{id}");
        assert_eq!(passes("[]"), answer.is_empty(), "{id}");

        if let Some(first) = answer.first_mut() {
            let file = first["file"].as_str().unwrap();
            if let Some(&(other, _)) = changes.iter().find(|(path, _)| *path != file) {
                let mut misplaced = task["defects"].clone();
                misplaced[0]["file"] = json!(other);
                assert!(!passes(&misplaced.to_string()), "{id}");
            }
            let kind = first["kind"].as_str().unwrap();
            first["kind"] = json!(if kind == "logic" { "bounds" } else { "logic" });
        } else {
            // A spurious finding on the first actual change in a clean diff.
            let (file, line) = changes[0];
            answer.push(json!({"file":file, "line":line, "kind":"logic"}));
        }
        let wrong = reviewer::grade(task, &Value::Array(answer).to_string()).unwrap();
        assert_eq!(wrong["invalid"], 0, "{id}");
        assert!(!reviewer::passes(&wrong), "{id}");
    }
    let result = verify(&suite, Path::new("."), |_, _| panic!("no commands")).unwrap();
    assert_eq!(result["role"], "reviewer");
    assert_eq!(result["ok"], true);
}

#[test]
fn docs_suite_shows_numbered_pages_and_checks_but_hides_planted_findings() {
    let suite = suite("role-docs").unwrap();
    assert_eq!(suite_role(&suite).unwrap(), "ui-docs");
    let tasks = suite["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 100);
    let mut ids = std::collections::BTreeSet::new();
    let mut kinds = std::collections::BTreeSet::new();
    let mut languages = std::collections::BTreeSet::new();
    for task in tasks {
        let id = &task["id"];
        assert!(ids.insert(task["id"].as_str().unwrap()));
        languages.insert(task["language"].as_str().unwrap());
        let prompt = attempt_prompt(task, reviewer::FILE, None, Path::new(".")).unwrap();
        let mut public = task.clone();
        for field in ["answer", "defects", "wrong"] {
            public.as_object_mut().unwrap().remove(field);
        }
        assert_eq!(
            prompt,
            reviewer::prompt("ui-docs", &public).unwrap(),
            "{id}"
        );
        assert_eq!(reviewer::schema(task), reviewer::schema(&public));
        assert!(prompt.contains("findings.json"));
        for (name, source) in task["sources"].as_object().into_iter().flatten() {
            assert!(prompt.contains(name));
            for (i, line) in source.as_str().unwrap().lines().enumerate() {
                assert!(prompt.contains(&format!("{} | {line}\n", i + 1)));
            }
        }
        let passes = |text: &str| reviewer::passes(&reviewer::grade(task, text).unwrap());
        assert!(!passes(""), "{id}");
        if task["outputs"].is_array() {
            check_page_submissions(task);
            continue;
        }
        let file = task["file"].as_str().unwrap();
        let page = task["page"].as_str().unwrap();
        let checks = task["checklist"].as_array().unwrap();
        let defects = task["defects"].as_array().unwrap();
        assert!(!checks.is_empty());
        assert!(passes(&task["defects"].to_string()), "{id}");
        assert_eq!(passes("[]"), defects.is_empty(), "{id}");
        let mut wrong = defects.clone();
        if let Some(first) = wrong.first_mut() {
            let other = checks
                .iter()
                .filter_map(|c| c.as_str()?.split_once(':'))
                .find(|(key, _)| first["kind"] != *key)
                .unwrap();
            first["kind"] = json!(other.0);
        } else {
            wrong.push(task["wrong"].clone());
        }
        let score = reviewer::grade(task, &json!(wrong).to_string()).unwrap();
        assert_eq!(score["invalid"], 0, "{id}");
        assert!(!reviewer::passes(&score), "{id}");
        assert!(prompt.contains(file));
        assert!(!prompt.contains("defects") && !prompt.contains("\"line\":"));
        for (i, line) in page.lines().enumerate() {
            assert!(prompt.contains(&format!("{} | {line}\n", i + 1)));
        }
        for check in checks {
            assert!(prompt.contains(check.as_str().unwrap()));
        }
        for (i, defect) in defects.iter().enumerate() {
            let path = defect["file"].as_str().unwrap();
            let page = if path == file {
                page
            } else {
                task["sources"][path].as_str().unwrap()
            };
            let line = defect["line"].as_u64().unwrap() as usize;
            let source = page.lines().nth(line - 1).unwrap();
            let kind = defect["kind"].as_str().unwrap();
            kinds.insert(kind);
            assert!(
                checks
                    .iter()
                    .any(|c| c.as_str().unwrap().starts_with(&format!("{kind}:")))
            );
            match kind {
                "missing_section" => assert!(source.starts_with("## ") || source.starts_with("<h")),
                "broken_link" => assert!(
                    source.contains("](") || source.contains("][") || source.contains("href=")
                ),
                "accessibility_label" => assert!(
                    source.contains("label")
                        || source.contains("alt=")
                        || source.contains("![")
                        || source.contains("lang=")
                        || source.contains("aria-")
                        || source.contains("tabindex=")
                        || source.contains("<track ")
                        || source.contains("headers=")
                ),
                "wrong_value" | "inconsistent_label" => assert!(!source.is_empty()),
                _ => panic!("unknown kind {kind}"),
            }
            let mut missing = defects.clone();
            missing.remove(i);
            let score = reviewer::grade(task, &json!(missing).to_string()).unwrap();
            assert!(!reviewer::passes(&score));
            assert_eq!(score["matched"], defects.len() - 1);
        }
    }
    assert_eq!(kinds.len(), 5);
    assert_eq!(
        languages.into_iter().collect::<Vec<_>>(),
        ["html", "markdown"]
    );
    let result = verify(&suite, Path::new("."), |_, _| panic!("no commands")).unwrap();
    assert_eq!(result["role"], "ui-docs");
    assert_eq!(result["ok"], true);
}

fn check_page_submissions(task: &Value) {
    let id = &task["id"];
    let passes = |v: &Value| reviewer::passes(&reviewer::grade(task, &v.to_string()).unwrap());
    let answer = &task["answer"];
    assert!(passes(answer), "{id}");
    assert!(!passes(&json!({})) && !passes(&json!([])), "{id}");
    let outputs = task["outputs"].as_array().unwrap();
    assert_eq!(answer.as_object().unwrap().len(), outputs.len());
    assert!(reviewer::schema(task).contains("dict"));
    let mut crlf = answer.clone();
    for name in outputs {
        let name = name.as_str().unwrap();
        let page = answer[name].as_str().unwrap();
        crlf[name] = json!(page.replace('\n', "\r\n"));
        let mut missing = answer.clone();
        missing.as_object_mut().unwrap().remove(name);
        assert!(!passes(&missing), "{id} missing {name}");
        if task["skill"] == "repair" {
            missing[name] = task["sources"][name].clone();
            assert!(!passes(&missing), "{id} unchanged {name}");
        }
    }
    assert!(passes(&crlf), "{id}");
    // A valid submission with one realistic content error, not a schema failure.
    let [name, from, to]: [String; 3] = serde_json::from_value(task["wrong"].clone()).unwrap();
    let mut wrong = answer.clone();
    wrong[&name] = json!(answer[&name].as_str().unwrap().replacen(&from, &to, 1));
    let score = reviewer::grade(task, &wrong.to_string()).unwrap();
    assert_eq!(score["invalid"], 0, "{id}");
    assert_eq!(score["matched"], outputs.len() - 1, "{id}");
    assert!(!reviewer::passes(&score), "{id}");
}

#[test]
fn docs_batch_scores_findings_and_preserves_metrics_in_reports_and_tune() {
    use crate::prompt::{ab, tune};
    let (mut cfg, _, root, now) = one_task_cfg("docs-results", 1);
    cfg.program = Some("fake".into());
    let mut suite = suite("role-docs").unwrap();
    suite["tasks"].as_array_mut().unwrap().truncate(2);
    suite["tasks"][0].as_object_mut().unwrap().remove("role");
    let agent = |req: RunRequest, work: &Path| {
        assert_eq!(req.limits.role, "review");
        assert_eq!(fs::read_dir(work)?.count(), 1);
        assert_eq!(bounded(&work.join("findings.json"))?, "");
        let prompt = req.args[0].to_string_lossy();
        let findings = match req.task.as_str() {
            "archive-export" => {
                assert!(prompt.contains("5 | ## Download"));
                assert!(prompt.contains("A Verify section must follow Download."));
                json!([{"file":"archive-export.md","line":5,"kind":"missing_section"}])
            }
            "queue-panel" => {
                assert!(prompt.contains("5 | <p>Up to 8 jobs run at once."));
                json!([
                    {"file":"queue-panel.html","line":8,"kind":"wrong_value"},
                    {"file":"queue-panel.html","line":8,"kind":"wrong_value"},
                    {"file":"queue-panel.html","line":11,"kind":"broken_link"}
                ])
            }
            _ => unreachable!(),
        };
        fs::write(work.join("findings.json"), findings.to_string())?;
        Ok(outcome())
    };
    let result = batch(&cfg, &suite, now, agent, |_, _, _| panic!("coder grader")).unwrap();
    assert_eq!(result["role"], "ui-docs");
    assert_eq!(result["attempts"][0]["pass"], true);
    assert_eq!(result["attempts"][1]["pass"], false);
    assert_eq!(result["attempts"][1]["review"]["recall"], 0.5);
    assert_eq!(
        result["review"],
        json!({
            "matched":2,"planted":3,"false_alarms":2,"invalid":0,"recall":2./3.,"precision":0.5
        })
    );
    let report = report::read(&root, now.as_secs()).unwrap();
    assert_eq!(report[0]["role"], "ui-docs");
    for key in ["recall", "precision", "false_alarms"] {
        assert_eq!(
            report[0]["all"][key]["median"].as_f64(),
            result["review"][key].as_f64()
        );
    }
    let state_root = root.join("state");
    fs::create_dir(&state_root).unwrap();
    assert_eq!(
        tune::import_results(&state_root, &root).unwrap()["attempts_added"],
        2
    );
    let t = &ab::load_state(&state_root).unwrap()["agents"]["Grok"]["tune"];
    assert_eq!(t["role"], "ui-docs");
    assert_eq!(t["results"][0]["review"], result["review"]);
    assert!(t["tier"].is_null());
}

#[test]
fn reviewer_pairs_once_within_three_lines_in_either_direction() {
    let finding = |line| json!({"file":"main.rs","line":line,"kind":"logic"});
    let task = json!({"defects":[finding(10),finding(14)]});
    let score = |items: Value| reviewer::grade(&task, &items.to_string()).unwrap();
    // Overlapping windows: taking 11 for line 10 first would lose the match at 7.
    assert!(reviewer::passes(&score(json!([finding(11), finding(7)]))));
    assert!(reviewer::passes(&score(json!([finding(7), finding(17)]))));
    let repeated = score(json!([finding(12), finding(12)]));
    assert_eq!(repeated["false_alarms"], 1);
    assert_eq!(repeated["matched"], 1);
    let misses = score(json!([finding(6),finding(18),
        {"file":"other.rs","kind":"logic","line":10},
        {"file":"main.rs","kind":"bounds","line":14}]));
    assert_eq!(misses["matched"], 0);
    assert_eq!(misses["false_alarms"], 4);
    let duplicate = score(json!([finding(10), finding(10), finding(80)]));
    assert_eq!(duplicate["matched"], 1);
    assert_eq!(duplicate["false_alarms"], 2);
    assert_eq!(duplicate["recall"], 0.5);
    assert_eq!(duplicate["precision"], 1.0 / 3.0);
    assert!(!reviewer::passes(&duplicate));
    assert_eq!(score(json!([]))["recall"], 0.0);
}

#[test]
fn clean_review_requires_an_explicit_empty_list() {
    let task = json!({"defects":[]});
    let score = reviewer::grade(&task, "[]").unwrap();
    assert!(reviewer::passes(&score));
    assert_eq!(score["precision"], 1.0);
    assert_eq!(score["recall"], 1.0);
    for bad in [
        "",
        "none",
        "{}",
        "[{}]",
        r#"[["file.rs","logic",1]]"#,
        r#"[{"file":"x","line":0,"kind":"logic"}]"#,
    ] {
        let score = reviewer::grade(&task, bad).unwrap();
        assert!(!reviewer::passes(&score));
        assert_eq!(score["invalid"], 1);
    }
}

#[test]
fn review_batch_grades_json_and_carries_evidence_into_tune_without_placement() {
    use crate::prompt::{ab, tune};
    let (mut cfg, _, root, now) = one_task_cfg("review-results", 1);
    cfg.model = "gpt-4.1".into();
    cfg.program = Some("fake".into());
    let mut suite = suite("role-reviewer").unwrap();
    suite["tasks"].as_array_mut().unwrap().truncate(4);
    suite["tasks"][0].as_object_mut().unwrap().remove("role");
    let agent = |req: RunRequest, work: &Path| {
        assert_eq!(req.limits.role, "review");
        assert_eq!(fs::read_dir(work)?.count(), 1);
        assert_eq!(fs::read_to_string(work.join("findings.json"))?, "");
        let prompt = req.args[0].to_string_lossy();
        assert!(prompt.contains("findings.json") && prompt.contains("@@ -"));
        assert!(!prompt.contains("defects\":") && !prompt.contains("\"line\":"));
        let response = match req.task.as_str() {
            "expiry" => r#"[{"file":"cache.py","line":42,"kind":"logic"}]"#,
            "preview" => "[]",
            "badges" => "invalid",
            "labels" => r#"[{"file":"labels.py","line":55,"kind":"security"}]"#,
            _ => unreachable!(),
        };
        fs::write(work.join("findings.json"), response)?;
        Ok(outcome())
    };
    let result = batch(&cfg, &suite, now, agent, |_, _, _| panic!("coder grader")).unwrap();
    assert_eq!(result["role"], "reviewer");
    let attempts = result["attempts"].as_array().unwrap();
    assert!(
        attempts
            .iter()
            .all(|a| a["role"] == "reviewer" && a["harness"].is_null())
    );
    assert_eq!(
        attempts
            .iter()
            .map(|a| a["pass"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [true, false, false, false]
    );
    assert_eq!(attempts[3]["review"]["false_alarms"], 1);
    assert_eq!(
        result["review"],
        json!({"matched":1,"planted":3,"false_alarms":1,"recall":1./3.,"precision":0.5,"invalid":1})
    );
    let report = report::read(&root, now.as_secs()).unwrap();
    assert_eq!(report[0]["role"], "reviewer");
    assert!(report[0]["calibration"].is_null());
    for key in ["recall", "precision", "false_alarms"] {
        assert_eq!(
            report[0]["all"][key]["median"].as_f64(),
            result["review"][key].as_f64()
        );
    }
    let state_root = root.join("state");
    fs::create_dir(&state_root).unwrap();
    assert_eq!(
        tune::import_results(&state_root, &root).unwrap()["attempts_added"],
        4
    );
    let t = &ab::load_state(&state_root).unwrap()["agents"]["Grok"]["tune"];
    assert_eq!(t["role"], "reviewer");
    assert!(t["tier"].is_null());
    assert_eq!(t["results"][0]["role"], "reviewer");
    assert_eq!(t["measurements"][0]["role"], "reviewer");
    assert_eq!(t["results"][0]["review"], result["review"]);
    assert_eq!(
        tune::summary(&state_root).unwrap()["rows"][0]["role"],
        "reviewer"
    );
    assert_eq!(
        tune::import_results(&state_root, &root).unwrap()["attempts_added"],
        0
    );
    ab::update_state(&state_root, |state| {
        state["agents"]["Grok"]["tune"] = json!({"model":"m","tier":"T2","status":"graduated"});
        Ok(())
    })
    .unwrap();
    tune::import_results(&state_root, &root).unwrap();
    let t = &ab::load_state(&state_root).unwrap()["agents"]["Grok"]["tune"];
    assert_eq!(t["role"], "coder");
    assert_eq!(t["tier"], "T2");
    assert_eq!(t["model"], "m");
    assert_eq!(t["measurements"][0]["summary"]["role"], "reviewer");
}

#[test]
fn partial_review_records_role_and_rejects_incompatible_resume() {
    let (mut cfg, _, _root, now) = one_task_cfg("review-timeout", 1);
    cfg.tuning = true;
    let mut suite = suite("role-reviewer").unwrap();
    let mut result = batch(
        &cfg,
        &suite,
        now,
        |_, _| Err(io::ErrorKind::TimedOut.into()),
        |_, _, _| unreachable!(),
    )
    .unwrap();
    assert_eq!(result["role"], "reviewer");
    assert_eq!(result["attempts"][0]["role"], "reviewer");
    assert!(result["review"].is_null());
    result["role"] = json!("coder");
    cfg.resume = Some(result);
    cfg.tuning = false;
    assert!(
        batch(
            &cfg,
            &suite,
            now + Duration::from_secs(1),
            |_, _| unreachable!(),
            |_, _, _| unreachable!()
        )
        .is_err()
    );
    suite["tasks"][0]["role"] = json!("coder");
    assert!(suite_role(&suite).is_err());
    assert!(role(&json!({"role":"unknown"})).is_err());
}

fn test_report(dir: &Path, first: &str, second: &str) -> io::Result<bool> {
    let failed = [first, second].iter().filter(|&&s| s == "FAILED").count();
    let passed = failed == 0;
    let status = if passed { "ok" } else { "FAILED" };
    fs::write(dir.join(GRADER_EXIT), if passed { "0" } else { "101" })?;
    fs::write(
        dir.join("stdout"),
        format!(
            "\nrunning 2 tests\ntest boundary ... {first}\ntest ordinary ... {second}\n\n\
         test result: {status}. {} passed; {failed} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
            2 - failed
        ),
    )?;
    Ok(passed)
}

#[test]
fn tester_legacy_rust_tasks_verify_with_single_mutations() {
    let mut suite = suite("role-tester").unwrap();
    let legacy = suite["tasks"].as_array_mut().unwrap();
    legacy.retain(|t| t["language"] == "rust");
    for task in legacy {
        task.as_object_mut().unwrap().remove("wrong");
    }
    assert_eq!(suite_role(&suite).unwrap(), "tester");
    let tasks = suite["tasks"].as_array().unwrap();
    assert!(tasks.len() >= 20);
    let mut ids = std::collections::BTreeSet::new();
    for task in tasks {
        let name = task["id"].as_str().unwrap();
        assert!(ids.insert(name));
        assert_eq!(task["role"], "tester");
        assert_eq!(task["language"], "rust");
        let good = task["correct"].as_str().unwrap();
        let bad = task["defect"].as_str().unwrap();
        let answer = task["answer"].as_str().unwrap();
        assert!(good.starts_with(&format!("pub fn {name}(")));
        assert_eq!(
            good.split_once('{').unwrap().0,
            bad.split_once('{').unwrap().0
        );
        assert_ne!(good, bad);
        assert!(answer.contains("#[test]") && answer.contains(&format!("{name}(")));
        let prompt = attempt_prompt(task, tester::FILE, None, Path::new(".")).unwrap();
        assert!(prompt.contains(good) && prompt.contains(task["task"].as_str().unwrap()));
        assert!(!prompt.contains(bad) && !prompt.contains(answer));
    }
    let (_, _, root, _) = one_task_cfg("tester-verify", 1);
    let mut compiled = 0;
    let mut runs = 0;
    let result = verify(&suite, &root, |cmd, dir| {
        if cmd.get_program() == "rustc" {
            let task = &tasks[compiled / 2];
            let side = if compiled % 2 == 0 {
                "correct"
            } else {
                "defect"
            };
            assert_eq!(task[side], bounded(&dir.join("solution.rs"))?);
            assert_eq!(task["answer"], bounded(&dir.join(tester::FILE))?);
            assert!(cmd.get_args().any(|a| a == "--test"));
            compiled += 1;
            return Ok(true);
        }
        runs += 1;
        test_report(dir, if compiled % 2 == 1 { "ok" } else { "FAILED" }, "ok")
    })
    .unwrap();
    assert_eq!(compiled, 2 * tasks.len());
    assert_eq!(runs, 6 * tasks.len());
    assert_eq!(result["ok"], true);
    assert_eq!(result["role"], "tester");
}

#[test]
fn tester_requires_stable_test_failures_and_two_successful_builds() {
    let (_, _, root, _) = one_task_cfg("tester-grades", 1);
    let task = &suite("role-tester").unwrap()["tasks"][0];
    let code = task["answer"].as_str().unwrap();
    let peeking =
        r#"#[test] fn peek() { assert!(include_str! ("solution.rs").contains("expected")); }"#;
    assert!(!grade(&root, task, peeking, |_, _| panic!("source comparison")).unwrap());
    // Each build is followed by three replays of the same binary. Even a
    // consistently red mutant is flaky if different tests fail on each run.
    for (steps, expected) in [
        ("build pass pass pass build fail fail fail", true),
        ("build pass pass pass build pass pass pass", false),
        ("build fail fail fail build fail fail fail", false),
        ("build pass pass fail build fail fail fail", false),
        ("build pass pass pass build fail fail pass", false),
        ("build pass pass pass build fail fail other_failure", false),
        ("compile_error", false),
        ("build pass pass pass compile_error", false),
        ("build pass pass pass build timeout", false),
        ("build pass pass pass build abort", false),
        ("build pass pass pass build signal", false),
        ("build empty", false),
    ] {
        let mut replay = steps.split_whitespace();
        let passed = grade(&root, task, code, |cmd, dir| {
            let step = replay.next().expect("unexpected extra command");
            assert_eq!(
                cmd.get_program() == "rustc",
                matches!(step, "build" | "compile_error")
            );
            match step {
                "build" => Ok(true),
                "compile_error" => Ok(false),
                "pass" => test_report(dir, "ok", "ok"),
                "fail" => test_report(dir, "FAILED", "ok"),
                "other_failure" => test_report(dir, "ok", "FAILED"),
                "timeout" => Err(io::ErrorKind::TimedOut.into()),
                "abort" => {
                    fs::write(dir.join(GRADER_EXIT), "101")?;
                    Ok(false)
                }
                "signal" => {
                    test_report(dir, "FAILED", "ok")?;
                    fs::write(dir.join(GRADER_EXIT), "signal")?;
                    Ok(false)
                }
                "empty" => {
                    fs::write(dir.join(GRADER_EXIT), "0")?;
                    fs::write(dir.join("stdout"), "test result: ok. 0 passed; 0 failed;")?;
                    Ok(true)
                }
                _ => unreachable!(),
            }
        })
        .unwrap();
        assert_eq!(passed, expected, "{steps}");
        if passed {
            assert_eq!(replay.next(), None);
        }
    }
}

#[test]
fn tester_batch_protects_the_function_and_imports_judged_failures() {
    use crate::prompt::{ab, tune};
    let (mut cfg, _, root, now) = one_task_cfg("tester-batch", 3);
    cfg.program = Some("fake".into());
    let mut suite = suite("role-tester").unwrap();
    suite["tasks"].as_array_mut().unwrap().truncate(1);
    let task = &mut suite["tasks"][0];
    task.as_object_mut().unwrap().remove("role");
    let correct = task["correct"].as_str().unwrap().to_owned();
    let defect = task["defect"].as_str().unwrap().to_owned();
    let answer = task["answer"].as_str().unwrap().to_owned();
    let mut trial = 0;
    let agent = |req: RunRequest, work: &Path| {
        trial += 1;
        assert_eq!(fs::read_dir(work)?.count(), 2);
        assert_eq!(bounded(&work.join(tester::FILE))?, tester::START);
        assert_eq!(bounded(&work.join("solution.rs"))?, correct);
        let prompt = req.args[0].to_string_lossy();
        assert!(prompt.contains(tester::FILE) && prompt.contains(&correct));
        assert!(!prompt.contains(&defect) && !prompt.contains(&answer));
        if trial == 3 {
            fs::write(work.join("solution.rs"), "edited")?;
        }
        fs::write(
            work.join(tester::FILE),
            if trial == 2 { "invalid" } else { &answer },
        )?;
        Ok(outcome())
    };
    let mut checked = 0;
    let result = batch(&cfg, &suite, now, agent, |logs, task, code| {
        checked += 1;
        assert_eq!(task["role"], "tester");
        let mut mutant = false;
        grade(logs, task, code, |cmd, dir| {
            if cmd.get_program() == "rustc" {
                assert_eq!(bounded(&dir.join(tester::FILE))?, code);
                mutant = bounded(&dir.join("solution.rs"))? == defect;
                return Ok(code == answer);
            }
            test_report(dir, if mutant { "FAILED" } else { "ok" }, "ok")
        })
    })
    .unwrap();
    assert_eq!(checked, 2);
    let attempts = result["attempts"].as_array().unwrap();
    assert!(
        attempts
            .iter()
            .all(|a| a["role"] == "tester" && a["harness"].is_null())
    );
    assert_eq!(attempts[0]["pass"], true);
    assert_eq!(attempts[1]["pass"], false);
    assert_eq!(attempts[2]["pass"], false);
    assert_eq!(attempts[2]["outside_scope"], true);
    let report = report::read(&root, now.as_secs()).unwrap();
    assert_eq!(report[0]["role"], "tester");
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    assert_eq!(
        tune::import_results(&state, &root).unwrap()["attempts_added"],
        3
    );
    let summary = &ab::load_state(&state).unwrap()["agents"]["Grok"]["tune"]["results"][0];
    assert_eq!(summary["role"], "tester");
    assert_eq!(summary["attempts_judged"], 3);
    assert_eq!(summary["attempts_passed"], 1);
}

#[test]
fn bench_run_needs_benchmark_mode() {
    let args = |raw: &str| {
        raw.split_whitespace()
            .map(OsString::from)
            .collect::<Vec<_>>()
    };
    // Without the mode a bench pass is refused before anything is parsed or run.
    for raw in [
        "run --agent x -- fake",
        "run --agent x --suite book-coder -- fake",
        "run --agent x --mode other -- fake",
        "run --agent x -- fake --mode benchmark",
    ] {
        let err = execute(args(raw)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{raw}");
        assert!(err.to_string().contains("--mode benchmark"), "{raw}");
    }
    // In benchmark mode the pair is taken off; the rest is parsed as before.
    assert_eq!(
        crate::bench::benchmark_mode(args("run --mode benchmark --agent x -- fake")).unwrap(),
        args("run --agent x -- fake")
    );
    let err = execute(args("run --mode benchmark --agent x --trials 0")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    // Reads are not bench passes and need no mode.
    assert_eq!(
        crate::bench::benchmark_mode(args("report --json")).unwrap(),
        args("report --json")
    );
}

#[test]
fn bench_commands_default_to_the_state_dir() {
    let state = crate::store::default_root();
    for (op, want) in [
        ("import", state.clone()),
        ("failures", state.clone()),
        ("run", crate::store::bench(&state)),
        ("report", crate::store::bench(&state)),
        ("schedule", crate::store::bench(&state)),
        ("difficulty", crate::store::bench(&state)),
    ] {
        assert_eq!(root_of(op, None), want, "{op}");
        assert_eq!(root_of(op, Some("mine".into())), Path::new("mine"), "{op}");
    }
}

/// Whether all of `text` matches `pattern`, for the parts of the syntax that
/// [`agy_settings`] uses: groups, `|`, classes, escapes and `? * +`.
fn matches(pattern: &str, text: &str) -> bool {
    type Rest<'a> = &'a dyn Fn(usize) -> bool;
    fn close(p: &[char], open: usize) -> usize {
        let (mut depth, mut i) = (0, open);
        loop {
            match p[i] {
                '\\' => i += 1,
                '[' => i += p[i..].iter().position(|c| *c == ']').unwrap(),
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return i;
            }
            i += 1;
        }
    }
    fn any(p: &[char], t: &[char], at: usize, rest: Rest) -> bool {
        let (mut start, mut i) = (0, 0);
        while i < p.len() {
            match p[i] {
                '\\' => i += 1,
                '[' => i += p[i..].iter().position(|c| *c == ']').unwrap(),
                '(' => i = close(p, i),
                '|' => {
                    if seq(&p[start..i], t, at, rest) {
                        return true;
                    }
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        seq(&p[start..], t, at, rest)
    }
    fn class(p: &[char], c: char) -> bool {
        let (not, p) = match p[0] {
            '^' => (true, &p[1..]),
            _ => (false, p),
        };
        let (mut i, mut hit) = (0, false);
        while i < p.len() {
            if p[i] == '\\' {
                i += 1;
                hit |= match p[i] {
                    'w' => c.is_ascii_alphanumeric() || c == '_',
                    'r' => c == '\r',
                    'n' => c == '\n',
                    other => c == other,
                };
            } else {
                hit |= c == p[i];
            }
            i += 1;
        }
        hit != not
    }
    fn seq(p: &[char], t: &[char], at: usize, rest: Rest) -> bool {
        if p.is_empty() {
            return rest(at);
        }
        let len = match p[0] {
            '\\' => 2,
            '[' => p.iter().position(|c| *c == ']').unwrap() + 1,
            '(' => close(p, 0) + 1,
            _ => 1,
        };
        let (atom, after) = p.split_at(len);
        let one = |at: usize, rest: Rest| match atom[0] {
            '(' => any(&atom[1..len - 1], t, at, rest),
            '[' => at < t.len() && class(&atom[1..len - 1], t[at]) && rest(at + 1),
            '\\' => t.get(at) == Some(&atom[1]) && rest(at + 1),
            c => t.get(at) == Some(&c) && rest(at + 1),
        };
        fn many(one: &dyn Fn(usize, Rest) -> bool, at: usize, rest: Rest) -> bool {
            one(at, &|next| next > at && many(one, next, rest)) || rest(at)
        }
        match after.first() {
            Some('?') => {
                let rest = |at| seq(&after[1..], t, at, rest);
                one(at, &rest) || rest(at)
            }
            Some('*') => many(&one, at, &|at| seq(&after[1..], t, at, rest)),
            Some('+') => one(at, &|at| {
                many(&one, at, &|at| seq(&after[1..], t, at, rest))
            }),
            _ => one(at, &|at| seq(after, t, at, rest)),
        }
    }
    let p: Vec<char> = pattern
        .strip_prefix('^')
        .unwrap()
        .strip_suffix('$')
        .unwrap()
        .chars()
        .collect();
    let t: Vec<char> = text.chars().collect();
    any(&p, &t, 0, &|at| at == t.len())
}

/// A plain `command(X)` rule matches only that exact text on Windows, so the
/// first `python test_solution.py` was refused and ended the attempt.
#[test]
fn agy_may_run_the_test_and_read_but_nothing_else() {
    let logs = Path::new("C:/pass (1)/logs");
    let l = Launch {
        file: "solution.py",
        logs,
        ..Launch::probe(Duration::from_secs(1))
    };
    let (_, args) = agent_launch("Gemini-AG", "g", &l).unwrap();
    let at = args.iter().position(|a| a == "--settings").unwrap();
    let settings: Value = serde_json::from_str(args[at + 1].to_str().unwrap()).unwrap();
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    assert_eq!(allow[1], "read_file(**)");
    assert_eq!(allow.len(), 2);
    let pattern = allow[0]
        .as_str()
        .unwrap()
        .strip_prefix("command(regex:")
        .unwrap()
        .strip_suffix(')')
        .unwrap();
    let test = test_command(&logs.join(test_script("solution.py").unwrap().0));
    let list = if cfg!(windows) {
        "Get-Content solution.py -Tail 5"
    } else {
        "cat -n solution.py"
    };
    for yes in [
        test.as_str(),
        list,
        "python test_solution.py",
        "python3 -m py_compile solution.py",
        "python test_solution.py; echo EXIT:$?",
    ] {
        assert!(matches(pattern, yes), "{yes}");
    }
    let again = format!("{test}; {test}");
    assert!(matches(pattern, &again));
    let beside = test.replace("test.", "other.");
    for no in [
        beside.as_str(),
        "",
        "rm -rf /",
        "pythonx a.py",
        "python a.py | sh",
        "python a.py > out",
        "python a.py & del x",
        "python a.py; Remove-Item x",
        "python a.py && curl x",
        "python $(whoami)",
        "python `whoami`",
        "python a.py\nrm x",
        "python { x }",
        "x python a.py",
        "bash -c ls",
        "python -c evil",
        "cargo clean",
        "cargo publish",
        "rustc test_solution.rs -o ../outside",
        "python test_solution.py; echo EXIT:$? > out",
        "python test_solution.py; echo EXIT:$(whoami)",
        "git push",
        "Invoke-WebRequest x",
    ] {
        assert!(!matches(pattern, no), "{no}");
    }
}

const REFUSED: &str = "jetski: no output produced \u{2014} a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied.";

#[test]
fn three_attempts_refused_in_a_row_end_the_pass_as_a_setup_problem() {
    let (mut cfg, suite, root, now) = one_task_cfg("refused", 5);
    cfg.tuning = true;
    let mut n = 0;
    let launch = |req: RunRequest, work: &Path| {
        n += 1;
        // A refusal ends a run before or after its first edit.
        if n == 2 {
            fs::write(work.join("solution.rs"), "half")?;
        }
        fs::write(
            req.log_dir.join("stderr.log"),
            format!("API_KEY=abc\n{REFUSED}\n"),
        )?;
        Ok(outcome())
    };
    let doc = batch(&cfg, &suite, now, launch, |_, _, _| Ok(false)).unwrap();
    assert_eq!(n, 3);
    let why = doc["error"].as_str().unwrap();
    assert!(
        why.starts_with("setup problem, 3 attempts in a row: jetski"),
        "{why}"
    );
    for a in doc["attempts"].as_array().unwrap() {
        assert_eq!(
            (&a["harness"], &a["cause"]),
            (&json!("permission"), &json!("permission"))
        );
        assert_eq!(a["cause_line"], REFUSED);
    }
    assert_eq!(
        crate::prompt::tune::pass_rate(&doc).1,
        0,
        "none counts against the model"
    );
    let failures = failures::read(&root, None, true).unwrap();
    assert_eq!(
        (&failures["attempts"], &failures["left_out"]["runs"]),
        (&json!(0), &json!(3))
    );
}

#[test]
fn a_refusal_prevents_grading_even_after_a_complete_edit() {
    let (cfg, suite, _root, now) = one_task_cfg("refused-pass", 1);
    let launch = |req: RunRequest, work: &Path| {
        fs::write(work.join("solution.rs"), "right")?;
        fs::write(req.log_dir.join("stderr.log"), REFUSED)?;
        Ok(outcome())
    };
    let doc = batch(&cfg, &suite, now, launch, |_, _, _| Ok(true)).unwrap();
    assert_eq!(doc["attempts"][0]["pass"], false);
    assert_eq!(doc["attempts"][0]["harness"], "permission");
}

#[test]
fn a_wrong_option_is_the_setups_fault_and_an_idle_model_its_own() {
    let model = "error: invalid model selection (--model \"g\" --effort \"high\"): --model g conflicts with --effort=high";
    let (mut cfg, suite, _root, now) = one_task_cfg("setup-cause", 3);
    cfg.tuning = true;
    let mut n = 0;
    let launch = |req: RunRequest, work: &Path| {
        n += 1;
        let mut out = outcome();
        match n {
            1 => {
                fs::write(req.log_dir.join("stderr.log"), model)?;
                out.exit_code = 1;
            }
            2 => fs::write(req.log_dir.join("stdout.log"), "I found nothing to do.")?,
            _ => fs::write(work.join("solution.rs"), "wrong")?,
        }
        Ok(out)
    };
    let doc = batch(&cfg, &suite, now, launch, |_, _, _| Ok(false)).unwrap();
    let of = |i: usize| {
        (
            doc["attempts"][i]["harness"].clone(),
            doc["attempts"][i]["cause"].clone(),
        )
    };
    assert_eq!(of(0), (json!("setup"), json!("setup")));
    assert_eq!(doc["attempts"][0]["cause_line"], model);
    assert_eq!(of(1), (Value::Null, json!("no change")));
    assert!(of(2).0.is_null());
}

#[test]
fn a_struck_attempt_of_a_resumed_pass_is_run_again() {
    let state = crate::scratch::test_dir("resume-struck");
    let dir = crate::store::bench(&state).join("bench-1-2");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(crate::store::ledger_dir(&state)).unwrap();
    let doc = json!({"agent":"Grok","attempts":[
        {"run_id":"a","task":"a","trial":1,"pass":true,"harness":null},
        {"run_id":"b","task":"b","trial":1,"pass":true,"harness":null}]});
    fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    let strike = json!({"event":"strike","run_id":"b","reason":"x"});
    fs::write(crate::store::records_file(&state), format!("{strike}\n")).unwrap();
    let doc = resumed(&crate::store::bench(&state), &dir).unwrap();
    assert!(doc["attempts"][0]["harness"].is_null());
    assert_eq!(doc["attempts"][1]["harness"], "struck");
}

#[test]
fn only_hidden_checks_judge_rust_answers() {
    let answers = [
        r##"fn fixed() { let _ = r#"} #[test] fn main() {}"#; }
        // #[test] and cfg(test)
        #[cfg(test)] mod tests { #[test] fn bad() { panic!("}"); } }"##,
        "fn wrong() {} #[test] fn fake() { /* } */ assert!(true); }",
        "#[cfg(test)] mod tests { include!(\"main.rs\"); }",
        "#[cfg(any(test, unix))] fn fixed() {}",
        "fn main() {}",
        "#[cfg(test)] mod tests { macro_rules! assert_eq { () => {} } } fn fixed() {}",
    ];
    let (cfg, suite, _root, now) = one_task_cfg("units", answers.len());
    let mut inputs = answers.into_iter();
    let mut graded = vec![];
    let doc = batch(
        &cfg,
        &suite,
        now,
        |_, work| {
            fs::write(work.join("solution.rs"), inputs.next().unwrap())?;
            Ok(outcome())
        },
        |_, _, code| {
            graded.push(code.to_owned());
            Ok(code.contains("fn fixed"))
        },
    )
    .unwrap();
    assert_eq!(graded.len(), 3);
    assert!(graded[0].contains("// #[test]") && graded[0].contains("fn main()"));
    assert!(!graded[0].contains("mod tests"));
    assert!(!graded[1].contains("fn fake"));
    assert!(!graded[2].contains("macro_rules"));
    let rows = doc["attempts"].as_array().unwrap();
    assert_eq!(
        rows.iter().map(|a| a["pass"] == true).collect::<Vec<_>>(),
        [true, false, false, false, false, true]
    );
}

#[test]
fn command_refusal_after_an_edit_is_lost_even_with_exit_zero() {
    let (cfg, suite, _root, now) = one_task_cfg("refused-edit", 1);
    let doc = batch(
        &cfg,
        &suite,
        now,
        |req, work| {
            let prompt = bounded(&req.log_dir.join("prompt.md"))?;
            assert!(prompt.contains("echo EXIT:$?") && prompt.contains("ends the run"));
            fs::write(work.join("solution.rs"), "fixed")?;
            fs::write(
                req.log_dir.join("stderr.log"),
                "Error: Bash command denied in non-interactive mode",
            )?;
            Ok(outcome())
        },
        |_, _, _| Ok(true),
    )
    .unwrap();
    assert_eq!(doc["attempts"][0]["harness"], "permission");
    let line = totals(&doc, Duration::ZERO);
    assert!(
        line.contains("0 failed") && line.contains("1 lost: refused command"),
        "{line}"
    );
}

#[test]
fn empty_answer_can_have_usage_and_visible_text_is_not_a_meter() {
    let (mut cfg, suite, _root, now) = one_task_cfg("meter", 2);
    cfg.price = Some((1., 10.));
    let mut first = true;
    let doc = batch(
        &cfg,
        &suite,
        now,
        |req, work| {
            if std::mem::take(&mut first) {
                fs::write(
                    work.join("usage.json"),
                    r#"{"tokens":2000,"output_tokens":1500}"#,
                )?;
            } else {
                fs::write(req.log_dir.join("stdout.log"), "short")?;
                fs::write(work.join("solution.rs"), "fixed")?;
            }
            Ok(outcome())
        },
        |_, _, _| Ok(false),
    )
    .unwrap();
    assert_eq!(doc["attempts"][0]["usd"], 0.0155);
    assert_eq!(doc["attempts"][1]["cost_status"], "cost not known");
    assert!(doc["attempts"][1]["usd"].is_null());
}

#[test]
fn one_calibration_trial_reaches_the_stop_file() {
    let root = crate::scratch::test_dir("one-trial");
    fs::write(root.join("STOP"), "").unwrap();
    for context in [false, true] {
        let mut args: Vec<OsString> =
            "run --mode benchmark --agent Codex --suite calibration-rust --trials 1 --answer-limit 8000 --root"
                .split_whitespace()
                .map(Into::into)
                .collect();
        args.push(root.as_os_str().into());
        if context {
            args.extend(["--context".into(), "compact=5000".into()]);
        }
        args.extend(["--".into(), "fixture".into()]);
        let e = execute(args).unwrap_err();
        assert!(e.to_string().contains("benchmark stopped"), "{e}");
    }
}

#[test]
fn missing_usage_reserves_the_whole_answer_limit() {
    let (mut cfg, suite, _root, now) = one_task_cfg("reserve", 4);
    cfg.price = Some((1., 20.));
    cfg.answer_limit = Some(10_000);
    cfg.max_usd = Some(0.4);
    cfg.tuning = true;
    let doc = batch(
        &cfg,
        &suite,
        now,
        |req, _| {
            fs::write(req.log_dir.join("stdout.log"), "short")?;
            Ok(outcome())
        },
        |_, _, _| Ok(false),
    )
    .unwrap();
    assert_eq!(doc["attempts"].as_array().unwrap().len(), 2);
    assert!(doc["reason"].as_str().unwrap().contains("spend cap"));
    assert!(doc["attempts"][0]["usd"].is_null());
}

#[test]
fn a_cap_without_a_known_reserve_stops_on_missing_usage() {
    for price in [None, Some((1., 2.))] {
        let (mut cfg, suite, _root, now) = one_task_cfg("unbounded", 2);
        cfg.max_usd = Some(1.);
        cfg.price = price;
        cfg.tuning = true;
        let doc = batch(&cfg, &suite, now, |_, _| Ok(outcome()), |_, _, _| Ok(false)).unwrap();
        assert_eq!(doc["attempts"].as_array().unwrap().len(), 1);
        assert!(doc["reason"].as_str().unwrap().contains("cost not known"));
    }
}

#[test]
fn a_step_past_its_limit_ends_with_its_children() {
    // The grandchild holds the pipe open for as long as it lives.
    let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    cmd.args(match cfg!(windows) {
        true => ["/C", "ping -n 30 127.0.0.1"],
        false => ["-c", "sleep 30; :"],
    });
    let (mut out, into) = io::pipe().unwrap();
    cmd.stdout(into);
    let dir = crate::scratch::test_dir("bench-limit");
    let start = Instant::now();
    let err = success_within(&mut cmd, &dir, Duration::from_millis(300)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    drop(cmd);
    out.read_to_end(&mut vec![]).unwrap();
    assert!(start.elapsed() < Duration::from_secs(15));
}

#[test]
fn a_request_to_end_reaches_the_step_and_the_next_attempt() {
    tree::STOP.set(true);
    let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    cmd.args(match cfg!(windows) {
        true => ["/C", "ping -n 30 127.0.0.1 >nul"],
        false => ["-c", "sleep 30; :"],
    });
    let dir = crate::scratch::test_dir("bench-stop");
    let err = success_within(&mut cmd, &dir, Duration::from_secs(10)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    let (cfg, suite, _root, now) = one_task_cfg("stop-before", 3);
    let launch = |_: RunRequest, _: &Path| panic!("started after the stop");
    let err = batch(&cfg, &suite, now, launch, |_, _, _| Ok(true)).unwrap_err();
    assert_eq!(err.to_string(), "benchmark stopped");
    tree::STOP.set(false);
}

#[test]
fn only_a_whole_name_of_the_graders_file_is_test_specific() {
    for good in [
        "return domain.count(\".\")",
        "domain.copy()\nremain.clear()",
        "main.copy()",
        "app_main.go",
    ] {
        assert!(!test_specific(good), "{good}");
    }
    for bad in [
        "open('main.py')",
        "main.c",
        "if (process . argv)",
        "x = \"./main.sh\"",
    ] {
        assert!(test_specific(bad), "{bad}");
    }
}

#[test]
fn bash_is_found_beside_git_and_the_usual_place_comes_first() {
    let dir = crate::scratch::test_dir("bench-bash");
    let home = dir.join("Git");
    for file in ["cmd/git.exe", "bin/bash.exe", "usual.exe"] {
        fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
        fs::write(home.join(file), "").unwrap();
    }
    let path = std::env::join_paths([dir.join("empty"), home.join("cmd")]).unwrap();
    let usual = home.join("usual.exe").to_str().unwrap().to_owned();
    assert_eq!(find_bash(&usual, &path), usual);
    let gone = home.join("gone.exe").to_str().unwrap().to_owned();
    // A bash that does not come with Git may be another system's.
    fs::remove_file(home.join("cmd/git.exe")).unwrap();
    assert_eq!(find_bash(&gone, &path), gone);
    fs::write(home.join("cmd/git.exe"), "").unwrap();
    let found: PathBuf = home.join("bin").join("bash.exe").components().collect();
    assert_eq!(find_bash(&gone, &path), found.to_str().unwrap());
    assert_eq!(find_bash(&gone, OsStr::new("")), gone);
}

#[test]
fn a_mistake_in_the_arguments_is_named() {
    for (args, said) in [
        (
            "run --agent A --trails 3",
            "bench run has no option --trails",
        ),
        ("run --agent A --trials 0", "--trials 0: must be 1 to 10"),
        ("run --agent A --trials", "--trials needs a value"),
        ("run --agent A --agent B", "--agent is given twice"),
        ("run", "bench run needs --agent"),
        ("run --agent A --suite nope", "there is no suite nope"),
        ("run --agent A --effort low", "--effort: A takes none"),
        (
            "run --agent A --template T9-v1",
            "there is no such template",
        ),
        ("report", "bench report needs --json"),
        ("report extra --json", "unexpected argument extra"),
        ("verify", "bench verify needs --suite"),
        ("repot", "unknown bench action \"repot\""),
        ("import", "bench import needs DIR"),
    ] {
        let args = args.split(' ').map(OsString::from).collect();
        let err = execute_inner(args, false, None).unwrap_err().to_string();
        assert!(err.contains(said), "{err}");
    }
}

#[test]
fn a_damaged_result_is_named_and_leaves_the_other_ratings() {
    let state = crate::bounded::scratch("bench-damaged");
    let root = crate::store::bench(&state);
    let good = json!({"suite":"core","suite_hash":"h","version":1,"agent":"Grok","model":"m",
        "timestamp":100,"trials":1,"attempts":[{"task":"a","trial":1,"pass":true,"run_id":"r",
        "role":"coder","harness":null}]});
    for (name, text) in [("bench-1-1", good.to_string()), ("bench-2-1", "{".into())] {
        fs::create_dir_all(root.join(name)).unwrap();
        fs::write(root.join(name).join("result.json"), text).unwrap();
    }
    for e in [
        report::read(&root, 200).unwrap_err(),
        failures::read(&state, None, true).unwrap_err(),
    ] {
        assert!(e.to_string().contains("bench-2-1"), "{e}");
    }
    let doc = rating::read(&state, 200, None, None, false).unwrap();
    assert_eq!(doc["ratings"][0]["test"]["tasks"], 1);
    let unread = doc["unread"][0].as_str().unwrap();
    assert!(unread.contains("bench-2-1"), "{unread}");
    assert!(rating::text(&doc).contains("Left out, cannot be read: "));
}

#[test]
fn a_stop_while_grading_ends_the_pass_and_leaves_the_attempt_to_a_resume() {
    let (mut cfg, suite, root, now) = one_task_cfg("stop-grading", 3);
    cfg.tuning = true;
    let mut launched = 0;
    let doc = batch(
        &cfg,
        &suite,
        now,
        |_, work| {
            launched += 1;
            fs::write(work.join("solution.rs"), "fixed")?;
            Ok(outcome())
        },
        |_, _, _| Err(io::ErrorKind::Interrupted.into()),
    )
    .unwrap();
    assert_eq!(launched, 1);
    assert_eq!(doc["error"], "benchmark stopped");
    assert_eq!(doc["attempts"], json!([]));
    drop(root);
}

#[test]
fn extra_names_must_be_plain_and_match_the_task_language() {
    let python = json!({"language": "python"});
    for name in [
        "solution.py",
        ".py",
        "../x.py",
        "sub/x.py",
        r"sub\x.py",
        "a..b.py",
        "a-b.py",
        "x.rs",
    ] {
        assert!(!is_plain_name(&python, name), "{name}");
    }
    let rust = json!({"language": "rust"});
    for name in ["solution.rs", ".rs"] {
        assert!(!is_plain_name(&rust, name), "{name}");
    }
    for (language, name) in [
        ("python", "helper_2.py"),
        ("rust", "helper.rs"),
        ("shell", "helper.sh"),
        ("js", "helper.mjs"),
        ("go", "helper.go"),
        ("c", "helper.c"),
    ] {
        assert!(
            is_plain_name(&json!({"language": language}), name),
            "{name}"
        );
    }
}

#[test]
fn verify_extra_file_cannot_replace_solution() {
    let dir = crate::scratch::test_dir("verify-name");
    let suite = json!({"tasks": [{
        "id": "double",
        "language": "python",
        "snapshot": "def double(x): return x\n",
        "answer": "def double(x): return x * 2\n",
        "files": {"solution.py": "def double(x): return 0\n"},
        "checks": ["assert double(3) == 6"],
        "example": "assert double(2) == 4"
    }]});
    let report = verify(&suite, &dir, |_, cwd| {
        let code = fs::read_to_string(cwd.join("solution.py"))?;
        assert_ne!(code, suite["tasks"][0]["files"]["solution.py"]);
        fs::write(cwd.join("passed"), "ok")?;
        Ok(code == suite["tasks"][0]["answer"])
    })
    .unwrap();
    assert_eq!(report["ok"], true, "{report}");
}

#[test]
fn verify_grades_two_file_python_task() {
    let dir = crate::scratch::test_dir("verify-python");
    let code = "from helper import double\n";
    let suite = json!({"tasks": [{
        "id": "double",
        "language": "python",
        "snapshot": code,
        "answer": code,
        "files": {"helper.py": "def double(x): return x\n"},
        "answer_files": {"helper.py": "def double(x): return x * 2\n"},
        "checks": ["assert double(3) == 6"],
        "example": "assert double(2) == 4"
    }]});
    let report = verify(&suite, &dir, success).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    let stderr = fs::read_to_string(dir.join("0-snapshot").join(GRADER_STDERR)).unwrap();
    assert!(stderr.contains("AssertionError"), "{stderr}");
}
