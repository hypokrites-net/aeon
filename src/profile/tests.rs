use super::*;

fn tmp() -> crate::scratch::Scratch {
    let d = crate::scratch::test_dir("profile");
    fs::create_dir_all(crate::store::ledger_dir(&d)).unwrap();
    d
}

/// A run: start, end, verdict and (when landed) an outcome.
fn run(id: &str, agent: &str, task: &str, landed: bool, extra: &str) -> String {
    // The task's title travels with the run; Aeon reads no brief file.
    let title = match task {
        "TR" => "Fix the Rust parser bug",
        "TC" => "SVG layout in CSS",
        _ => "",
    };
    let mut s = format!(
        "{{\"event\":\"start\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"m-{agent}\",\"task\":\"{task}\",\"role\":\"code\",\"branch\":\"x/{task}\",\"title\":\"{title}\"}}\n\
         {{\"event\":\"end\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"m-{agent}\",\"task\":\"{task}\",\"wall_s\":600,\"tokens\":{{\"out\":1000}}}}\n"
    );
    let result = if landed { "landed" } else { "failed" };
    s += &format!(
        "{{\"event\":\"outcome\",\"run_id\":\"{id}\",\"result\":\"{result}\",\"undo_survived\":0}}\n"
    );
    s += extra;
    s
}

fn fixture() -> crate::scratch::Scratch {
    let d = tmp();
    let mut l = String::new();
    for i in 0..6 {
        // A lands every Rust parser task, B lands one in six.
        l += &run(&format!("a{i}"), "A", "TR", true, "");
        let quiet = format!(
            "{{\"event\":\"note\",\"run_id\":\"b{i}\",\"reason\":\"quiet: no log growth\"}}\n"
        );
        l += &run(&format!("b{i}"), "B", "TR", i == 0, &quiet);
        l += &run(&format!("c{i}"), "A", "TC", i < 2, "");
    }
    // Unfinished run: no end event, never counted.
    l += "{\"event\":\"start\",\"run_id\":\"z\",\"agent\":\"A\",\"model\":\"m-A\",\"task\":\"TR\"}\n";
    l += "not json\n";
    fs::write(crate::store::ledger_dir(&d).join("day.jsonl"), l).unwrap();
    d
}

fn inputs(d: &Path) -> Inputs {
    Inputs {
        ledger: crate::store::ledger_dir(d),
        benchmarks: crate::store::benchmarks(d),
    }
}

#[test]
fn tagger_reads_brief_and_paths() {
    let t = tag_skills(
        "Refactor the HTML tokenizer; add tests",
        &["src/a.rs", "README.md"],
    );
    for k in [
        "refactor",
        "parsing",
        "ui-css",
        "test-writing",
        "lang:rust",
        "docs",
    ] {
        assert!(t.contains(k), "{k} missing from {t:?}");
    }
    assert!(!t.contains("bug-fix"));
    assert!(tag_skills("", &["x.py"]).contains("lang:python"));
}

#[test]
fn wilson_interval_brackets_rate() {
    let (lo, hi) = wilson(6, 6);
    assert!(lo > 0.5 && lo < 1.0 && (hi - 1.0).abs() < 1e-9);
    let (lo, hi) = wilson(1, 6);
    assert!(lo < 1.0 / 6.0 && hi > 1.0 / 6.0 && hi < 0.7);
}

#[test]
fn ledger_layer_scores_skills_and_ranks() {
    let d = fixture();
    let v = build(&inputs(&d), None).unwrap();
    let ps = v["profiles"].as_array().unwrap();
    assert_eq!(ps.len(), 2);
    let a = &ps[0]["work"];
    assert_eq!(ps[0]["agent"], "A");
    assert_eq!(a["overall"]["n"], 12);
    assert_eq!(a["overall"]["landed"], 8);
    assert_eq!(a["skills"]["parsing"]["landed"], 6);
    assert_eq!(a["skills"]["ui-css"]["score"], 0.333);
    assert!(a["strongest"].as_str().unwrap().contains("100%"));
    assert_eq!(a["weakest"], "user interfaces and CSS (33% landed)");
    assert_eq!(a["roles"]["coder"]["n"], 12);
    assert_eq!(a["minutes_per_landed"], 15.0);
    let b = &ps[1]["work"];
    assert_eq!(b["skills"]["bug-fix"]["landed"], 1);
    assert!(
        b["failure_modes"][0]
            .as_str()
            .unwrap()
            .starts_with("stalls")
    );
    assert_eq!(v["routing"]["approved"], false);
    assert_eq!(v["routing"]["prefer"]["parsing"][0], "A·m-A");
    assert_eq!(v["routing"]["prefer"]["parsing"][1], "B·m-B");
    assert_eq!(ps[0]["published"], json!({}));
}

#[test]
fn small_cells_say_too_few_runs() {
    let d = fixture();
    let mut l = fs::read_to_string(crate::store::ledger_dir(&d).join("day.jsonl")).unwrap();
    for i in 0..3 {
        l += &run(&format!("d{i}"), "C", "TR", true, "");
    }
    fs::write(crate::store::ledger_dir(&d).join("day.jsonl"), l).unwrap();
    let v = build(&inputs(&d), Some("c")).unwrap();
    let ps = v["profiles"].as_array().unwrap();
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0]["work"]["overall"]["note"], "too few runs");
    assert!(ps[0]["work"]["strongest"].is_null());
    let row = &v["brief"]["rows"][0];
    assert_eq!(row["cells"][0]["text"], "too few runs");
    assert!(v["routing"]["prefer"].as_object().unwrap().is_empty());
}

const TB_CSV: &str = "https://epoch.ai/data/benchmark_data.zip#terminalbench_external.csv";
const TB_JSON: &str =
    "https://raw.githubusercontent.com/laude-institute/terminal-bench/main/leaderboard.json";
const METR: &str = "https://epoch.ai/data/metr_time_horizons.csv";
fn coding() -> Value {
    json!({"m-a":{"terminal_bench":{"model":"m-a","agent":"X"},"metr":"m-a"}})
}
fn save(b: &Path, source: &str, date: &str, url: &str, body: &str) {
    fs::create_dir_all(b.join(source)).unwrap();
    let copy =
        json!({"source":source,"url":url,"fetched_at":format!("{date}T12:00:00Z"),"body":body});
    fs::write(
        b.join(source).join(format!("{date}.json")),
        copy.to_string(),
    )
    .unwrap();
}

#[test]
fn published_layer_matches_exact_ids_only() {
    let d = fixture();
    let b = crate::store::benchmarks(&d);
    for s in ["aider", "terminal_bench", "metr"] {
        fs::create_dir_all(b.join(s)).unwrap();
    }
    let aider = "- dirname: x\n  model: m-a\n  pass_rate_2: 61.5\n\n- dirname: y\n  model: m-a-pro\n  pass_rate_2: 90.0\n";
    fs::write(
        b.join("aider/2026-12-17.json"),
        json!({"body": aider}).to_string(),
    )
    .unwrap();
    let tb = "Model version,Agent,Accuracy mean\n,X,0.7\nm-a_unknown,X,0.5\nm-a-2,X,0.9\n";
    save(&b, "terminal_bench", "2026-12-17", TB_CSV, tb);
    let market = crate::store::market_data(&d).join("2026-12-17");
    fs::create_dir_all(&market).unwrap();
    fs::write(market.join("coding.json"), coding().to_string()).unwrap();
    let v = build(&inputs(&d), Some("A")).unwrap();
    let p = &v["profiles"][0]["published"];
    assert_eq!(p["aider_polyglot"]["results"]["overall"], 0.615);
    assert_eq!(p["terminal_bench"]["results"]["overall"], 0.5);
    assert_eq!(bare_model("openrouter/z-ai/glm-5.3:free"), "glm-5.3");
    assert_eq!(layer1(&b, "", &coding()), json!({}));
}

#[test]
fn published_categories_and_horizon_keep_independent_counts_and_dates() {
    let d = tmp();
    let b = crate::store::benchmarks(&d);
    assert_eq!(layer1(&b, "m-a", &coding()), json!({}));
    save(
        &b,
        "terminal_bench",
        "2026-12-15",
        TB_JSON,
        &json!([
            {"agent":"X","model":"m-a-pro","category":"other","accuracy":1,"n":30},
            {"agent":"X","model":"m-a","category":"shell","accuracy":50,"n":4},
            {"agent":"X","model":"m-a","category":"shell","accuracy":100,"n":6},
            {"agent":"X","model":"m-a","category":"network","accuracy":0,"n":3}
        ])
        .to_string(),
    );
    save(
        &b,
        "metr",
        "2026-12-17",
        METR,
        "Model version,Time Horizon (80%),n,Time horizon,Release date\nm-a-2,2,10,9,2025-01-01\nm-a_unknown,3,18,42.25,2025-02-01\n",
    );
    let p = layer1(&b, "openrouter/org/m-a:free", &coding());
    assert_eq!(
        p["terminal_bench"]["results"]["categories"],
        json!({
            "shell":{"score":0.8,"n":10,"as_of":"2026-12-15"},
            "network":{"score":0.0,"n":3,"as_of":"2026-12-15"}
        })
    );
    assert_eq!(
        p["metr_time_horizon_min"],
        json!({
            "results":{"overall":42.25},"n":18,"as_of":"2025-02-01"
        })
    );
    assert_eq!(layer1(&b, "m-a-1", &coding()), json!({}));
}

#[test]
fn published_csv_categories_and_zero_horizon() {
    let b = tmp();
    save(
        &b,
        "terminal_bench",
        "2026-12-16",
        TB_CSV,
        "Model version,Agent,Accuracy mean,Task category,n\nm-a,\"X, Y\",0.95,build,8\nm-a,X,0.25,\"build, test\",8\n",
    );
    save(
        &b,
        "metr",
        "2026-12-16",
        METR,
        "Model,Time horizon,Release date\nm-a,0,2025-01-01\n",
    );
    let p = layer1(&b, "m-a", &coding());
    assert_eq!(
        p["terminal_bench"]["results"]["categories"],
        json!({"build, test":{"score":0.25,"n":8,"as_of":"2026-12-16"}})
    );
    assert!(p.get("metr_time_horizon_min").is_none());
}

#[test]
fn published_pins_agent_and_reads_one_percent() {
    let b = tmp();
    let body = json!([
    {"model":"m-a","agent":"Other","accuracy":95},
    {"model":"m-a","agent":"X","accuracy":1},
    {"model":"m-a","agent":"X","accuracy":0.5}
    ])
    .to_string();
    save(&b, "terminal_bench", "2026-12-15", TB_JSON, &body);
    save(&b, "terminal_bench", "2026-12-16", "fixture", &body);
    save(
        &b,
        "terminal_bench",
        "2026-12-17",
        TB_CSV,
        "Model version,Agent,Accuracy mean\nm-a,X,0.8,extra",
    );
    let p = layer1(&b, "m-a", &coding());
    assert_eq!(p["terminal_bench"]["results"]["overall"], 0.01);
    assert_eq!(p["terminal_bench"]["as_of"], "2026-12-15");
    assert_eq!(layer1(&b, "m-a", &json!({})), json!({}));
}

#[test]
fn execute_writes_routing_and_brief() {
    let d = fixture();
    let (r, b) = (d.join("routing.json"), d.join("brief.json"));
    let out = execute(vec![
        "--json".into(),
        "--root".into(),
        d.clone().into(),
        "--routing".into(),
        r.clone().into(),
        "--brief".into(),
        b.clone().into(),
    ])
    .unwrap();
    assert!(out.contains("\"profiles\""));
    let rv: Value = serde_json::from_slice(&fs::read(r).unwrap()).unwrap();
    assert_eq!(rv["approved"], false);
    let bv: Value = serde_json::from_slice(&fs::read(b).unwrap()).unwrap();
    assert_eq!(bv["title"], "Profiles");
    assert!(execute(vec![]).is_err());
}

#[test]
fn ties_share_the_rank_and_small_cells_cannot_win() {
    let d = fixture();
    let mut ledger = String::new();
    for i in 0..4 {
        ledger += &run(&format!("tiny{i}"), "A", "docs", true, "");
    }
    fs::write(crate::store::ledger_dir(&d).join("tiny.jsonl"), ledger).unwrap();
    let v = build(&inputs(&d), None).unwrap();
    let work = &v["profiles"][0]["work"];
    assert_eq!(
        work["strongest"],
        "fixing bugs, Rust, parsing (100% landed)"
    );
    assert!(v["profiles"][1]["work"]["weakest"].is_null());
    assert!(v["routing"]["prefer"].get("docs").is_none());
}

#[test]
fn failure_counts_join_signatures_once_per_finished_run() {
    let d = tmp();
    fs::write(crate::store::ledger_dir(&d).join("day.jsonl"), r#"{"event":"end","run_id":"1","agent":"A","model":"m","reason":"stalled: hard cap reached","exit":5}
{"event":"note","run_id":"1","reason":"empty diff"}
{"event":"verdict","run_id":"1","reasons":["undo missed","reasoning loop"]}
{"event":"outcome","run_id":"1","undo_survived":2}
{"event":"end","run_id":"2","agent":"A","model":"m"}
{"event":"remedy","run_id":"2","signature":"RM1"}
{"event":"note","run_id":"2","remedy":"RM9"}
{"event":"end","run_id":"3","agent":"A","model":"m","reason":"install loopback","signature":"RM10"}
{"event":"note","run_id":"4","reason":"stall"}
{"event":"end","run_id":"5","agent":"A","model":"other","exit":5}
{"event":"outcome","run_id":"5","undo_survived":1}
"#).unwrap();
    let v = build(&inputs(&d), None).unwrap();
    let work = &v["profiles"][0]["work"];
    let other = &v["profiles"][1]["work"]["failure_counts"];
    assert_eq!(other["empty_diffs"], 1);
    assert_eq!(other["undo_misses"], 1);
    assert_eq!(
        work["failure_counts"],
        json!({"stalls":2,"loops":2,"empty_diffs":2,"undo_misses":1,"skipped_checks":1})
    );
    assert_eq!(
        work["failure_modes"],
        json!([
            "stalls with no progress (2 of 3 runs)",
            "loops in reasoning (2 of 3 runs)",
            "finishes with an empty diff (2 of 3 runs)"
        ])
    );
}

#[test]
fn config_routing_prefers_the_cheapest_configuration_that_meets_the_setpoint() {
    let mk = |agent: &str, effort: &str, n: u32, k: u32, usd: f64, layer: &str| -> Vec<Value> {
        (0..n)
            .map(|i| {
                serde_json::json!({"agent": agent, "model": "m", "effort": effort, "layer": layer,
                    "task_type": "rust/layout/small", "pass": i < k, "usd": usd, "minutes": 2.0,
                    "ts": "2026-12-18"})
            })
            .collect()
    };
    let mut o = mk("Codex", "high", 40, 38, 0.50, "calibration");
    o.extend(mk("Codex", "low", 40, 37, 0.10, "calibration"));
    o.extend(mk("Grok", "low", 40, 20, 0.01, "calibration"));
    o.extend(mk("Claude", "low", 3, 3, 0.001, "calibration"));
    let cells = config_profile(&o);
    let thin = cells
        .iter()
        .find(|c| c["config"] == "Claude|m|low|default")
        .unwrap();
    assert_eq!(thin["note"], "too few runs");
    assert!(thin["pass_rate"].is_null());
    let r = config_routing(&cells, 0.7);
    let order = &r["prefer"]["rust/layout/small"]["order"];
    assert_eq!(
        order,
        &serde_json::json!(["Codex|m|low|default", "Codex|m|high|default"])
    );
    assert_eq!(r["approved"], false);
    // Runs of unknown cost, as under a subscription, are ranked too: after the
    // known ones, the surest first, and real work still goes before a test.
    for (agent, k) in [("Fair", 36), ("Good", 40)] {
        let mut runs = mk(agent, "low", 40, k, 0.0, "real");
        runs.iter_mut().for_each(|o| o["usd"] = Value::Null);
        o.extend(runs);
    }
    let real = |o: &[Value]| {
        let r = config_routing(&config_profile(o), 0.7);
        r["prefer"]["rust/layout/small"].clone()
    };
    let (fair, good) = ("Fair|m|low|default", "Good|m|low|default");
    let want = serde_json::json!({"layer": "real", "order": [good, fair]});
    assert_eq!(real(&o), want);
    o.extend(mk("Paid", "low", 40, 35, 9.0, "real"));
    let want = serde_json::json!(["Paid|m|low|default", good, fair]);
    assert_eq!(real(&o)["order"], want);
}

#[test]
fn config_profiles_are_fed_from_the_ledger_and_calibration_results() {
    use serde_json::json;
    let mut events = vec![];
    for i in 0..6 {
        let id = format!("r{i}");
        events.push(
            json!({"event": "start", "run_id": id, "agent": "codex", "model": "m",
                           "effort": "low", "branch": "codex/T1-parser-fix", "ts": "2026-12-18"}),
        );
        events.push(
            json!({"event": "end", "run_id": id, "agent": "codex", "model": "m",
                           "effort": "low", "duration_s": 120.0, "usd": 0.2}),
        );
        events.push(json!({"event": "outcome", "run_id": id,
                           "result": if i < 5 { "landed" } else { "empty" }}));
    }
    let out = ledger_outcomes(&events);
    assert!(
        out.iter()
            .all(|o| o["layer"] == "real" && o["effort"] == "low")
    );
    assert!(out.iter().any(|o| o["task_type"] == "parsing"));
    let cells = config_profile(&out);
    let c = cells.iter().find(|c| c["task_type"] == "parsing").unwrap();
    assert_eq!(c["config"], "Codex|m|low|default");
    assert_eq!(c["n"], 6);
    assert_eq!(c["failures"]["empty"], 1);
    assert!((c["minutes_per_pass"].as_f64().unwrap() - 2.4).abs() < 1e-9);
    // Calibration results: a separate layer.
    let dir = crate::scratch::test_dir("cfgprof");
    std::fs::create_dir_all(dir.join("bench-1")).unwrap();
    std::fs::write(
        dir.join("bench-1/result.json"),
        json!({"agent": "Codex", "model": "m", "effort": "high", "timestamp": 5,
               "attempts": [{"task": "parse_duration", "language": "rust", "skill": "fix",
                             "pass": true, "harness": null, "usd": null, "wall_minutes": 1.0},
                            {"task": "x", "pass": false, "harness": "tui"}]})
        .to_string(),
    )
    .unwrap();
    let cal = calibration_judged(&dir, &Strikes::default()).0;
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        !cal.is_empty()
            && cal
                .iter()
                .all(|o| o["layer"] == "calibration" && o["effort"] == "high")
    );
    assert!(cal.iter().any(|o| o["task_type"] == "lang:rust"));
    assert!(
        cal.iter().all(|o| o["pass"] == true),
        "spoiled attempts are not outcomes: {cal:?}"
    );
}

#[test]
fn calibration_outcomes_skip_void_and_older_harnesses_and_count_each_attempt_once() {
    let dir = crate::scratch::test_dir("cfgfp");
    let write = |name: &str, doc: Value| {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("result.json"), doc.to_string()).unwrap();
    };
    let attempt = |id: &str, pass: bool| {
        json!({"task": "parse_duration", "language": "rust", "skill": "fix", "run_id": id,
               "pass": pass, "harness": null, "usd": 0.01, "wall_minutes": 1.0})
    };
    let doc = |ts: u64, fp: &str, attempts: Vec<Value>| {
        json!({"agent": "Ember-OR", "model": "m", "suite": "calibration-rust", "suite_hash": "h",
               "timestamp": ts, "harness": {"edit_format": fp}, "attempts": attempts})
    };
    // An older harness: not comparable with the newest.
    write(
        "old",
        doc(1, "whole", vec![attempt("o1", false), attempt("o2", false)]),
    );
    // The newest harness, plus its resumed copy repeating run n1.
    let mut earlier = doc(2, "diff", vec![attempt("n0", true), attempt("n1", true)]);
    earlier["harness"]["aeon"] = json!("0.1.0 old");
    write("new", earlier);
    write(
        "resumed",
        doc(3, "diff", vec![attempt("n1", true), attempt("n2", true)]),
    );
    // A void result on the newest harness never counts.
    let mut v = doc(4, "diff", vec![attempt("v1", false)]);
    v["void"] = json!("test command broken");
    write("void", v);
    let cal = calibration_judged(&dir, &Strikes::default()).0;
    std::fs::remove_dir_all(&dir).unwrap();
    let first = cal[0]["task_type"].clone();
    let one: Vec<_> = cal.iter().filter(|o| o["task_type"] == first).collect();
    assert_eq!(
        one.len(),
        3,
        "n0 from the earlier build, n1 once and n2: {cal:?}"
    );
    assert!(one.iter().all(|o| o["pass"] == true), "{cal:?}");
}

#[test]
fn costs_and_times_count_under_both_names_and_a_missing_one_is_no_zero() {
    let d = tmp();
    let write = |end: &dyn Fn(usize) -> Value| {
        let mut l = String::new();
        for i in 0..6 {
            let mut e = json!({"event":"end","run_id":format!("r{i}"),"agent":"A","model":"m",
                "branch":"parser"});
            e.as_object_mut()
                .unwrap()
                .extend(end(i).as_object().unwrap().clone());
            l += &format!(
                "{e}\n{}\n",
                json!({"event":"outcome","run_id":e["run_id"],"result":"landed"})
            );
        }
        fs::write(crate::store::ledger_dir(&d).join("day.jsonl"), l).unwrap();
        build(&inputs(&d), None).unwrap()
    };
    let cell = |v: &Value| v["configs"][0].clone();
    let v = write(&|i| match i % 2 {
        0 => json!({"cost_usd":0.5,"duration_s":120}),
        _ => json!({"usd":0.5,"wall_s":120}),
    });
    assert_eq!(cell(&v)["cost_per_pass"], 0.5);
    assert_eq!(cell(&v)["minutes_per_pass"], 2.0);
    assert_eq!(v["profiles"][0]["work"]["minutes_per_landed"], 2.0);
    assert_eq!(v["config_routing"]["prefer"]["parsing"]["layer"], "real");
    // One run without them: its cost is not $0, its time not 0 minutes.
    let v = write(&|i| match i {
        0 => json!({"cost_usd":0,"usd_source":"unknown"}),
        _ => json!({"usd":0.5,"wall_s":120}),
    });
    assert!(cell(&v)["cost_per_pass"].is_null(), "{v}");
    assert_eq!(v["config_routing"]["prefer"]["parsing"]["layer"], "real");
    assert_eq!(cell(&v)["minutes_per_pass"], 2.0);
    assert_eq!(v["profiles"][0]["work"]["minutes_per_landed"], 2.0);
}

#[test]
fn a_packed_ledger_gives_the_same_profile() {
    let d = fixture();
    let dir = crate::store::ledger_dir(&d);
    let before = build(&inputs(&d), None).unwrap();
    fs::create_dir_all(dir.join("archive")).unwrap();
    let mut gz = flate2::GzBuilder::new()
        .filename("2026-01-02.jsonl")
        .write(Vec::new(), flate2::Compression::default());
    io::Write::write_all(&mut gz, &fs::read(dir.join("day.jsonl")).unwrap()).unwrap();
    let packed = gz.finish().unwrap();
    fs::write(dir.join("archive/2026-01.jsonl.gz"), packed).unwrap();
    fs::remove_file(dir.join("day.jsonl")).unwrap();
    assert_eq!(build(&inputs(&d), None).unwrap(), before);
}
