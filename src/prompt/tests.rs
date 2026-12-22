use super::tags::{Scope, Tags, infer};
use super::tiers::{Tier, measure, tier_of};
use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

fn tmp() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "aeon-prompt-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(crate::store::ledger_dir(&d)).unwrap();
    fs::create_dir_all(crate::store::tasks(&d)).unwrap();
    d
}

fn runs(agent: &str, landed: usize, empty: usize, total: usize) -> String {
    let mut s = String::new();
    for i in 0..total {
        let id = format!("{agent}{i}");
        let exit = if i < empty { 5 } else { 0 };
        let result = if i >= empty && i < empty + landed {
            "landed"
        } else {
            "failed"
        };
        s += &format!(
            "{{\"event\":\"start\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"m\",\"task\":\"T{i}\"}}\n\
             {{\"event\":\"end\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"m\",\"ts\":\"2026-12-{:02}T00:00:00Z\",\"exit\":{exit}}}\n\
             {{\"event\":\"outcome\",\"run_id\":\"{id}\",\"result\":\"{result}\"}}\n",
            1 + i % 28
        );
    }
    s
}

#[test]
fn unknown_tag_values_are_rejected() {
    let mut t = infer(&json!({}), "");
    assert!(t.set("kind", "rewrite").is_err());
    assert!(t.set("scope", "repo").is_err());
    assert!(t.set("context", "none").is_err());
    assert!(t.set("checkable", "vibes").is_err());
    assert!(t.set("colour", "red").is_err());
    for (f, v) in [
        ("kind", "port"),
        ("scope", "cross-repo"),
        ("context", "explore"),
        ("checkable", "review"),
    ] {
        t.set(f, v).unwrap();
    }
    assert_eq!(t.scope, Scope::CrossRepo);
    let bad = json!({"kind": "fix", "scope": "file", "context": "read", "checkable": "maybe"});
    assert!(Tags::from_json(&bad).is_err());
    let extra = json!({"kind": "fix", "scope": "file", "context": "read", "checkable": "review", "size": "xl"});
    assert!(Tags::from_json(&extra).is_err());
}

#[test]
fn inference_reads_files_and_words() {
    let t = infer(&json!({"files": ["a.rs", "b.rs"]}), "Fix the crash");
    assert_eq!(
        (t.kind.as_str(), t.scope, t.inferred),
        ("fix", Scope::Files, true)
    );
    let t = infer(
        &json!({"files": ["a.rs"]}),
        "Change the function parse; exact code below",
    );
    assert_eq!(
        (t.scope, t.context.as_str()),
        (Scope::Function, "self-contained")
    );
    let t = infer(&json!({"repo": "a,b"}), "Explore and refactor");
    assert_eq!(
        (t.kind.as_str(), t.scope, t.context.as_str()),
        ("refactor", Scope::CrossRepo, "explore")
    );
    let t = infer(&json!({"files": ["x"]}), "A failing test shows it");
    assert_eq!(t.checkable, "failing-test");
    assert_eq!(infer(&json!({}), "Port brief.py").kind, "port");
}

#[test]
fn tiers_follow_the_table_and_no_data_is_t3() {
    assert_eq!(measure(&[]).tier, Tier::T3);
    assert_eq!(measure(&[]).landed_rate, None);
    // Too few runs is T3 whatever the rate.
    assert_eq!(tier_of(4, 1.0, 0.0), Tier::T3);
    assert_eq!(tier_of(10, 0.8, 0.0), Tier::T1);
    assert_eq!(tier_of(10, 0.8, 0.2), Tier::T2);
    assert_eq!(tier_of(10, 0.5, 0.2), Tier::T2);
    assert_eq!(tier_of(10, 0.5, 0.3), Tier::T3);
    assert_eq!(tier_of(10, 0.3, 0.0), Tier::T3);
    // Only the newest WINDOW runs count.
    let mut r: Vec<(String, bool, bool)> =
        (0..20).map(|i| (format!("b{i:02}"), true, false)).collect();
    r.extend((0..20).map(|i| (format!("a{i:02}"), false, true)));
    let refs: Vec<(&str, bool, bool)> = r.iter().map(|(t, l, e)| (t.as_str(), *l, *e)).collect();
    let m = measure(&refs);
    assert_eq!((m.n, m.tier, m.empty_diff_rate), (20, Tier::T1, Some(0.0)));
}

#[test]
fn profile_json_carries_tier_from_ledger_only() {
    let d = tmp();
    let ledger = runs("Good", 9, 0, 10) + &runs("Empty", 3, 5, 10) + &runs("Few", 2, 0, 2);
    fs::write(crate::store::ledger_dir(&d).join("l.jsonl"), ledger).unwrap();
    let inp = crate::profile::Inputs {
        ledger: crate::store::ledger_dir(&d),
        benchmarks: crate::store::benchmarks(&d),
        bench: crate::store::bench(&d),
    };
    let v = crate::profile::build(&inp, None).unwrap();
    let get = |a: &str| {
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["agent"] == a)
            .unwrap()
            .clone()
    };
    let g = get("Good");
    assert_eq!(
        (
            g["tier"].as_str(),
            g["n"].as_u64(),
            g["landed_rate"].as_f64()
        ),
        (Some("T1"), Some(10), Some(0.9))
    );
    let e = get("Empty");
    assert_eq!(
        (e["tier"].as_str(), e["empty_diff_rate"].as_f64()),
        (Some("T3"), Some(0.5))
    );
    assert_eq!(get("Few")["tier"], "T3");
}

#[test]
fn tag_writes_validated_tags_and_list_marks_split_or_route_up() {
    let d = tmp();
    fs::write(
        crate::store::ledger_dir(&d).join("l.jsonl"),
        runs("Weak", 1, 6, 10) + &runs("Strong", 10, 0, 10),
    )
    .unwrap();
    let rows = json!([{"task": "T1", "brief_text": "Add a feature", "files": ["a.rs", "b.rs"]},
                      {"task": "T2", "files": ["a.rs"]}]);
    fs::write(crate::store::tasks(&d).join("Weak.json"), rows.to_string()).unwrap();
    fs::write(
        crate::store::tasks(&d).join("Strong.json"),
        json!([{"task": "T3", "files": ["a", "b"]}]).to_string(),
    )
    .unwrap();

    // A rejected value writes nothing.
    assert!(tag(&d, "T2", &[("kind".into(), "nope".into())]).is_err());
    assert!(
        !fs::read_to_string(crate::store::tasks(&d).join("Weak.json"))
            .unwrap()
            .contains("tags")
    );
    assert!(tag(&d, "T9", &[("kind".into(), "fix".into())]).is_err());

    let row = tag(
        &d,
        "T2",
        &[
            ("scope".into(), "function".into()),
            ("kind".into(), "fix".into()),
        ],
    )
    .unwrap();
    assert_eq!(
        row["tags"],
        json!({"kind": "fix", "scope": "function", "context": "read", "checkable": "new-test"})
    );
    // A later tag keeps the fields set before.
    let row = tag(&d, "T2", &[("checkable".into(), "review".into())]).unwrap();
    assert_eq!(row["tags"]["kind"], "fix");
    assert_eq!(row["tags"]["checkable"], "review");
    let stored: Vec<Value> = serde_json::from_str(
        &fs::read_to_string(crate::store::tasks(&d).join("Weak.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(stored[1]["tags"]["scope"], "function");
    assert!(stored[0].get("tags").is_none());

    let out = execute(
        ["list", "--root", d.to_str().unwrap(), "--json"]
            .map(OsString::from)
            .to_vec(),
    )
    .unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    let by = |t: &str| {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["task"] == t)
            .unwrap()
            .clone()
    };
    let t1 = by("T1");
    assert_eq!(
        (
            t1["tier"].as_str(),
            t1["tags"]["inferred"].as_bool(),
            t1["tags"]["scope"].as_str()
        ),
        (Some("T3"), Some(true), Some("files"))
    );
    assert_eq!(t1["split_or_route_up"], true);
    assert_eq!(by("T2")["split_or_route_up"], false);
    assert!(by("T2")["tags"].get("inferred").is_none());
    let t3 = by("T3");
    assert_eq!(
        (t3["tier"].as_str(), t3["split_or_route_up"].as_bool()),
        (Some("T1"), Some(false))
    );
}

#[test]
fn tier_scope_limits() {
    assert_eq!(Tier::T3.max_scope(), Scope::Function);
    assert_eq!(Tier::T2.max_scope(), Scope::File);
    assert_eq!(Tier::T1.max_scope(), Scope::CrossRepo);
}

// ---- T621: the compiler ----

fn compile_fixture(scope: &str, brief: &str, with_test: bool) -> PathBuf {
    let d = tmp();
    fs::create_dir_all(d.join("repo/src")).unwrap();
    fs::write(
        d.join("repo/src/add.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {\n    a - b\n}\n",
    )
    .unwrap();
    fs::write(
        d.join("repo/src/add_test.rs"),
        "#[test]\nfn adds() { assert_eq!(add(2, 2), 4); }\n",
    )
    .unwrap();
    let mut row = json!({"task": "T9", "repo": "x", "brief_text": brief,
        "files": ["src/add.rs"],
        "tags": {"kind": "fix", "scope": scope, "context": "self-contained", "checkable": "failing-test"}});
    if with_test {
        row["test"] = json!("src/add_test.rs");
    }
    fs::write(
        crate::store::tasks(&d).join("Coder.json"),
        serde_json::to_string(&json!([row])).unwrap(),
    )
    .unwrap();
    d
}

fn run_compile(d: &Path, extra: &[&str]) -> (Value, i32) {
    let repo = d.join("repo");
    let mut a: Vec<OsString> = ["compile", "T9", "--json", "--root"]
        .iter()
        .map(OsString::from)
        .collect();
    a.push(d.as_os_str().into());
    a.push("--repo".into());
    a.push(repo.as_os_str().into());
    a.extend(extra.iter().map(OsString::from));
    let (out, code) = execute_prompt(a).unwrap();
    (serde_json::from_str(&out).unwrap(), code)
}

const BRIEF: &str = "# T9: fix add\n\nMake add return the sum of its arguments. The failing test is adds. Keep undo backups in your worktree. End with an SMF/1 block.\n";

#[test]
fn t1_is_the_brief_unchanged() {
    let d = compile_fixture("files", BRIEF, true);
    let (doc, code) = run_compile(&d, &["--tier", "T1"]);
    assert_eq!(code, 0);
    assert_eq!(doc["prompt"], BRIEF);
    assert_eq!(doc["template_version"], "T1-v1");
    assert_eq!(doc["prompt_class"]["scope"], "files");
}

#[test]
fn t2_and_t3_inline_file_and_test_within_word_limits_without_rules() {
    let d = compile_fixture("function", BRIEF, true);
    for (tier, limit, fmt, reasoning) in [
        ("T2", 300, "search-replace", "medium"),
        ("T3", 150, "cli", "low"),
    ] {
        let (doc, code) = run_compile(&d, &["--tier", tier]);
        assert_eq!(code, 0, "{doc}");
        let p = doc["prompt"].as_str().unwrap();
        assert!(p.contains("    a - b"), "file inlined");
        assert!(p.contains("assert_eq!(add(2, 2), 4)"), "test inlined");
        assert!(p.contains("Make add return the sum"));
        assert!(
            !p.contains("SMF") && !p.contains("undo"),
            "rules stay out: {p}"
        );
        let w = doc["words"].as_u64().unwrap() as usize;
        assert_eq!(w, compile::prose_words(p));
        assert!(w <= limit && w > 20, "{tier} {w}");
        assert_eq!(doc["template_version"], format!("{tier}-v1"));
        assert_eq!(doc["edit_format"], fmt);
        assert_eq!(doc["reasoning_budget"], reasoning);
        assert_eq!(doc["prompt_class"]["kind"], "fix");
    }
    let (doc, _) = run_compile(&d, &["--tier", "T3"]);
    assert!(doc["prompt"].as_str().unwrap().contains("Example."));
}

#[test]
fn level_picks_tier_and_is_recorded() {
    let d = compile_fixture("function", BRIEF, true);
    for (l, t) in [("0", "T1"), ("5", "T2"), ("8", "T3")] {
        let (doc, code) = run_compile(&d, &["--level", l]);
        assert_eq!((code, doc["tier"].as_str().unwrap()), (0, t));
        assert_eq!(doc["level"], l.parse::<u64>().unwrap());
    }
    assert!(
        execute_prompt(vec![
            "compile".into(),
            "T9".into(),
            "--level".into(),
            "11".into()
        ])
        .is_err()
    );
}

#[test]
fn oversize_scope_is_refused_with_route_up_never_truncated() {
    let d = compile_fixture("files", BRIEF, true);
    let (doc, code) = run_compile(&d, &["--tier", "T3"]);
    assert_eq!(code, 2);
    assert_eq!(doc["advice"], "route-up");
    assert_eq!(doc["route_to"], "T1");
    assert!(doc.get("prompt").is_none());
    let d = compile_fixture("file", BRIEF, true);
    let (doc, code) = run_compile(&d, &["--tier", "T3"]);
    assert_eq!((code, doc["route_to"].as_str()), (2, Some("T2")));
}

#[test]
fn too_many_words_is_refused_with_split() {
    let long = format!(
        "# T9\n\n{}\n",
        "Make add return the sum of both numbers given. ".repeat(20)
    );
    let d = compile_fixture("function", &long, true);
    let (doc, code) = run_compile(&d, &["--tier", "T3"]);
    assert_eq!(code, 2, "{doc}");
    assert_eq!(doc["advice"], "split");
    let (doc, code) = run_compile(&d, &["--tier", "T2"]);
    assert_eq!(code, 0, "{doc} fits T2's 300");
}

#[test]
fn missing_test_or_file_never_silently_drops() {
    let d = compile_fixture("function", BRIEF, false);
    let (doc, code) = run_compile(&d, &["--tier", "T2"]);
    assert_eq!(code, 0);
    assert!(doc["prompt"].as_str().unwrap().contains("none named"));
    fs::remove_file(d.join("repo/src/add.rs")).unwrap();
    let (doc, code) = run_compile(&d, &["--tier", "T2"]);
    assert_eq!((code, doc["advice"].as_str()), (2, Some("route-up")));
}

#[test]
fn prose_words_skip_fences() {
    assert_eq!(compile::prose_words("a b\n```\nx y z\n```\nc"), 3);
}

// ---- T622: recording and A/B ----

/// `n` finished runs of agent·model on `tpl`: the first `landed` land with 10
/// lines each, the next `empty` end with exit 5; each costs $0.01.
fn ab_runs(agent: &str, model: &str, tpl: &str, landed: usize, empty: usize, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        let id = format!("{agent}-{tpl}-{i}");
        let exit = if i >= landed && i < landed + empty {
            5
        } else {
            0
        };
        let result = if i < landed { "landed" } else { "failed" };
        s += &format!(
            "{{\"event\":\"start\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"{model}\",\"task\":\"T{i}\"}}\n\
             {{\"event\":\"end\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"{model}\",\"exit\":{exit},\"usd\":0.01,\"lines_added\":7,\"lines_deleted\":0,\"prompt_class\":\"fix/function/self-contained/failing-test\",\"tier\":\"T3\",\"template_version\":\"{tpl}\"}}\n\
             {{\"event\":\"outcome\",\"run_id\":\"{id}\",\"result\":\"{result}\",\"landed_added\":8,\"landed_removed\":2}}\n"
        );
    }
    s
}

fn two(t: Tier) -> Vec<String> {
    match t {
        Tier::T3 => vec!["T3-v1".into(), "T3-v2".into()],
        t => ab::candidates(t),
    }
}

#[test]
fn ab_stats_read_template_runs_with_lines_per_dime_and_intervals() {
    let d = tmp();
    let mut l = ab_runs("Flint-OR", "m", "T3-v1", 6, 2, 10);
    // A run without template_version is not part of any arm.
    l += "{\"event\":\"end\",\"run_id\":\"x\",\"agent\":\"Flint-OR\",\"model\":\"m\",\"exit\":0}\n";
    fs::write(crate::store::ledger_dir(&d).join("2026-12-17.jsonl"), l).unwrap();
    let st = ab::stats(&ab::read_ledger(&d).unwrap());
    let arm = &st[&("Flint-OR".to_owned(), "m".to_owned())]["T3-v1"];
    assert_eq!((arm.n, arm.landed, arm.empty), (10, 6, 2));
    assert_eq!(arm.lines, 60.0);
    assert!((arm.usd - 0.10).abs() < 1e-9);
    assert!((arm.lines_per_dime().unwrap() - 60.0).abs() < 1e-6);
    let j = arm.to_json();
    let ci = j["landed_ci95"].as_array().unwrap();
    assert!(ci[0].as_f64().unwrap() < 0.6 && ci[1].as_f64().unwrap() > 0.6);
    // Unknown cost: no lines per dime.
    let mut u = arm.clone();
    u.usd_unknown = 1;
    assert_eq!(u.lines_per_dime(), None);
}

#[test]
fn ab_picks_no_winner_below_n_and_the_better_one_at_n() {
    let d = tmp();
    let l = ab_runs("A", "m", "T3-v1", 3, 0, 9) + &ab_runs("A", "m", "T3-v2", 9, 0, 9);
    fs::write(crate::store::ledger_dir(&d).join("a.jsonl"), &l).unwrap();
    let mut state = json!({"agents": {}});
    let (doc, changed) = ab::report_with(&d, &mut state, None, "t0", &two).unwrap();
    assert!(!changed);
    assert_eq!(doc["rows"][0]["tiers"]["T3"]["decided"], false);
    // At n = 10 each the arm whose interval clears the other's wins and is kept.
    let l = ab_runs("A", "m", "T3-v1", 3, 0, 10) + &ab_runs("A", "m", "T3-v2", 10, 0, 10);
    fs::write(crate::store::ledger_dir(&d).join("a.jsonl"), &l).unwrap();
    let (doc, changed) = ab::report_with(&d, &mut state, Some("A"), "t1", &two).unwrap();
    assert!(changed);
    assert_eq!(doc["rows"][0]["tiers"]["T3"]["winner"], "T3-v2");
    assert_eq!(state["agents"]["A"]["winners"]["m|T3"], "T3-v2");
    let ev = fs::read_to_string(d.join(ab::EVENTS)).unwrap();
    assert!(ev.contains("prompt_ab_winner"));
    // Later runs make the intervals overlap: the kept winner is dropped.
    let l = ab_runs("A", "m", "T3-v1", 6, 0, 10) + &ab_runs("A", "m", "T3-v2", 7, 0, 10);
    fs::write(crate::store::ledger_dir(&d).join("a.jsonl"), &l).unwrap();
    let (doc, changed) = ab::report_with(&d, &mut state, Some("A"), "t2", &two).unwrap();
    assert!(changed);
    assert_eq!(doc["rows"][0]["tiers"]["T3"]["decided"], false);
    assert!(state["agents"]["A"]["winners"]["m|T3"].is_null());
    let ev = fs::read_to_string(d.join(ab::EVENTS)).unwrap();
    assert!(ev.contains("prompt_ab_winner_dropped"));
}

#[test]
fn ab_needs_non_overlapping_intervals_and_no_worse_empty_diffs() {
    let mut arms = BTreeMap::new();
    let arm = |n, landed, empty| ab::Arm {
        n,
        landed,
        empty,
        ..Default::default()
    };
    let c = two(Tier::T3);
    // 6/10 against 5/10 is noise, not a winner.
    arms.insert("T3-v1".to_owned(), arm(10, 5, 1));
    arms.insert("T3-v2".to_owned(), arm(10, 6, 1));
    assert_eq!(ab::decide(&arms, &c), None);
    // 7/10 against 5/10 still overlaps.
    arms.insert("T3-v2".to_owned(), arm(10, 7, 1));
    assert_eq!(ab::decide(&arms, &c), None);
    // Clear intervals but more empty diffs: no winner.
    arms.insert("T3-v1".to_owned(), arm(20, 5, 1));
    arms.insert("T3-v2".to_owned(), arm(20, 17, 3));
    assert_eq!(ab::decide(&arms, &c), None);
    arms.insert("T3-v2".to_owned(), arm(20, 17, 1));
    assert_eq!(ab::decide(&arms, &c), Some("T3-v2".into()));
    // One candidate is never an A/B.
    assert_eq!(ab::decide(&arms, &c[..1]), None);
}

#[test]
fn ab_counts_only_judged_runs() {
    // Ten landed, ten awaiting review (held), five with no outcome at all.
    let mut l = ab_runs("A", "m", "T3-v1", 10, 0, 10);
    l += &ab_runs("A", "m", "T3-v1", 0, 0, 10)
        .replace("A-T3-v1-", "A-T3-v1-h")
        .replace("\"result\":\"failed\"", "\"result\":\"held\"");
    for line in ab_runs("A", "m", "T3-v1", 0, 0, 5)
        .replace("A-T3-v1-", "A-T3-v1-n")
        .lines()
        .filter(|x| !x.contains("\"outcome\""))
    {
        l += line;
        l += "\n";
    }
    let arm = &ab::stats(&ab::read_ledger_from(&l))[&("A".to_owned(), "m".to_owned())]["T3-v1"];
    assert_eq!(
        (arm.n, arm.landed),
        (10, 10),
        "held and unjudged runs are not failures"
    );
}

#[test]
fn selection_draws_arms_from_the_run_id_and_keeps_calibration_apart() {
    let state = json!({"agents": {}});
    let st = ab::Stats::new();
    let pick = |s: &Value, id: &str| ab::choose_with(s, &st, "A", "m", Tier::T3, id, &two);
    // Stable per run id, and both arms drawn about equally.
    assert_eq!(pick(&state, "run-1"), pick(&state, "run-1"));
    assert_eq!(pick(&state, "run-1").1, "random");
    let v1 = (0..1000)
        .filter(|i| pick(&state, &format!("run-{i}")).0 == "T3-v1")
        .count();
    assert!((400..=600).contains(&v1), "{v1}");
    // A calibration pick is used, but below an A/B winner.
    let cal = json!({"agents": {"A": {"calibrated": {"m|T3": "T3-v2"}}}});
    assert_eq!(pick(&cal, "x"), ("T3-v2".into(), "calibrated"));
    let both =
        json!({"agents": {"A": {"calibrated": {"m|T3": "T3-v2"}, "winners": {"m|T3": "T3-v1"}}}});
    assert_eq!(pick(&both, "x"), ("T3-v1".into(), "winner"));
    // A per-model override beats the agent's and applies to that model only.
    let ov = json!({"agents": {"A": {"override": {"template": "T3-v1"},
                                     "overrides": {"m": {"template": "T3-v2"}}}}});
    assert_eq!(pick(&ov, "x"), ("T3-v2".into(), "override"));
    assert_eq!(
        ab::choose_with(&ov, &st, "A", "other", Tier::T3, "x", &two).0,
        "T3-v1"
    );
}

#[test]
fn owner_override_is_honoured_logged_and_clearable() {
    let d = tmp();
    assert!(ab::set(&d, "A", Some("T9-v1"), None, false, "t0").is_err());
    assert!(!d.join(ab::STATE).exists());
    ab::set(&d, "A", Some("T2-v1"), None, false, "t1").unwrap();
    let state = ab::load_state(&d).unwrap();
    assert_eq!(state["agents"]["A"]["override"]["template"], "T2-v1");
    assert_eq!(
        state["agents"]["A"]["history"][0]["event"],
        "prompt_override"
    );
    let st = ab::Stats::new();
    assert_eq!(
        ab::choose(&state, &st, "A", "m", Tier::T2, "r"),
        ("T2-v1".into(), "override")
    );
    // select takes the override's tier over the measured one.
    let (tier, tpl, why) = ab::select(&d, "A", "m", Tier::T3, "t2").unwrap();
    assert_eq!((tier, tpl.as_str(), why), (Tier::T2, "T2-v1", "override"));
    let ev = fs::read_to_string(d.join(ab::EVENTS)).unwrap();
    assert!(ev.contains("\"template\":\"T2-v1\""));
    ab::set(&d, "A", None, None, true, "t3").unwrap();
    let state = ab::load_state(&d).unwrap();
    assert!(state["agents"]["A"]["override"].is_null());
    assert_eq!(
        ab::select(&d, "A", "m", Tier::T3, "t4").unwrap().0,
        Tier::T3
    );
    assert_eq!(
        fs::read_to_string(d.join(ab::EVENTS))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

fn select_args(d: &Path, extra: &[&str]) -> Vec<OsString> {
    ["select", "--agent", "Coder", "--model", "m", "--task", "T9"]
        .iter()
        .chain(extra)
        .map(OsString::from)
        .chain([OsString::from("--root"), d.as_os_str().into()])
        .collect()
}

fn prompt_limits(d: &Path, agent: &str, limit: Value) {
    fs::create_dir_all(crate::store::config_dir(d)).unwrap();
    fs::write(
        crate::store::config(d, "capabilities.json"),
        json!({agent:{
            "limits":{"context_window":{"value":200000}},
            "models":{"m":{"limits":{"context_window":{"value":limit}}}}
        }})
        .to_string(),
    )
    .unwrap();
}

#[test]
fn prompt_sweep_dispatch_selects_the_matching_role_and_rechecks_limits() {
    let d = compile_fixture("function", BRIEF, true);
    prompt_limits(&d, "Coder", json!(4000));
    let mut state = json!({"agents":{"Coder":{"tune":{"prompt_best":{"m":{
        "coder": {"template":"checklist","size":2000,"visible_test":false},
        "reviewer": {"template":"detailed-spec","size":4000,"visible_test":true}
    }}}}}});
    ab::save_state(&d, &state).unwrap();
    let out = d.join("compiled.md");
    let select = || {
        let (doc, _) = execute_prompt(select_args(
            &d,
            &[
                "--json",
                "--prompt-out",
                out.to_str().unwrap(),
                "--repo",
                d.join("repo").to_str().unwrap(),
            ],
        ))
        .unwrap();
        serde_json::from_str::<Value>(&doc).unwrap()
    };
    assert_eq!(select()["template_version"], "sweep-checklist-no-test-2000");
    let sent = fs::read_to_string(&out).unwrap();
    assert!(sent.starts_with("1.") && sent.contains("a - b") && !sent.contains("fn adds"));
    let path = crate::store::tasks(&d).join("Coder.json");
    let mut rows = read_list(&path).unwrap();
    rows[0]["role"] = json!("reviewer");
    fs::write(path, json!(rows).to_string()).unwrap();
    assert_eq!(
        select()["template_version"],
        "sweep-detailed-spec-test-4000"
    );
    assert!(fs::read_to_string(&out).unwrap().contains("fn adds"));
    prompt_limits(&d, "Coder", json!(8));
    assert_eq!(select()["applied"], false);
    state["agents"]["Coder"]["override"] = json!({"template":"T3-v1"});
    ab::save_state(&d, &state).unwrap();
    assert_eq!(select()["template_version"], "T3-v1");
}

#[test]
fn select_env_without_a_compiled_prompt_is_advisory() {
    let d = compile_fixture("function", BRIEF, true);
    let (out, code) = execute_prompt(select_args(&d, &["--env"])).unwrap();
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "DISPATCH_PROMPT_CLASS=fix/function/self-contained/failing-test\nDISPATCH_TIER=advisory\nDISPATCH_TEMPLATE_VERSION=advisory\nDISPATCH_PROMPT_LEVEL=advisory\nDISPATCH_PROMPT_APPLIED=0"
    );
    let state = ab::load_state(&d).unwrap();
    assert_eq!(
        state["agents"]["Coder"]["template"], "T3-v1",
        "the selection is kept"
    );
    assert_eq!(pid::levels(&d)["rows"].as_array().map(Vec::len), Some(0));
}

#[test]
fn select_env_compiles_the_prompt_and_labels_only_what_was_sent() {
    let d = compile_fixture("function", BRIEF, true);
    let out_file = d.join("compiled.md");
    let (repo, of) = (
        d.join("repo").display().to_string(),
        out_file.display().to_string(),
    );
    let (out, code) = execute_prompt(select_args(
        &d,
        &["--env", "--prompt-out", &of, "--repo", &repo],
    ))
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "DISPATCH_PROMPT_CLASS=fix/function/self-contained/failing-test\nDISPATCH_TIER=T3\nDISPATCH_TEMPLATE_VERSION=T3-v1\nDISPATCH_PROMPT_LEVEL=8\nDISPATCH_PROMPT_APPLIED=1\nDISPATCH_PROMPT_FILE={of}"
        )
    );
    // The file is exactly what `prompt compile --tier T3 --level 8` gives.
    let (doc, _) = run_compile(&d, &["--tier", "T3", "--level", "8"]);
    let sent = fs::read_to_string(&out_file).unwrap();
    assert_eq!(sent, doc["prompt"].as_str().unwrap());
    assert!(sent.contains("    a - b"), "the T3 prompt, not the brief");
    // The level the PID holds is the level compiled at.
    let mut st = ab::load_state(&d).unwrap();
    st["agents"]["Coder"]["pid"]["m"] = pid::Pid {
        level: 9,
        ..pid::Pid::default()
    }
    .to_json();
    ab::save_state(&d, &st).unwrap();
    let (out, _) = execute_prompt(select_args(
        &d,
        &["--env", "--prompt-out", &of, "--repo", &repo],
    ))
    .unwrap();
    assert!(out.contains("DISPATCH_PROMPT_LEVEL=9\n"), "{out}");
    // The Profiles slide's tier is the dispatched one, not tier_for_level.
    st = ab::load_state(&d).unwrap();
    st["agents"]["Coder"]["pid"]["m"] = pid::Pid {
        level: 2,
        ..pid::Pid::default()
    }
    .to_json();
    st["agents"]["Coder"]["dispatched_tier"] = json!("T3");
    ab::save_state(&d, &st).unwrap();
    let row = &pid::levels(&d)["rows"][0];
    assert_eq!(
        (row["tier"].as_str(), row["level_tier"].as_str()),
        (Some("T3"), Some("T1"))
    );
    // A refusal (no file to inline) is advisory, and clears the dispatched tier.
    fs::remove_file(d.join("repo/src/add.rs")).unwrap();
    let (out, _) = execute_prompt(select_args(
        &d,
        &["--env", "--prompt-out", &of, "--repo", &repo],
    ))
    .unwrap();
    assert!(
        out.contains("DISPATCH_TIER=advisory\n") && out.ends_with("APPLIED=0"),
        "{out}"
    );
    assert_eq!(pid::levels(&d)["rows"][0]["tier"], Value::Null);
}

#[test]
fn zero_data_level_and_tier_agree_with_the_spec_t3() {
    let p = pid::Pid::default();
    assert_eq!(compile::tier_for_level(p.level), Tier::T3);
    assert_eq!(dispatch_level(&json!({}), "A", "m"), p.level);
}

// ---- T623/T661: the scaffolding controller ----

/// A fixed-seed xorshift generator: random tests stay reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Minute `i` from 2026-11-01 as an ISO time.
fn minute(i: usize) -> String {
    let t = at("2026-11-01T00:00:00Z") + chrono::Duration::minutes(i as i64);
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn run_at(i: usize, landed: bool, level: Option<u8>, scope: &str, usd: Option<f64>) -> pid::Run {
    pid::Run {
        id: format!("r{i:06}"),
        start: minute(2 * i),
        landed,
        lines: if landed { 10.0 } else { 0.0 },
        usd,
        scope: scope.into(),
        level,
    }
}

/// Bernoulli runs on `plant` (landed probability per level), a decision
/// after every fifth; the level after each decision.
fn simulate(plant: impl Fn(u8) -> f64, start: u8, runs: usize, seed: u64) -> Vec<u8> {
    let mut p = pid::Pid {
        level: start,
        ..Default::default()
    };
    let mut rng = Rng(seed);
    let mut list = Vec::new();
    let mut levels = vec![start];
    for i in 0..runs {
        let landed = rng.next() < plant(p.level);
        // More scaffolding costs more per run.
        let usd = 0.01 * (1.0 + 0.1 * f64::from(p.level));
        list.push(run_at(i, landed, Some(p.level), "function", Some(usd)));
        if (i + 1) % 5 == 0 {
            p.step(
                &list,
                pid::Metric::Landed,
                pid::DEFAULT_SETPOINT,
                pid::Gains::default(),
                &minute(2 * i + 1),
            );
            levels.push(p.level);
        }
    }
    levels
}

/// Direction changes of a level sequence.
fn reversals(levels: &[u8]) -> usize {
    let moves: Vec<i16> = levels
        .windows(2)
        .map(|w| i16::from(w[1]) - i16::from(w[0]))
        .filter(|m| *m != 0)
        .collect();
    moves.windows(2).filter(|w| w[0] != w[1]).count()
}

#[test]
fn pid_on_a_bernoulli_plant_climbs_and_settles_without_oscillation() {
    let plant = |l: u8| 0.3 + 0.06 * f64::from(l);
    for seed in 1u64..=100 {
        // From the bare brief: a monotone climb to the setpoint.
        let up = simulate(plant, 0, 1500, seed);
        assert_eq!(reversals(&up), 0, "seed {seed}: {up:?}");
        assert!(up.windows(2).all(|w| w[1].abs_diff(w[0]) <= 1));
        let last = *up.last().unwrap();
        assert!((6..=9).contains(&last), "seed {seed}: settled at {last}");
        // From the most scaffolding: down while cheaper, at most one probe
        // back up (a lower level found short is not tried again).
        let down = simulate(plant, 10, 1500, seed);
        assert!(reversals(&down) <= 1, "seed {seed}: {down:?}");
        assert!(down.iter().all(|l| *l >= 5), "seed {seed}: {down:?}");
        let last = *down.last().unwrap();
        assert!((6..=9).contains(&last), "seed {seed}: settled at {last}");
    }
}

#[test]
fn pid_on_a_flat_plant_at_the_setpoint_holds() {
    // The noise a true-0.7 agent makes is no reason to move: over 100
    // seeds of 400 runs, about one move per seed at most (a loop that
    // tracks noise makes ten) and few reversals.
    let (mut moves, mut back) = (0, 0);
    for seed in 1u64..=100 {
        let seen = simulate(|_| 0.7, 5, 400, seed);
        moves += seen.windows(2).filter(|w| w[0] != w[1]).count();
        back += reversals(&seen);
    }
    assert!(moves <= 150, "{moves} moves");
    assert!(back <= 20, "{back} reversals");
}

#[test]
fn pid_treats_the_setpoint_as_a_floor_and_lowers_only_when_cost_falls() {
    // A 0.95 agent: less scaffolding is tried while it is not known to cost more.
    let mut p = pid::Pid::default();
    let list: Vec<pid::Run> = (0..30)
        .map(|i| run_at(i, i % 20 != 0, Some(8), "function", Some(0.02)))
        .collect();
    let g = pid::Gains::default();
    let st = p.step(&list, pid::Metric::Landed, 0.7, g, &minute(100));
    assert_eq!((st.action, st.new), ("changed", 7), "{st:?}");
    // Known: level 7 cost more per landed run than 8 did; no step down from 8.
    let mut p = pid::Pid::default();
    p.cost.insert(7, 0.05);
    let st = p.step(&list, pid::Metric::Landed, 0.7, g, &minute(100));
    assert_eq!((st.action, st.new), ("held", 8), "{st:?}");
    assert!(st.why.unwrap().contains("floor"));
}

#[test]
fn pid_waits_for_a_window_restarts_it_after_a_change_and_needs_new_runs() {
    let g = pid::Gains::default();
    let mut p = pid::Pid::default();
    let mut list: Vec<pid::Run> = (0..19)
        .map(|i| run_at(i, false, None, "function", Some(0.01)))
        .collect();
    assert_eq!(
        p.step(&list, pid::Metric::Landed, 0.7, g, &minute(50))
            .action,
        "waiting"
    );
    list.push(run_at(19, false, None, "function", Some(0.01)));
    let st = p.step(&list, pid::Metric::Landed, 0.7, g, &minute(50));
    assert_eq!((st.action, st.old, st.new), ("changed", 8, 9));
    assert_eq!(st.n, pid::WINDOW_MIN);
    // The new level counts only runs dispatched after the change.
    list.extend((30..49).map(|i| run_at(i, false, None, "function", Some(0.01))));
    let st = p.step(&list, pid::Metric::Landed, 0.7, g, &minute(200));
    assert_eq!((st.action, st.n), ("waiting", 19));
    list.push(run_at(49, true, None, "function", Some(0.01)));
    assert_eq!(
        p.step(&list, pid::Metric::Landed, 0.7, g, &minute(200)).new,
        10
    );
    // A run recorded at another level is not this level's evidence.
    let mut q = pid::Pid::default();
    let other: Vec<pid::Run> = (0..25)
        .map(|i| run_at(i, false, Some(5), "function", Some(0.01)))
        .collect();
    assert_eq!(
        q.step(&other, pid::Metric::Landed, 0.7, g, &minute(99)).n,
        0
    );
    // The same runs twice: one decision.
    let mut r = pid::Pid {
        level: 5,
        ..Default::default()
    };
    let same: Vec<pid::Run> = (0..20)
        .map(|i| run_at(i, i % 10 < 7, None, "function", Some(0.01)))
        .collect();
    assert_eq!(
        r.step(&same, pid::Metric::Landed, 0.7, g, &minute(99))
            .action,
        "held"
    );
    let again = r.step(&same, pid::Metric::Landed, 0.7, g, &minute(99));
    assert_eq!(again.action, "waiting");
    assert!(again.why.unwrap().contains("too few new"));
}

#[test]
fn pid_landed_rate_is_stratified_by_task_scope() {
    // Function tasks land 9 in 10, repo tasks 1 in 2; half the history each.
    let mut all = Vec::new();
    for i in 0..100 {
        let (scope, landed) = if i % 2 == 0 {
            ("function", i % 20 != 0)
        } else {
            ("repo", i % 4 == 1)
        };
        all.push(run_at(i, landed, None, scope, Some(0.01)));
    }
    // Two windows, same per-scope rates, opposite task mixes.
    let pick = |f: usize, r: usize| -> Vec<&pid::Run> {
        let fs: Vec<&pid::Run> = all
            .iter()
            .filter(|x| x.scope == "function")
            .take(f)
            .collect();
        let rs: Vec<&pid::Run> = all.iter().filter(|x| x.scope == "repo").take(r).collect();
        fs.into_iter().chain(rs).collect()
    };
    let easy = pid::stratified_rate(&pick(20, 4), &all);
    let hard = pid::stratified_rate(&pick(10, 20), &all);
    assert!((easy - 0.7).abs() < 1e-9, "{easy}");
    assert!((hard - 0.7).abs() < 1e-9, "{hard}");
}

#[test]
fn judged_runs_count_final_outcomes_by_run_id_revisions_and_archives() {
    let d = tmp();
    let rec = |id: &str, ts: &str, results: &[&str]| {
        let mut s = format!(
            "{{\"event\":\"start\",\"run_id\":\"{id}\",\"agent\":\"A\",\"model\":\"m\",\"ts\":\"{ts}\",\"prompt_class\":\"fix/file/self-contained/failing-test\",\"prompt_level\":\"7\"}}\n\
             {{\"event\":\"end\",\"run_id\":\"{id}\",\"agent\":\"A\",\"model\":\"m\",\"ts\":\"{ts}\",\"usd\":0.5,\"lines_added\":3}}\n"
        );
        for r in results {
            s += &format!(
                "{{\"event\":\"outcome\",\"run_id\":\"{id}\",\"result\":\"{r}\",\"code_lines\":80,\"test_lines\":40}}\n"
            );
        }
        s
    };
    // The archive holds an older month; the live file the rest.
    let old = rec("a", "2026-11-02T00:00:00Z", &["landed"]);
    let mut gz = flate2::GzBuilder::new()
        .filename("2026-11-02.jsonl")
        .write(Vec::new(), flate2::Compression::default());
    io::Write::write_all(&mut gz, old.as_bytes()).unwrap();
    fs::create_dir_all(crate::store::ledger_dir(&d).join("archive")).unwrap();
    fs::write(
        crate::store::ledger_dir(&d).join("archive/2026-11.jsonl.gz"),
        gz.finish().unwrap(),
    )
    .unwrap();
    let live = rec("b", "2026-12-01T00:00:00Z", &["held"])
        + &rec("c", "2026-12-02T00:00:00Z", &["held", "landed"])
        + &rec("e", "2026-12-03T00:00:00Z", &["landed", "rejected"])
        + &rec("f", "2026-12-04T00:00:00Z", &[]);
    fs::write(crate::store::ledger_dir(&d).join("2026-12-01.jsonl"), live).unwrap();
    let runs = pid::judged_runs(&ab::read_ledger(&d).unwrap());
    let list = &runs[&("A".to_owned(), "m".to_owned())];
    let got: Vec<(&str, bool)> = list.iter().map(|r| (r.id.as_str(), r.landed)).collect();
    assert_eq!(got, [("a", true), ("c", true), ("e", false)]);
    // L/10¢ lines: code + 0.5 × test; scope and level from the start record.
    assert_eq!(list[0].lines, 100.0);
    assert_eq!(list[2].lines, 0.0);
    assert_eq!((list[0].scope.as_str(), list[0].level), ("file", Some(7)));
    // Survival from records.db replaces the outcome's lines.
    let alive = BTreeMap::from([("c".to_owned(), 55.0)]);
    let runs = pid::judged_runs_with(&ab::read_ledger(&d).unwrap(), &alive);
    assert_eq!(runs[&("A".to_owned(), "m".to_owned())][1].lines, 55.0);
}

#[test]
fn ledger_alive_lines_weight_tests_by_half_at_the_newest_check() {
    use crate::ledger::{cost, db, report, survival};
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(db::SCHEMA).unwrap();
    c.execute_batch(cost::SCHEMA).unwrap();
    survival::ensure_columns(&c).unwrap();
    c.execute_batch(
        "INSERT INTO landing (run_id, commit_id) VALUES ('r1','c1'), ('r2','c2');
         INSERT INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive) VALUES
           ('c1','d0',100,0,20,80), ('c1','d7',80,7,10,70), ('c2','d0',50,0,50,0);",
    )
    .unwrap();
    let m = report::alive_by_run(&c).unwrap();
    assert_eq!(m["r1"], 75.0);
    assert_eq!(m["r2"], 25.0);
}

#[test]
fn lines_per_dime_is_the_ledgers_figure_and_unknown_cost_is_unknown() {
    let run = |i: usize, landed: bool, usd: Option<f64>| pid::Run {
        lines: if landed { 100.0 } else { 0.0 },
        ..run_at(i, landed, None, "function", usd)
    };
    let list: Vec<pid::Run> = (0..20).map(|i| run(i, i % 2 == 0, Some(0.5))).collect();
    let win: Vec<&pid::Run> = list.iter().collect();
    // 10 × 100 lines over 20 × $0.5: failures' cost counts, not dropped.
    let m = pid::measure(&win, &list, pid::Metric::LinesPerDime);
    assert_eq!(m.value, Some(1000.0 / 100.0));
    let (lo, hi) = m.ci.unwrap();
    assert!(lo < 10.0 && hi > 10.0);
    // One run of unknown cost (a failure): the figure is unknown.
    let mut list2 = list.clone();
    list2[1].usd = None;
    let win2: Vec<&pid::Run> = list2.iter().collect();
    assert_eq!(
        pid::measure(&win2, &list2, pid::Metric::LinesPerDime).value,
        None
    );
    let mut p = pid::Pid::default();
    let st = p.step(
        &list2,
        pid::Metric::LinesPerDime,
        10.0,
        pid::Gains::default(),
        &minute(99),
    );
    assert_eq!((st.action, st.new), ("unknown", 8));
    // Separate EWMAs: landed is known, lines per dime is not.
    assert!(p.ewma_landed.is_some());
    assert_eq!(p.ewma_lpd, None);
    let j = p.to_json();
    assert!(j["ewma_landed"].is_number() && j["ewma_lpd"].is_null());
}

fn pid_ledger(d: &Path, agent: &str, from: usize, results: &[bool]) {
    let mut s = String::new();
    for (k, landed) in results.iter().enumerate() {
        let i = from + k;
        let id = format!("{agent}-p{i}");
        let res = if *landed { "landed" } else { "failed" };
        s += &format!(
            "{{\"event\":\"start\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"m\",\"ts\":\"{}\"}}\n\
             {{\"event\":\"end\",\"run_id\":\"{id}\",\"agent\":\"{agent}\",\"model\":\"m\",\"ts\":\"{}\",\"exit\":0,\"usd\":0.1}}\n\
             {{\"event\":\"outcome\",\"run_id\":\"{id}\",\"result\":\"{res}\"}}\n",
            minute(2 * i),
            minute(2 * i + 1)
        );
    }
    let f = crate::store::ledger_dir(d).join(format!("pid-{from}.jsonl"));
    fs::write(f, s).unwrap();
}

#[test]
fn tune_step_decides_on_a_window_logs_changes_and_honours_dry_run_and_freezes() {
    let d = tmp();
    let t = |dry, now: usize| pid::Tune {
        agent: Some("A"),
        metric: pid::Metric::Landed,
        setpoint: 0.7,
        dry_run: dry,
        now: Box::leak(minute(now).into_boxed_str()),
    };
    pid_ledger(&d, "A", 0, &[false; 19]);
    let doc = pid::tune_step(&d, &t(false, 100)).unwrap();
    assert_eq!(doc["rows"][0]["action"], "waiting");
    pid_ledger(&d, "A", 19, &[false; 1]);
    let dry = pid::tune_step(&d, &t(true, 100)).unwrap();
    assert_eq!(dry["rows"][0]["action"], "changed");
    assert!(!d.join(ab::EVENTS).exists(), "dry run writes nothing");
    let doc = pid::tune_step(&d, &t(false, 100)).unwrap();
    assert_eq!(doc["rows"][0]["old"], 8, "zero data starts at T3's level");
    assert_eq!(doc["rows"][0]["level"], 9);
    assert_eq!(doc["rows"][0]["window"], 20);
    let ev: Value = serde_json::from_str(
        fs::read_to_string(d.join(ab::EVENTS))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ev["event"], "prompt_level");
    assert_eq!(
        (ev["agent"].clone(), ev["old"].clone(), ev["new"].clone()),
        (json!("A"), json!(8), json!(9))
    );
    for k in ["error", "p", "i", "d", "n"] {
        assert!(ev[k].is_number(), "{k}");
    }
    assert!(ev["ci95"][1].as_f64().unwrap() < 0.7);
    let lv = pid::levels(&d);
    assert_eq!(lv["rows"][0]["level"], 9);
    assert_eq!(lv["rows"][0]["level_tier"], "T3");
    assert_eq!(
        lv["rows"][0]["tier"],
        Value::Null,
        "no prompt dispatched yet"
    );
    assert_eq!(lv["rows"][0]["last_change"]["new"], 9);
    // An owner level freezes the controller until cleared.
    ab::set(&d, "A", None, Some(2), false, "t").unwrap();
    pid_ledger(&d, "A", 200, &[false; 20]);
    let doc = pid::tune_step(&d, &t(false, 1000)).unwrap();
    assert_eq!(doc["rows"][0]["action"], "frozen");
    assert_eq!(pid::levels(&d)["rows"][0]["level"], 2);
    ab::set(&d, "A", None, None, true, "t").unwrap();
    // Per model: another model's freeze does not hold this one.
    ab::set_for(&d, "A", Some("other"), None, Some(3), false, "t").unwrap();
    let doc = pid::tune_step(&d, &t(false, 1000)).unwrap();
    assert_ne!(doc["rows"][0]["action"], "frozen");
    assert_eq!(pid::levels(&d)["rows"][0]["frozen"], false);
    ab::set_for(&d, "A", Some("m"), None, Some(4), false, "t").unwrap();
    let doc = pid::tune_step(&d, &t(false, 1000)).unwrap();
    assert_eq!(doc["rows"][0]["action"], "frozen");
    assert_eq!(doc["rows"][0]["level"], 4);
    let st = ab::load_state(&d).unwrap();
    assert_eq!(dispatch_level(&st, "A", "m"), 4);
    assert_ne!(dispatch_level(&st, "A", "x"), 4);
    ab::set_for(&d, "A", Some("m"), None, None, true, "t").unwrap();
    let st = ab::load_state(&d).unwrap();
    assert!(st["agents"]["A"]["frozen_levels"]["m"].is_null());
    assert_eq!(st["agents"]["A"]["frozen_levels"]["other"], 3);
    // A tune probation of this model freezes the loop too.
    let mut st = st;
    st["agents"]["A"]["tune"] = json!({"model": "m", "status": "probation"});
    ab::save_state(&d, &st).unwrap();
    pid_ledger(&d, "A", 300, &[false; 20]);
    let doc = pid::tune_step(&d, &t(false, 2000)).unwrap();
    assert_eq!(doc["rows"][0]["action"], "probation");
}

#[test]
fn level_table_maps_to_tiers_and_more_scaffolding_upward() {
    assert_eq!(pid::settings_json(0)["tier"], "T1");
    assert_eq!(pid::settings_json(5)["tier"], "T2");
    assert_eq!(pid::settings_json(10)["tier"], "T3");
    assert!(!pid::LEVELS[0].code_included && pid::LEVELS[10].code_included);
    assert!(pid::LEVELS[10].example);
}

// ---- T624: aeon tune ----

use super::tune;

/// A fake calibration runner: pass rate per template over 40 tasks of 3
/// trials (a task passes all its trials or none), every call recorded.
struct Fake {
    rates: BTreeMap<String, f64>,
    calls: Vec<String>,
    usd: Option<f64>,
    fail_on: Option<String>,
    no_set: Vec<Tier>,
}

impl Fake {
    fn new(t3: f64, t2: f64, t1: f64) -> Fake {
        let rates = [("T3-v1", t3), ("T2-v1", t2), ("T1-v1", t1)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        Fake {
            rates,
            calls: vec![],
            usd: Some(0.01),
            fail_on: None,
            no_set: vec![],
        }
    }
}

fn tasks_doc(template: &str, passed: usize, tasks: usize, usd: Option<f64>) -> Value {
    let attempts: Vec<Value> = (0..tasks)
        .flat_map(|i| {
            (1..=3).map(move |trial| {
                json!({"task": format!("t{i}"), "trial": trial, "pass": i < passed,
                       "tokens": 100, "output_tokens": 30, "usd": usd})
            })
        })
        .collect();
    json!({"suite": "calibration", "template": template, "attempts": attempts})
}

#[derive(Default)]
struct PromptFixture {
    calls: usize,
    fail: bool,
}
impl tune::Runner for PromptFixture {
    fn calibrate(&mut self, _: &str, _: &str, _: &str) -> io::Result<Value> {
        panic!("ordinary calibration")
    }
    fn calibrate_prompt(
        &mut self,
        _: &str,
        model: &str,
        role: &str,
        s: sweep::Setting,
        window: usize,
    ) -> io::Result<Value> {
        assert_eq!(model, "m");
        assert!(s.size <= window);
        self.calls += 1;
        let mut doc = tasks_doc(&s.id(), 10, 20, Some(0.01));
        doc["role"] = json!(role);
        // High accuracy wins first, then equal rates across repeats, then cost.
        if s.size == window && s.visible_test == (role == "coder") {
            let counts = match s.template {
                sweep::Template::ShortInstruction => [10, 15, 20],
                _ => [15, 15, 15],
            };
            for (i, a) in doc["attempts"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                a["pass"] = json!(i / 3 < counts[i % 3]);
                a["usd"] = json!(match s.template {
                    sweep::Template::ShortInstruction => 0.001,
                    sweep::Template::Checklist => 0.02,
                    _ => 0.04,
                });
            }
        }
        if self.fail {
            doc["error"] = json!("agent timeout");
        }
        Ok(doc)
    }
}

#[test]
fn prompt_sweep_plans_every_role_and_keeps_defaults_separate_from_placement() {
    let d = tmp();
    let mut runner = PromptFixture::default();
    let mut o = tune::Opts {
        prompt_sweep: Some("all"),
        ..opts(Some("Codex"), Some("m"), true, "2026-12-19T01:00:00Z")
    };
    prompt_limits(&d, "Codex", json!("unknown"));
    let refused = run_tune(&d, &mut runner, &o);
    assert!(refused["approval_token"].is_null());
    assert!(
        refused["rows"][0]["refused"]
            .as_str()
            .unwrap()
            .contains("context_window")
    );
    prompt_limits(&d, "Codex", json!(5000));
    let plan = run_tune(&d, &mut runner, &o);
    let p = &plan["plan"]["calibrations"][0];
    assert_eq!(p["kind"], "prompt_sweep", "{}", plan["plan"]["refused"]);
    assert_eq!(p["attempts"], (25 + 20 + 24 + 20) * 3 * 16);
    assert_eq!(p["grid"].as_array().unwrap().len(), 16);
    assert_eq!(runner.calls, 0);
    assert!(!d.join(ab::STATE).exists());
    o.dry_run = false;
    let row = run_tune(&d, &mut runner, &o);
    assert_eq!(runner.calls, 64);
    let state = ab::load_state(&d).unwrap();
    let tune = &state["agents"]["Codex"]["tune"];
    assert!(tune["tier"].is_null());
    assert_eq!(tune["status"], "imported");
    for role in sweep::ROLES {
        let best = &tune["prompt_best"]["m"][role];
        assert_eq!(
            best,
            &json!({"template":"checklist","size":5000,"visible_test":role=="coder"})
        );
        let cells = &tune["prompt_sweeps"]["m"][role]["cells"];
        assert_eq!(cells.as_array().unwrap().len(), 16);
        let c = &cells[if role == "coder" { 9 } else { 8 }];
        assert_eq!(c["accuracy"], 0.75);
        assert_eq!(c["stddev"], 0.25);
        assert_eq!(c["repeat_rates"], json!([0.5, 0.75, 1.0]));
        assert_eq!(c["ci95"], json!(crate::profile::wilson(45, 60)));
    }
    assert_eq!(row["rows"][0]["cost"]["attempts"], 64 * 60);
    runner.fail = true;
    o.prompt_sweep = Some("reviewer");
    assert!(try_tune(&d, &mut runner, &o).is_err());
    assert_eq!(
        ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"]["prompt_best"],
        tune["prompt_best"]
    );
    o.prompt_sweep = None;
    run_tune(&d, &mut Fake::new(1., 1., 1.), &o);
    assert_eq!(
        ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"]["prompt_best"],
        tune["prompt_best"]
    );
}

#[test]
fn prompt_sweep_cli_limits_roles_and_requires_approval() {
    let d = tmp();
    prompt_limits(&d, "Example-OR", json!(130000));
    fs::write(
        crate::store::config(&d, "models.json"),
        r#"{"Example-OR":{"models":{"small":{"context_window":9000}}}}"#,
    )
    .unwrap();
    assert_eq!(
        crate::agents::context_window(&d, "Example-OR", "small").unwrap(),
        9000
    );
    assert_eq!(
        crate::agents::context_window(&d, "Example-OR", "other").unwrap(),
        200000
    );
    let run = |args: &[&str]| {
        execute_tune_cmd(
            [
                "--agent",
                "Example-OR",
                "--model",
                "m",
                "--root",
                d.to_str().unwrap(),
            ]
            .into_iter()
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect(),
        )
    };
    let plan: Value =
        serde_json::from_str(&run(&["--prompt-sweep", "--role", "tester"]).unwrap()).unwrap();
    let p = &plan["plan"]["calibrations"][0];
    assert_eq!(p["roles"], json!(["tester"]));
    assert_eq!(p["attempts"], 32 * 20 * 3);
    assert!(plan["approval_token"].is_string());
    assert!(run(&["--prompt-sweep", "--approved", "wrong"]).is_err());
    assert!(run(&["--prompt-sweep", "--context-sweep"]).is_err());
    assert!(run(&["--role", "tester"]).is_err());
    assert!(run(&["--prompt-sweep", "--role", "invalid"]).is_err());
}

impl tune::Runner for Fake {
    fn calibrate(&mut self, _: &str, _: &str, template: &str) -> io::Result<Value> {
        self.calls.push(template.to_owned());
        if self.fail_on.as_deref() == Some(template) {
            return Err(io::Error::other("runner failed"));
        }
        let passed = (self.rates[template] * 40.0).round() as usize;
        Ok(tasks_doc(template, passed, 40, self.usd))
    }
    fn has_set(&self, tier: Tier) -> bool {
        !self.no_set.contains(&tier)
    }
}

fn at(s: &str) -> chrono::DateTime<chrono::Utc> {
    crate::report::hourly::parse_time(s).unwrap()
}

fn opts<'a>(
    agent: Option<&'a str>,
    model: Option<&'a str>,
    dry: bool,
    now: &str,
) -> tune::Opts<'a> {
    tune::Opts {
        agent,
        model,
        all_due: agent.is_none(),
        dry_run: dry,
        setpoint: 0.7,
        now: at(now),
        approved: None,
        max_usd: 100.0,
        effort_sweep: false,
        context_sweep: false,
        prompt_sweep: None,
        ignore_off: false,
        pace: None,
    }
}

/// Quota readings for Claude and Codex (5% used) unless the test wrote its own.
fn quota(d: &Path, now: chrono::DateTime<chrono::Utc>) {
    for agent in ["Claude", "Codex", "Grok"] {
        let own = crate::store::ledger_dir(d).join(format!("probe-{agent}.jsonl"));
        let auto = crate::store::ledger_dir(d).join(format!("probe-auto-{agent}.jsonl"));
        if !own.exists() && !auto.exists() {
            let seen = now - chrono::Duration::hours(1);
            let reset = seen + chrono::Duration::days(7) - chrono::Duration::minutes(1);
            let f = |t: chrono::DateTime<chrono::Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
            fs::write(
                auto,
                format!(
                    "{{\"event\":\"probe\",\"window\":\"weekly\",\"agent\":\"{agent}\",\"used_pct\":5,\"ts\":\"{}\",\"resets_at\":\"{}\"}}\n",
                    f(seen),
                    f(reset)
                ),
            )
            .unwrap();
        }
    }
}

/// A pass as the owner runs it: a dry run first, then the real pass with
/// the token that plan printed (none needed when nothing calibrates).
fn approved_run(
    d: &Path,
    events: &[Value],
    records: &[Value],
    f: &mut dyn tune::Runner,
    o: &tune::Opts,
) -> io::Result<Value> {
    if o.dry_run {
        return tune::run_on(d, events, records, f, o);
    }
    let dry = tune::Opts {
        dry_run: true,
        approved: None,
        ..*o
    };
    let plan = tune::run_on(d, events, records, f, &dry)?;
    let token = plan["approval_token"].as_str().map(str::to_owned);
    let real = tune::Opts {
        approved: token.as_deref(),
        ..*o
    };
    tune::run_on(d, events, records, f, &real)
}

fn tune_events(d: &Path) -> Vec<Value> {
    ab::read_ledger_from(&fs::read_to_string(d.join(ab::EVENTS)).unwrap_or_default())
        .into_iter()
        .filter(|e| e["event"] == "tune")
        .collect()
}

fn run_tune(d: &Path, f: &mut dyn tune::Runner, o: &tune::Opts) -> Value {
    try_tune(d, f, o).unwrap()
}

fn try_tune(d: &Path, f: &mut dyn tune::Runner, o: &tune::Opts) -> io::Result<Value> {
    quota(d, o.now);
    let events = ab::read_ledger(d).unwrap();
    let records = crate::report::hourly::read_records(d).unwrap_or_default();
    approved_run(d, &events, &records, f, o)
}

#[test]
fn tune_calibrates_from_t3_up_and_sets_tier_template_level_and_gains() {
    let d = tmp();
    let mut f = Fake::new(1.0, 0.8, 0.3);
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(f.calls, ["T3-v1", "T2-v1", "T1-v1"], "starts at T3, climbs");
    assert_eq!(doc["rows"][0]["action"], "calibrated");
    let st = ab::load_state(&d).unwrap();
    let a = &st["agents"]["Claude"];
    assert_eq!(
        a["tune"]["tier"], "T2",
        "the most capable tier at the setpoint"
    );
    assert_eq!(a["tier"], "T2");
    assert_eq!(a["template"], "T2-v1");
    assert_eq!(a["calibrated"]["m|T2"], "T2-v1");
    assert!(
        a["winners"]["m|T2"].is_null(),
        "calibration is not an A/B win"
    );
    assert_eq!(a["pid"]["m"]["level"], tune::tier_level(Tier::T2));
    assert_eq!(a["tune"]["status"], "probation");
    assert_eq!(a["tune"]["role"], "coder");
    assert!(
        a["tune"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["role"] == "coder")
    );
    assert_eq!(a["tune"]["probation"]["need"], tune::PROBATION_RUNS);
    assert_eq!(a["tune"]["probation"]["limits"]["stall_minutes"], 15);
    assert_eq!(a["tune"]["probation"]["limits"]["cross_repo"], false);
    // Fixed gains: the PID constants whatever the suite rates.
    assert_eq!(a["gains"]["m"]["kp"], pid::KP);
    assert_eq!(a["gains"]["m"]["scale"], 1.0);
    let ev = tune_events(&d);
    assert_eq!(ev.len(), 1);
    assert_eq!(
        (ev[0]["action"].clone(), ev[0]["tier"].clone()),
        (json!("calibrated"), json!("T2"))
    );
    // A failing T3 stays at T3 and climbs no further.
    let d = tmp();
    let mut f = Fake::new(0.5, 1.0, 1.0);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(f.calls, ["T3-v1"]);
    let st = ab::load_state(&d).unwrap();
    assert_eq!(st["agents"]["Codex"]["tune"]["tier"], "T3");
    assert_eq!(
        st["agents"]["Codex"]["pid"]["m"]["level"],
        tune::START_LEVEL
    );
    assert_eq!(st["agents"]["Codex"]["gains"]["m"]["scale"], 1.0);
}

#[test]
fn tune_probation_decides_on_intervals_and_counts_runs_after_it_started() {
    let cal = minute(9);
    // 10/10 clears the bar at ten runs; 2/10 falls short; 7/10 waits.
    for (k, want) in [(10usize, "graduated"), (2, "demoted"), (7, "probation")] {
        let d = tmp();
        pid_ledger(&d, "Claude", 0, &[true; 4]);
        let mut f = Fake::new(1.0, 1.0, 1.0);
        run_tune(&d, &mut f, &opts(Some("Claude"), None, false, &cal));
        let st = ab::load_state(&d).unwrap();
        assert_eq!(st["agents"]["Claude"]["tune"]["tier"], "T1");
        assert_eq!(
            st["agents"]["Claude"]["tune"]["probation"]["since"],
            cal.as_str()
        );
        let mut res = vec![true; k];
        res.resize(10, false);
        pid_ledger(&d, "Claude", 10, &res[..9]);
        // A run still held for review is not a failure.
        fs::write(
            crate::store::ledger_dir(&d).join("held.jsonl"),
            format!(
                "{{\"event\":\"start\",\"run_id\":\"h\",\"agent\":\"A\",\"model\":\"m\",\"ts\":\"{}\"}}\n\
                 {{\"event\":\"end\",\"run_id\":\"h\",\"agent\":\"A\",\"model\":\"m\",\"ts\":\"{}\"}}\n\
                 {{\"event\":\"outcome\",\"run_id\":\"h\",\"result\":\"held\"}}\n",
                minute(50),
                minute(51)
            ),
        )
        .unwrap();
        let doc = run_tune(&d, &mut f, &opts(Some("Claude"), None, false, &minute(60)));
        assert_eq!(doc["rows"][0]["action"], "probation", "{doc}");
        assert_eq!(
            doc["rows"][0]["done"], 9,
            "older and held runs do not count"
        );
        pid_ledger(&d, "Claude", 19, &res[9..]);
        let doc = run_tune(&d, &mut f, &opts(Some("Claude"), None, false, &minute(60)));
        assert_eq!(doc["rows"][0]["action"], want, "{doc}");
        let a = &ab::load_state(&d).unwrap()["agents"]["Claude"];
        match want {
            "graduated" => {
                assert_eq!(a["tune"]["status"], "graduated");
                assert!(a["tune"]["probation"].is_null());
                assert_eq!(a["tier"], "T1");
            }
            "demoted" => {
                assert_eq!(a["tune"]["tier"], "T2");
                assert_eq!(a["tier"], "T2");
                assert_eq!(a["template"], "T2-v1");
                assert_eq!(a["calibrated"]["m|T2"], "T2-v1");
                assert_eq!(a["pid"]["m"]["level"], tune::tier_level(Tier::T2));
                assert_eq!(a["tune"]["probation"]["since"], minute(60).as_str());
                assert_eq!(a["tune"]["probation"]["demotions"], 1);
                assert_eq!(a["tune"]["status"], "probation");
            }
            _ => {
                // Undecided at ten: it runs on, and at the cap the rate decides.
                assert_eq!(doc["rows"][0]["done"], 10);
                let mut more = vec![true; 14];
                more.resize(20, false);
                pid_ledger(&d, "Claude", 20, &more);
                let doc = run_tune(&d, &mut f, &opts(Some("Claude"), None, false, &minute(90)));
                assert_eq!(doc["rows"][0]["action"], "graduated", "21/30: {doc}");
                assert_eq!(doc["rows"][0]["n"], tune::PROBATION_MAX);
            }
        }
        assert_eq!(f.calls.len(), 3, "probation dispatches no calibration");
    }
    assert_eq!(tune::drop_tier(Tier::T3), Tier::T3);
}

#[test]
fn tune_probation_error_rates_beat_the_fixed_ten_run_rule() {
    // Seeded Bernoulli agents run probations; one decision per run from ten on.
    let mut rng = Rng(2026);
    let mut trial = |p: f64| -> bool {
        let mut k = 0;
        for n in 1..=tune::PROBATION_MAX {
            k += usize::from(rng.next() < p);
            if let Some(v) = tune::probation_verdict(k, n, tune::PROBATION_RUNS, 0.7) {
                return v;
            }
        }
        unreachable!("the cap decides")
    };
    let runs = 4000;
    let demoted_07 = (0..runs).filter(|_| !trial(0.7)).count() as f64 / runs as f64;
    let graduated_055 = (0..runs).filter(|_| trial(0.55)).count() as f64 / runs as f64;
    // The old rule (7 of 10) demoted a true-0.7 agent 35% of the time and
    // graduated a true-0.55 agent 27%.
    assert!(demoted_07 < 0.25, "{demoted_07}");
    assert!(graduated_055 < 0.26, "{graduated_055}");
    assert!(graduated_055 > 0.0 && demoted_07 > 0.0);
}

#[test]
fn tune_caps_t3_failures_with_an_alert() {
    let d = tmp();
    let mut f = Fake::new(0.5, 1.0, 1.0);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, &minute(1)),
    );
    pid_ledger(&d, "Claude", 10, &[false; 10]);
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, &minute(100)),
    );
    assert_eq!(doc["rows"][0]["action"], "demoted", "{doc}");
    let st = ab::load_state(&d).unwrap();
    assert_eq!(st["agents"]["Claude"]["tune"]["tier"], "T3");
    assert_eq!(st["agents"]["Claude"]["tune"]["probation"]["t3_failed"], 1);
    assert_eq!(st["agents"]["Claude"]["pid"]["m"]["level"], pid::MAX_LEVEL);
    pid_ledger(&d, "Claude", 60, &[false; 10]);
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, &minute(200)),
    );
    assert_eq!(doc["rows"][0]["action"], "stuck", "{doc}");
    assert!(
        doc["rows"][0]["alert"]["message"]
            .as_str()
            .unwrap()
            .contains("failed 2 probations at T3")
    );
    let st = ab::load_state(&d).unwrap();
    assert_eq!(st["agents"]["Claude"]["tune"]["status"], "stuck");
    assert!(st["agents"]["Claude"]["tune"]["probation"].is_null());
    assert_eq!(tune_events(&d).last().unwrap()["action"], "stuck");
    // No further probations or calibrations until the owner or a new model.
    let calls = f.calls.len();
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, &minute(300)),
    );
    assert_eq!(doc["rows"][0]["action"], "stuck");
    assert_eq!(f.calls.len(), calls);
}

#[test]
fn tune_dry_run_dispatches_and_writes_nothing() {
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), true, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(doc["rows"][0]["action"], "would calibrate");
    assert!(f.calls.is_empty());
    assert!(!d.join(ab::STATE).exists());
    assert!(!d.join(ab::EVENTS).exists());
}

fn probe(d: &Path, agent: &str, seen: &str, resets: &str) {
    fs::write(
        crate::store::ledger_dir(d).join(format!("probe-{agent}.jsonl")),
        format!(
            "{{\"event\":\"probe\",\"window\":\"weekly\",\"agent\":\"{agent}\",\"used_pct\":5,\"ts\":\"{seen}\",\"resets_at\":\"{resets}\"}}\n"
        ),
    )
    .unwrap();
}

#[test]
fn tune_due_at_reset_before_the_next_probe_is_light_and_runs_once() {
    let d = due_at_reset();
    let mut f = Fake::new(1.0, 1.0, 0.2);
    let o = opts(None, None, false, "2026-12-03T00:00:00Z");
    let doc = run_tune(&d, &mut f, &o);
    assert_eq!(doc["rows"][0]["action"], "recalibrated");
    assert_eq!(doc["rows"][0]["tier_changed"], false);
    assert!(doc["rows"][0]["tune"]["probation"].is_null());
    assert_eq!(run_tune(&d, &mut f, &o)["rows"][0]["action"], "not due");
    // The current tier (T2) is measured, then the tier above; T1 fails.
    assert_eq!(f.calls, ["T2-v1", "T1-v1"]);
}

fn due_at_reset() -> PathBuf {
    let d = tmp();
    ab::save_state(
        &d,
        &json!({"agents":{"Codex":{"tune":{
            "model":"m", "tier":"T2", "status":"graduated", "calibrated_at":"2026-12-01"
        }}}}),
    )
    .unwrap();
    probe(&d, "Codex", "2026-12-02T00:00:00Z", "2026-12-03T00:00:00Z");
    d
}

#[test]
fn tune_due_tier_change_before_the_next_probe_starts_five_run_probation() {
    let d = due_at_reset();
    let mut f = Fake::new(1.0, 0.2, 0.1);
    run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["status"], "probation");
    assert_eq!(t["tier"], "T3");
    assert_eq!(t["probation"]["need"], 5);
    assert_eq!(t["probation"]["since"], "2026-12-03T01:00:00Z");
}

fn due_at(tier: &str) -> PathBuf {
    let d = tmp();
    ab::save_state(
        &d,
        &json!({"agents":{"Codex":{"tune":{
            "model":"m", "tier":tier, "status":"graduated", "calibrated_at":"2026-12-01"
        }}}}),
    )
    .unwrap();
    probe(&d, "Codex", "2026-12-02T00:00:00Z", "2026-12-03T00:00:00Z");
    d
}

#[test]
fn recalibration_promotes_when_both_tiers_are_high() {
    // Old tier T3; T3 37 of 40 and T2 36 of 40 tasks: promoted to T2. The
    // interval-overlap rule of bedfe40 held it at T3.
    let d = due_at("T3");
    let mut f = Fake::new(37.0 / 40.0, 36.0 / 40.0, 0.0);
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
    let row = &doc["rows"][0];
    assert_eq!(row["tier_changed"], true, "{doc}");
    assert_eq!(f.calls, ["T3-v1", "T2-v1"]);
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["tier"], "T2");
    assert_eq!(t["probation"]["need"], tune::SHORT_PROBATION);
}

#[test]
fn recalibration_demotes_a_failing_tier_even_when_all_tiers_are_low() {
    // At T1 scoring 0.2 everywhere: T1 fails, so it drops a tier.
    let d = due_at("T1");
    let mut f = Fake::new(0.2, 0.2, 0.2);
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
    assert_eq!(doc["rows"][0]["tier_changed"], true, "{doc}");
    assert_eq!(f.calls, ["T1-v1"]);
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["tier"], "T2");
    // Unresolved (0.65 at T1): nothing moves, the outcome is recorded.
    let d = due_at("T1");
    let mut f = Fake::new(1.0, 1.0, 26.0 / 40.0);
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
    assert_eq!(doc["rows"][0]["tier_changed"], false, "{doc}");
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["tier"], "T1");
    assert_eq!(t["results"][0]["outcome"], "unresolved");
}

#[test]
fn recalibration_always_measures_the_current_tier() {
    for (tier, first) in [("T3", "T3-v1"), ("T2", "T2-v1"), ("T1", "T1-v1")] {
        let d = due_at(tier);
        let mut f = Fake::new(0.0, 0.0, 0.0);
        run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
        assert_eq!(f.calls.first().map(String::as_str), Some(first), "{tier}");
    }
}

#[test]
fn recalibration_reversing_last_cycles_move_needs_two_cycles() {
    let d = tmp();
    ab::save_state(
        &d,
        &json!({"agents":{"Codex":{"tune":{
            "model":"m", "tier":"T2", "status":"graduated", "calibrated_at":"2026-12-01",
            "last_move":"up"
        }}}}),
    )
    .unwrap();
    probe(&d, "Codex", "2026-12-02T00:00:00Z", "2026-12-03T00:00:00Z");
    let mut f = Fake::new(0.1, 0.1, 0.1);
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
    assert_eq!(doc["rows"][0]["tier_change_held"], true, "{doc}");
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["tier"], "T2");
    assert_eq!(t["pending_move"], "down");
    // The next cycle says the same: now it moves.
    probe(&d, "Codex", "2026-12-09T00:00:00Z", "2026-12-10T00:00:00Z");
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-10T01:00:00Z"));
    assert_eq!(doc["rows"][0]["tier_changed"], true, "{doc}");
    assert_eq!(
        ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"]["tier"],
        "T3"
    );
}

#[test]
fn tune_due_retunes_the_latest_run_model_across_offsets() {
    let d = due_at_reset();
    let events = [
        json!({"event":"start", "agent":"Codex", "model":"new", "ts":"2026-12-02T20:00:00-08:00"}),
        json!({"event":"end", "agent":"Codex", "model":"m", "ts":"2026-12-03T01:00:00Z"}),
    ];
    let mut f = Fake::new(1.0, 0.2, 0.1);
    let o = opts(None, None, false, "2026-12-03T05:00:00Z");
    quota(&d, o.now);
    let records = crate::report::hourly::read_records(&d).unwrap_or_default();
    let doc = approved_run(&d, &events, &records, &mut f, &o).unwrap();
    assert_eq!(
        doc["retune"],
        json!([{"agent":"Codex","was":"m","now":"new"}])
    );
    assert_eq!(doc["rows"][0]["tune"]["probation"]["need"], 10);
}

#[test]
fn tune_due_lists_never_calibrated_agent_even_without_a_model() {
    let d = tmp();
    let mut f = Fake::new(1.0, 0.2, 0.1);
    let o = opts(None, None, false, "2026-12-03T05:00:00Z");
    let events = [json!({"event":"start", "agent":"codex"})];
    let doc = tune::run_on(&d, &events, &[], &mut f, &o).unwrap();
    assert_eq!(doc["rows"][0]["agent"], "Codex");
    assert_eq!(doc["rows"][0]["why"], "never tuned");
    assert_eq!(doc["rows"][0]["action"], "needs model");
    assert!(f.calls.is_empty());
}

#[test]
fn tune_all_due_recalibrates_after_a_quota_reset_and_retunes_on_a_new_model() {
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 0.2);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    // Codex reset on 12-03 (after its calibration), Claude's on 11-30 (before).
    probe(&d, "Codex", "2026-12-04T00:00:00Z", "2026-12-10T00:00:00Z");
    probe(&d, "Claude", "2026-12-04T00:00:00Z", "2026-12-07T00:00:00Z");
    f.calls.clear();
    f.rates.insert("T2-v1".into(), 0.3);
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-04T01:00:00Z"));
    let row = |a: &str| {
        doc["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["agent"] == a)
            .unwrap()
            .clone()
    };
    assert_eq!(row("Claude")["action"], "not due", "{doc}");
    assert_eq!(row("Codex")["action"], "recalibrated", "{doc}");
    assert_eq!(row("Codex")["tier_changed"], true);
    assert_eq!(
        f.calls,
        ["T2-v1"],
        "light pass: the current tier, which failed"
    );
    let a = &ab::load_state(&d).unwrap()["agents"]["Codex"];
    assert_eq!(a["tune"]["tier"], "T3");
    assert_eq!(a["tune"]["probation"]["need"], tune::SHORT_PROBATION);
    assert_eq!(a["tune"]["role"], "coder");
    assert_eq!(a["tune"]["calibrated_at"], "2026-12-04T01:00:00Z");
    // Once recalibrated it is not due again until the next reset.
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-05T00:00:00Z"));
    assert!(
        doc["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["action"] == "not due"),
        "{doc}"
    );
    // A new model in the run records: listed as re-tune and tuned in full.
    fs::write(
        crate::store::ledger_dir(&d).join("new.jsonl"),
        "{\"event\":\"end\",\"run_id\":\"z\",\"agent\":\"claude\",\"model\":\"m2\",\"ts\":\"2026-12-05T00:00:00Z\"}\n",
    )
    .unwrap();
    let dry = run_tune(&d, &mut f, &opts(None, None, true, "2026-12-05T01:00:00Z"));
    assert_eq!(dry["retune"][0]["agent"], "Claude");
    assert_eq!(dry["retune"][0]["now"], "m2");
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-05T01:00:00Z"));
    let r = doc["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent"] == "Claude")
        .unwrap()
        .clone();
    assert_eq!(
        (r["action"].clone(), r["why"].clone()),
        (json!("calibrated"), json!("model changed"))
    );
    let st = ab::load_state(&d).unwrap();
    assert_eq!(st["agents"]["Claude"]["tune"]["model"], "m2");
    assert_eq!(
        st["agents"]["Claude"]["tune"]["probation"]["need"],
        tune::PROBATION_RUNS
    );
    let s = tune::summary(&d);
    assert_eq!(s["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn calibration_suites_compile_real_templates_without_answers_or_hidden_tests() {
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    // Textbook exercises a model may have memorised.
    let classics = [
        "fizzbuzz",
        "fib",
        "factorial",
        "palindrome",
        "anagram",
        "two_sum",
        "roman",
        "gcd",
        "prime",
        "binary_search",
        "reverse",
        "leap",
        "merge",
        "sort",
    ];
    for (name, lang, file, min) in [
        // About 20 each, so a template's 3 trials give 60 attempts per suite.
        ("calibration", "python", "solution.py", 20),
        ("calibration-rust", "rust", "solution.rs", 20),
    ] {
        let s = crate::bench::suite(name).unwrap();
        assert_eq!(s["suite"], name);
        assert!(s["version"].as_u64().is_some());
        let tasks = s["tasks"].as_array().unwrap();
        assert!((min..=40).contains(&tasks.len()), "{name}");
        let mut ids = std::collections::BTreeSet::new();
        for t in tasks {
            let id = t["id"].as_str().unwrap();
            assert!(ids.insert(id));
            assert_eq!(t["language"], lang);
            assert!(
                !classics.iter().any(|c| id.contains(c)),
                "{id} is a classic"
            );
            let (answer, snap) = (
                t["answer"].as_str().unwrap(),
                t["snapshot"].as_str().unwrap(),
            );
            assert_ne!(snap, answer);
            let checks: Vec<&str> = t["checks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap())
                .collect();
            assert!(!checks.is_empty());
            let example = t["example"].as_str().unwrap();
            assert!(
                !checks.contains(&example),
                "{id}: the example is not a hidden check"
            );
            let work = tmp();
            fs::write(work.join(file), snap).unwrap();
            let (test, text) = crate::bench::example_test(t).unwrap();
            fs::write(work.join(test), text).unwrap();
            for tpl in ["T1-v1", "T2-v1", "T3-v1"] {
                let p = crate::bench::attempt_prompt(t, file, Some(tpl), &work).unwrap();
                let body = ab::template_by_id(tpl).unwrap().body;
                let marker = body
                    .lines()
                    .find(|l| l.len() > 12 && !l.contains("{{"))
                    .unwrap_or("");
                assert!(p.contains(marker), "{id} {tpl}: the real template's text");
                assert!(p.contains(t["task"].as_str().unwrap()));
                assert_eq!(
                    p.contains(snap.trim_end()),
                    tpl != "T1-v1",
                    "{id} {tpl}: T2/T3 inline the file"
                );
                assert_eq!(
                    p.contains(example),
                    tpl != "T1-v1",
                    "{id} {tpl}: and the visible test"
                );
                assert!(
                    !compact(&p).contains(&compact(answer)),
                    "{id} {tpl}: answer shown"
                );
                for c in &checks {
                    assert!(!p.contains(c), "{id} {tpl}: hidden test shown");
                }
            }
            fs::remove_dir_all(&work).unwrap();
        }
    }
    assert!(crate::bench::suite("nope").is_none());
    assert_eq!(
        tune::pass_rate(&json!({"attempts": [{"pass": true}, {"pass": false}]})),
        (0.5, 2)
    );
    assert_eq!(tune::pool("Qwen-OR"), Some("OpenRouter"));
}

#[test]
fn calibration_runs_both_suites_with_three_trials_and_the_model() {
    let a = tune::bench_args(
        Path::new("r"),
        "Grok",
        "grok-4.7",
        "calibration-rust",
        "T2-v1",
    );
    let a: Vec<String> = a.iter().map(|s| s.to_string_lossy().into_owned()).collect();
    let after = |k: &str| a[a.iter().position(|x| x == k).unwrap() + 1].clone();
    assert_eq!(after("--trials"), "3");
    const { assert!(crate::bench::CALIBRATION_TRIALS >= 3) };
    assert_eq!(after("--model"), "grok-4.7");
    assert_eq!(after("--suite"), "calibration-rust");
    assert_eq!(after("--template"), "T2-v1");
    assert_eq!(after("--timeout"), tune::CALIBRATION_TIMEOUT_S.to_string());
    assert!(
        a.iter().all(|x| x != "--"),
        "the agent's own launch, not a command"
    );
    assert_eq!(
        crate::bench::CALIBRATION_SUITES,
        ["calibration-rust", "calibration-t3-py"]
    );
    assert_eq!(
        crate::bench::tier_suites(Tier::T3),
        crate::bench::CALIBRATION_SUITES
    );
}

/// A runner whose first `n` attempts of 20 tasks x 3 trials the harness spoiled.
struct Spoiled(usize);
impl tune::Runner for Spoiled {
    fn calibrate(&mut self, _: &str, _: &str, _: &str) -> io::Result<Value> {
        Ok(spoiled(self.0))
    }
}

fn spoiled(n: usize) -> Value {
    let attempts: Vec<Value> = (0..60)
        .map(|i| {
            json!({"task": format!("t{}", i / 3), "trial": i % 3 + 1, "pass": true,
                   "harness": if i < n { json!("tui") } else { Value::Null }})
        })
        .collect();
    json!({"attempts": attempts})
}

#[test]
fn a_pass_with_too_many_harness_errors_is_void() {
    // Spoiled attempts spread over tasks so each keeps 2 judged trials.
    let spread = |n: usize| {
        let mut doc = spoiled(0);
        for k in 0..n {
            doc["attempts"][k * 3]["harness"] = json!("timeout");
        }
        doc
    };
    assert!(tune::check_judged(&spread(6), "x").is_ok(), "6 of 60");
    let err = tune::check_judged(&spread(7), "x").unwrap_err();
    assert!(err.to_string().contains("7 of 60"), "{err}");
    // One task with a single judged trial voids it too.
    let mut doc = spoiled(0);
    doc["attempts"][0]["harness"] = json!("launch");
    doc["attempts"][1]["harness"] = json!("launch");
    assert!(
        tune::check_judged(&doc, "x")
            .unwrap_err()
            .to_string()
            .contains("1 judged trials")
    );
    // Through a pass: void, nothing calibrated, but the spend is kept.
    let d = tmp();
    let err = try_tune(
        &d,
        &mut Spoiled(60),
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("void"), "{err}");
    assert!(ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"].is_null());
    let recs = ab::read_ledger_from(&fs::read_to_string(d.join(tune::COST_LEDGER)).unwrap());
    assert_eq!(recs[1]["attempts"], 60);
    assert_eq!(recs[1]["harness"]["tui"], 60);
}

#[test]
fn calibration_noise_cannot_freeze_the_controller() {
    for best in [
        vec![(Tier::T3, 0.8), (Tier::T2, 0.8), (Tier::T1, 0.75)],
        vec![(Tier::T3, 0.9), (Tier::T2, 0.7)],
        vec![(Tier::T3, 0.5)],
        vec![],
    ] {
        let g = tune::gains(&best);
        assert_eq!(
            (
                g["kp"].as_f64(),
                g["ki"].as_f64(),
                g["kd"].as_f64(),
                g["scale"].as_f64()
            ),
            (Some(pid::KP), Some(pid::KI), Some(pid::KD), Some(1.0)),
            "{best:?}"
        );
    }
}

#[test]
fn calibration_spend_is_written_to_the_ledger_as_orchestration() {
    let d = tmp();
    let mut f = Fake::new(1.0, 0.8, 0.3);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Claude"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    let recs = ab::read_ledger_from(&fs::read_to_string(d.join(tune::COST_LEDGER)).unwrap());
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0]["event"], "task-start");
    let end = &recs[1];
    assert_eq!(end["event"], "task-end");
    assert_eq!(end["role"], "orchestration");
    assert_eq!(end["run_id"], recs[0]["run_id"]);
    assert_eq!(end["result"], "calibration");
    // Three tiers of 120 attempts: 70 in + 30 out tokens and $0.01 each.
    assert_eq!(end["tokens"]["in"], 3 * 120 * 70);
    assert_eq!(end["tokens"]["out"], 3 * 120 * 30);
    assert!((end["usd"].as_f64().unwrap() - 3.6).abs() < 1e-9);
    let st = ab::load_state(&d).unwrap();
    assert_eq!(st["agents"]["Claude"]["tune"]["cost"]["attempts"], 360);
    // A dry run spends nothing and writes nothing.
    let d = tmp();
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), true, "2026-12-01T00:00:00Z"),
    );
    assert!(!d.join(tune::COST_LEDGER).exists());
    // The ledger database files it under orchestration.
    let d2 = tmp();
    run_tune(
        &d2,
        &mut Fake::new(1.0, 0.8, 0.3),
        &opts(Some("Claude"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    crate::ledger::db::build(&d2).unwrap();
    let conn = rusqlite::Connection::open(crate::store::ledger_db(&d2)).unwrap();
    let (role, out): (String, i64) = conn
        .query_row("SELECT role, tokens_out FROM orchestration", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((role.as_str(), out), ("orchestration", 10800));
}

// ---- Fable lock-down (docs/tuning-notes.md, 2026-12-18) ----

#[test]
fn tune_real_pass_without_the_owners_token_calls_no_runner() {
    let d = tmp();
    let o = opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z");
    quota(&d, o.now);
    let records = crate::report::hourly::read_records(&d).unwrap_or_default();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    // No token.
    let err = tune::run_on(&d, &[], &records, &mut f, &o).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(f.calls.is_empty());
    // A token for a different plan (another agent) does not approve this one.
    let other = opts(Some("Claude"), Some("m"), true, "2026-12-01T00:00:00Z");
    let t = tune::run_on(&d, &[], &records, &mut f, &other).unwrap()["approval_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let o2 = tune::Opts {
        approved: Some(&t),
        ..o
    };
    assert!(tune::run_on(&d, &[], &records, &mut f, &o2).is_err());
    assert!(f.calls.is_empty());
    // The right token, older than 24 h, is refused too.
    let dry = tune::Opts { dry_run: true, ..o };
    let plan = tune::run_on(&d, &[], &records, &mut f, &dry).unwrap()["plan"].clone();
    let old = tune::plan_token(&plan, o.now.timestamp() - tune::APPROVAL_TTL_S - 1);
    let o3 = tune::Opts {
        approved: Some(&old),
        ..o
    };
    assert!(tune::run_on(&d, &[], &records, &mut f, &o3).is_err());
    assert!(f.calls.is_empty());
    assert!(!d.join(ab::STATE).exists());
    // The dry run's own token runs it, and the approval is logged.
    let dry = tune::Opts { dry_run: true, ..o };
    let plan = tune::run_on(&d, &[], &records, &mut f, &dry).unwrap();
    assert_eq!(plan["plan"]["calibrations"][0]["agent"], "Codex");
    assert!(
        plan["plan"]["calibrations"][0]["attempts"]
            .as_u64()
            .is_some()
    );
    let tok = plan["approval_token"].as_str().unwrap().to_owned();
    let ok = tune::Opts {
        approved: Some(&tok),
        ..o
    };
    tune::run_on(&d, &[], &records, &mut f, &ok).unwrap();
    assert!(!f.calls.is_empty());
    let ev = ab::read_ledger_from(&fs::read_to_string(d.join(ab::EVENTS)).unwrap());
    assert!(
        ev.iter()
            .any(|e| e["event"] == "tune_approved" && e["token"] == tok.as_str())
    );
}

#[test]
fn tune_cli_is_a_dry_run_without_a_token() {
    let d = tmp();
    let out = execute_tune_cmd(
        ["--agent", "Codex", "--model", "m", "--root"]
            .iter()
            .map(OsString::from)
            .chain([d.clone().into_os_string()])
            .collect(),
    );
    // No quota reading: refused in the plan, and nothing dispatched or written.
    let doc: Value = serde_json::from_str(&out.unwrap()).unwrap();
    assert_eq!(doc["dry_run"], true, "{doc}");
    assert!(!d.join(ab::STATE).exists());
}

#[test]
fn ignore_off_calibrates_a_held_agent_only_with_agent_and_records_it() {
    let d = tmp();
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    let off = "{\"Codex\":\"2027-01-01\"}";
    fs::write(crate::store::config(&d, "off.json"), off).unwrap();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    let o = tune::Opts {
        ignore_off: true,
        ..opts(Some("Codex"), Some("m"), true, "2026-12-03T00:00:00Z")
    };
    let doc = run_tune(&d, &mut f, &o);
    assert_eq!(doc["plan"]["ignore_off"], true, "{doc}");
    assert!(
        doc["plan"]["refused"].as_array().unwrap().is_empty(),
        "{doc}"
    );
    assert!(doc["approval_token"].is_string(), "{doc}");
    // The plan without the override differs, so its token cannot be reused.
    let plain = run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), true, "2026-12-03T00:00:00Z"),
    );
    assert_eq!(plain["plan"]["ignore_off"], false, "{plain}");
    assert!(plain["approval_token"].is_null(), "{plain}");
    // A real pass calibrates, and off.json itself is left as it was.
    let o = tune::Opts {
        dry_run: false,
        ..o
    };
    let doc = run_tune(&d, &mut f, &o);
    assert_eq!(doc["rows"][0]["action"], "calibrated", "{doc}");
    assert!(!f.calls.is_empty());
    assert_eq!(
        fs::read_to_string(crate::store::config(&d, "off.json")).unwrap(),
        off
    );
    // --all --due never honours it.
    let d = due_at("T2");
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    fs::write(crate::store::config(&d, "off.json"), off).unwrap();
    let mut g = Fake::new(1.0, 1.0, 1.0);
    let o = tune::Opts {
        ignore_off: true,
        ..opts(None, None, false, "2026-12-03T01:00:00Z")
    };
    let doc = run_tune(&d, &mut g, &o);
    assert_eq!(doc["rows"][0]["action"], "refused", "{doc}");
    assert!(g.calls.is_empty());
}

#[test]
fn tune_refuses_agents_held_in_off_json() {
    let d = tmp();
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    fs::write(
        crate::store::config(&d, "off.json"),
        "{\"Codex\":\"2027-01-01\"}",
    )
    .unwrap();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    // --agent on an untuned agent.
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-03T00:00:00Z"),
    );
    assert_eq!(doc["rows"][0]["action"], "refused", "{doc}");
    assert!(f.calls.is_empty());
    // A tuned agent, through --all --due after its reset.
    let d = due_at("T2");
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    fs::write(
        crate::store::config(&d, "off.json"),
        "{\"Codex\":\"2027-01-01\"}",
    )
    .unwrap();
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-03T01:00:00Z"));
    assert_eq!(doc["rows"][0]["action"], "refused", "{doc}");
    assert!(f.calls.is_empty());
    // And --agent on that tuned agent with a new model.
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m2"), false, "2026-12-03T02:00:00Z"),
    );
    assert_eq!(doc["rows"][0]["action"], "refused", "{doc}");
    assert!(f.calls.is_empty());
}

#[test]
fn tune_refuses_below_the_quota_margin() {
    let d = tmp();
    probe(&d, "Codex", "2026-12-02T00:00:00Z", "2026-12-08T00:00:00Z");
    fs::write(
        crate::store::ledger_dir(&d).join("probe-Codex.jsonl"),
        "{\"event\":\"probe\",\"window\":\"weekly\",\"agent\":\"Codex\",\"used_pct\":51,\"ts\":\"2026-12-02T00:00:00Z\",\"resets_at\":\"2026-12-08T00:00:00Z\"}\n",
    )
    .unwrap();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    let doc = run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-03T00:00:00Z"),
    );
    assert_eq!(doc["rows"][0]["action"], "refused", "{doc}");
    assert!(doc["rows"][0]["refused"].as_str().unwrap().contains("51%"));
    assert!(f.calls.is_empty());
    // 5% used, but a later probe failed: no fresh figure to start on.
    probe(&d, "Codex", "2026-12-02T00:00:00Z", "2026-12-08T00:00:00Z");
    let failed = crate::store::ledger_dir(&d).join("failed.jsonl");
    for (at, action) in [
        ("2026-12-02T12:00:00Z", "refused"),
        ("2026-12-01T12:00:00Z", "calibrated"),
    ] {
        let line = json!({"event":"probe","window":"weekly","agent":"Codex",
            "failed":"refused","ts":at});
        fs::write(&failed, format!("{line}\n")).unwrap();
        let o = opts(Some("Codex"), Some("m"), false, "2026-12-03T00:00:00Z");
        let doc = run_tune(&d, &mut f, &o);
        assert_eq!(doc["rows"][0]["action"], action, "{doc}");
        assert_eq!(f.calls.is_empty(), action == "refused");
    }
    f.calls.clear();
    // No reading at all: refused as unknown.
    let d = tmp();
    let o = opts(Some("Codex"), Some("m"), true, "2026-12-03T00:00:00Z");
    let doc = tune::run_on(&d, &[], &[], &mut f, &o).unwrap();
    assert_eq!(doc["rows"][0]["action"], "refused", "{doc}");
}

#[test]
fn calibration_stops_at_the_spend_cap() {
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    // $0.01 x 120 attempts = $1.20 on the first tier, over a $0.50 cap.
    let o = tune::Opts {
        max_usd: 0.5,
        ..opts(Some("Qwen-OR"), Some("q"), false, "2026-12-01T00:00:00Z")
    };
    let err = try_tune(&d, &mut f, &o).unwrap_err();
    assert!(err.to_string().contains("spend cap"), "{err}");
    assert_eq!(f.calls.len(), 1, "nothing launched after the cap");
    let state = ab::load_state(&d).unwrap();
    let a = &state["agents"]["Qwen-OR"];
    let t = &a["tune"];
    assert_eq!(t["status"], "partial");
    assert_eq!(t["partial"], true);
    assert_eq!(t["reason"], err.to_string());
    assert_eq!(t["cost"]["attempts"], 120);
    assert_eq!(t["results"][0]["attempts_judged"], 120);
    assert_eq!(
        t["measurements"][0]["attempts"].as_array().unwrap().len(),
        120
    );
    assert!(t["probation"].is_null() && a["tier"].is_null());
    assert!(tune_events(&d).iter().any(|e| e["action"] == "partial"));
    let dry = tune::Opts { dry_run: true, ..o };
    assert_eq!(
        run_tune(&d, &mut f, &dry)["rows"][0]["action"],
        "would calibrate"
    );
    let recs = ab::read_ledger_from(&fs::read_to_string(d.join(tune::COST_LEDGER)).unwrap());
    assert!((recs[1]["usd"].as_f64().unwrap() - 1.2).abs() < 1e-9);
    // Unknown cost counts at the per-attempt maximum.
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    f.usd = None;
    let o = tune::Opts {
        max_usd: 5.0,
        ..opts(Some("Qwen-OR"), Some("q"), false, "2026-12-01T00:00:00Z")
    };
    assert!(try_tune(&d, &mut f, &o).is_err());
    assert_eq!(f.calls.len(), 1);
}

#[test]
fn spend_is_recorded_when_the_pass_fails() {
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    f.fail_on = Some("T2-v1".into());
    let err = try_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("runner failed"));
    let state = ab::load_state(&d).unwrap();
    let t = &state["agents"]["Codex"]["tune"];
    assert_eq!(t["status"], "partial");
    assert_eq!(t["results"][0]["template"], "T3-v1");
    assert_eq!(t["results"][0]["attempts_judged"], 120);
    let recs = ab::read_ledger_from(&fs::read_to_string(d.join(tune::COST_LEDGER)).unwrap());
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[1]["attempts"], 120, "the T3 template's attempts");
    assert!(recs[1]["error"].as_str().unwrap().contains("runner failed"));
}

/// Fails every calibration of one agent.
struct FailFor(&'static str, Fake);
impl tune::Runner for FailFor {
    fn calibrate(&mut self, agent: &str, model: &str, t: &str) -> io::Result<Value> {
        if agent == self.0 {
            return Err(io::Error::other("this agent's CLI broke"));
        }
        self.1.calibrate(agent, model, t)
    }
}

#[test]
fn an_error_on_one_agent_keeps_the_others() {
    let d = tmp();
    fs::write(
        crate::store::ledger_dir(&d).join("runs.jsonl"),
        "{\"event\":\"end\",\"run_id\":\"a\",\"agent\":\"Claude\",\"model\":\"c\",\"ts\":\"2026-12-01T00:00:00Z\"}\n\
         {\"event\":\"end\",\"run_id\":\"b\",\"agent\":\"Codex\",\"model\":\"x\",\"ts\":\"2026-12-01T00:00:00Z\"}\n",
    )
    .unwrap();
    let mut f = FailFor("Codex", Fake::new(1.0, 1.0, 1.0));
    let err = try_tune(&d, &mut f, &opts(None, None, false, "2026-12-02T00:00:00Z")).unwrap_err();
    assert!(err.to_string().contains("broke"));
    let st = ab::load_state(&d).unwrap();
    assert_eq!(st["agents"]["Claude"]["tune"]["model"], "c", "Claude kept");
    assert!(st["agents"]["Codex"]["tune"].is_null());
    assert!(tune_events(&d).iter().any(|e| e["agent"] == "Claude"));
}

/// A scanner or a backup may hold the state file, or the temporary file about
/// to replace it, for a moment: Windows then refuses with a sharing violation.
#[cfg(windows)]
#[test]
fn state_waits_for_a_file_another_program_holds() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = tmp();
    ab::save_state(&d, &json!({"agents": {}, "n": 1})).unwrap();
    let hold = || {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(d.join(ab::STATE))
            .unwrap()
    };
    let release = |f: fs::File| {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            drop(f);
        })
    };
    let waiting = release(hold());
    assert_eq!(ab::load_state(&d).unwrap()["n"], 1);
    waiting.join().unwrap();
    let waiting = release(hold());
    ab::save_state(&d, &json!({"agents": {}, "n": 2})).unwrap();
    waiting.join().unwrap();
    assert_eq!(ab::load_state(&d).unwrap()["n"], 2);
}

#[test]
fn state_survives_two_concurrent_savers() {
    let d = tmp();
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let d = d.clone();
            std::thread::spawn(move || {
                for i in 0..50 {
                    let pad = "x".repeat((t * 50 + i) * 7 % 900);
                    ab::save_state(&d, &json!({"agents": {}, "t": t, "i": i, "pad": pad})).unwrap();
                    ab::load_state(&d).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    // Read-modify-write under the lock loses no update.
    ab::save_state(&d, &json!({"agents": {}, "n": 0})).unwrap();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let d = d.clone();
            std::thread::spawn(move || {
                for _ in 0..25 {
                    ab::update_state(&d, |s| {
                        s["n"] = json!(s["n"].as_u64().unwrap() + 1);
                        Ok(())
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(ab::load_state(&d).unwrap()["n"], 200);
    let leftovers: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn a_broken_state_file_stops_tune_and_is_kept() {
    let d = tmp();
    let broken = "{\"agents\": {}}\n{\"agents\": {\"x\": 1}}\n";
    fs::write(d.join(ab::STATE), broken).unwrap();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    let err = try_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("trailing characters"), "{err}");
    assert!(f.calls.is_empty());
    assert_eq!(
        fs::read_to_string(d.join(ab::STATE)).unwrap(),
        broken,
        "never replaced"
    );
    let kept = fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with("tuning-state.json.broken-")
    });
    assert!(kept);
}

#[test]
fn placement_uses_the_interval_not_the_point() {
    use tune::Outcome::*;
    assert_eq!(tune::decide(28, 40, 0.7), Unresolved, "0.70 is not a pass");
    assert_eq!(tune::decide(30, 40, 0.7), Unresolved);
    assert_eq!(tune::decide(31, 40, 0.7), Pass);
    assert_eq!(tune::decide(20, 40, 0.7), Fail);
    // Through a calibration: 28 of 40 at T3 stays at T3 and climbs no further.
    let d = tmp();
    let mut f = Fake::new(28.0 / 40.0, 1.0, 1.0);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(f.calls, ["T3-v1"]);
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["tier"], "T3");
    assert_eq!(t["results"][0]["outcome"], "unresolved");
    let d = tmp();
    let mut f = Fake::new(31.0 / 40.0, 0.0, 0.0);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(f.calls, ["T3-v1", "T2-v1"], "31 of 40 climbs");
}

#[test]
fn trials_of_one_task_count_once() {
    let doc = tasks_doc("T3-v1", 3, 3, None);
    assert_eq!(doc["attempts"].as_array().unwrap().len(), 9);
    assert_eq!(tune::task_rate(&doc), (3, 3));
    // A task passes on 2 of 3 trials, fails on 1 of 3.
    let mut doc = tasks_doc("T3-v1", 2, 2, None);
    doc["attempts"][0]["pass"] = json!(false);
    doc["attempts"][3]["pass"] = json!(false);
    doc["attempts"][4]["pass"] = json!(false);
    assert_eq!(tune::task_rate(&doc), (1, 2));
}

#[test]
fn a_true_seventy_agent_rarely_climbs() {
    // 2,000 seeded agents whose tasks pass at 0.70: the climb rule (pass =
    // the low end at the setpoint less 0.10, on 40 tasks) lets few through.
    let mut rng = Rng(20_261_218);
    let runs = 2000;
    let climbed = (0..runs)
        .filter(|_| {
            let k = (0..40).filter(|_| rng.next() < 0.70).count();
            tune::decide(k, 40, 0.7) == tune::Outcome::Pass
        })
        .count();
    let share = climbed as f64 / runs as f64;
    assert!(share < 0.30, "{share}");
    // And a true-0.85 agent climbs most of the time.
    let climbed = (0..runs)
        .filter(|_| {
            let k = (0..40).filter(|_| rng.next() < 0.85).count();
            tune::decide(k, 40, 0.7) == tune::Outcome::Pass
        })
        .count();
    assert!(climbed as f64 / runs as f64 > 0.85);
}

#[test]
fn a_tier_is_reached_only_on_its_own_set() {
    // Perfect everywhere, but no T2 set: it cannot be placed above T3.
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    f.no_set = vec![Tier::T2, Tier::T1];
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(f.calls, ["T3-v1"]);
    let t = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"];
    assert_eq!(t["tier"], "T3");
    assert_eq!(t["results"][1]["outcome"], "no set");
    // 1.0 on T3, 0.0 on T1: below T1.
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 0.0);
    run_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    );
    assert_eq!(
        ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"]["tier"],
        "T2"
    );
    // The real runner: every tier has its own set.
    for t in [Tier::T3, Tier::T2, Tier::T1] {
        assert!(!crate::bench::tier_suites(t).is_empty());
    }
}

#[test]
fn calibration_sets_match_their_tier() {
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    for tier in [Tier::T3, Tier::T2, Tier::T1] {
        let tasks: Vec<Value> = crate::bench::tier_suites(tier)
            .iter()
            .flat_map(|s| {
                crate::bench::suite(s).unwrap()["tasks"]
                    .as_array()
                    .unwrap()
                    .clone()
            })
            .collect();
        assert!(tasks.len() >= 20, "{}: {} tasks", tier.name(), tasks.len());
        let rust = tasks
            .iter()
            .filter(|t| matches!(t["language"].as_str(), Some("rust" | "shell")))
            .count();
        assert!(
            rust * 10 >= tasks.len() * 7,
            "{}: {rust} of {}",
            tier.name(),
            tasks.len()
        );
        for t in &tasks {
            let id = t["id"].as_str().unwrap().to_owned();
            let lang = t["language"].as_str().unwrap().to_owned();
            if let Some(other) = ids.insert(id.clone(), lang.clone()) {
                assert_eq!(other, lang, "{id} repeated across languages");
            }
            let lines = t["snapshot"].as_str().unwrap().lines().count();
            let files = 1 + t["files"].as_object().map_or(0, serde_json::Map::len);
            match tier {
                Tier::T1 => assert!(files >= 3, "{id}: T1 tasks span 3+ files"),
                Tier::T2 => assert!(lines >= 150, "{id}: T2 files are 150+ lines"),
                Tier::T3 => {}
            }
        }
    }
}

#[test]
fn calibration_refuses_an_unverified_suite() {
    for t in [Tier::T3, Tier::T2, Tier::T1] {
        for s in crate::bench::tier_suites(t) {
            crate::bench::check_verified(s).unwrap();
        }
    }
    // The Python practice suite was never verified (8 examples pass on the snapshot).
    assert!(crate::bench::check_verified("calibration").is_err());
    // Any edit changes the hash.
    let mut s = crate::bench::suite("calibration-rust").unwrap();
    let before = crate::bench::suite_hash(&s);
    s["tasks"][0]["example"] = json!("assert!(true);");
    assert_ne!(crate::bench::suite_hash(&s), before);
}

/// A runner whose preflight fails (a logged-out CLI).
struct LoggedOut(Fake);
impl tune::Runner for LoggedOut {
    fn calibrate(&mut self, a: &str, m: &str, t: &str) -> io::Result<Value> {
        self.0.calibrate(a, m, t)
    }
    fn preflight(&self, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::other("preflight: not logged in"))
    }
}

#[test]
fn preflight_fails_before_any_attempt() {
    let d = tmp();
    let mut f = LoggedOut(Fake::new(1.0, 1.0, 1.0));
    let err = try_tune(
        &d,
        &mut f,
        &opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("preflight"));
    assert!(f.0.calls.is_empty());
    assert!(!d.join(tune::COST_LEDGER).exists());
}

/// A Codex-like runner with an effort lever: at each effort, a task passes
/// while its difficulty is under that effort's edge.
struct Lever(Fake, Vec<String>);
impl tune::Runner for Lever {
    fn calibrate(&mut self, a: &str, m: &str, t: &str) -> io::Result<Value> {
        self.0.calibrate(a, m, t)
    }
    fn calibrate_effort(&mut self, _: &str, _: &str, _: &str, effort: &str) -> io::Result<Value> {
        self.1.push(effort.to_owned());
        let edge = match effort {
            "low" => 0.3,
            "medium" => 0.6,
            _ => 2.0,
        };
        let attempts: Vec<Value> = (0..120)
            .flat_map(|i| {
                let d = f64::from(i) / 120.0;
                (1..=3).map(move |trial| {
                    json!({"task": format!("d{i}"), "trial": trial, "difficulty": d,
                           "pass": d < edge, "usd": 0.0})
                })
            })
            .collect();
        Ok(json!({"attempts": attempts}))
    }
    fn has_set(&self, t: Tier) -> bool {
        self.0.has_set(t)
    }
}

#[test]
fn the_effort_sweep_finds_the_cutoffs_and_stores_them() {
    let d = tmp();
    let mut f = Lever(Fake::new(1.0, 1.0, 1.0), vec![]);
    let o = tune::Opts {
        effort_sweep: true,
        ..opts(Some("Codex"), Some("m"), false, "2026-12-01T00:00:00Z")
    };
    let doc = try_tune(&d, &mut f, &o).unwrap();
    assert_eq!(f.1, ["low", "medium", "high"]);
    let cut = &ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"]["effort_cutoffs"]["m"];
    assert_eq!(cut["held"], false, "{cut}");
    assert!(
        (cut["low_max"].as_f64().unwrap() - 0.3).abs() < 0.05,
        "{cut}"
    );
    assert!(
        (cut["high_min"].as_f64().unwrap() - 0.6).abs() < 0.05,
        "{cut}"
    );
    assert_eq!(cut["cheapest_overall"], "high");
    assert!(doc["rows"][0]["tune"]["effort_cutoffs"].is_object());
    // The plan counts the sweep's attempts; agents with no effort setting skip it.
    let dry = tune::Opts { dry_run: true, ..o };
    let plan = try_tune(&tmp(), &mut Lever(Fake::new(1.0, 1.0, 1.0), vec![]), &dry).unwrap();
    assert!(
        plan["plan"]["calibrations"][0]["effort_sweep_attempts"]
            .as_u64()
            .unwrap()
            > 0
    );
    let grok = tune::Opts {
        agent: Some("Grok"),
        ..dry
    };
    let plan = try_tune(&tmp(), &mut Lever(Fake::new(1.0, 1.0, 1.0), vec![]), &grok).unwrap();
    assert_eq!(plan["plan"]["calibrations"][0]["effort_sweep_attempts"], 0);
}

// ---- T646: the tuning loop wired ----

fn pid_gain_row(agent: Value) -> Value {
    let d = tmp();
    ab::save_state(&d, &json!({"agents": {"A": agent}})).unwrap();
    pid_ledger(&d, "A", 0, &[false; 20]);
    let t = pid::Tune {
        agent: Some("A"),
        metric: pid::Metric::Landed,
        setpoint: 0.7,
        dry_run: true,
        now: "2026-12-31T00:00:00Z",
    };
    pid::tune_step(&d, &t).unwrap()["rows"][0].take()
}

#[test]
fn pid_stored_model_gains_change_next_level() {
    let gains = json!({"kp": 0.1, "ki": 0.2, "kd": 0.3});
    let row = pid_gain_row(json!({
        "tune": {"gains": {"m": gains}},
        "gains": {"m": pid::Gains::default().to_json()}
    }));
    assert_eq!(row["level"], 8);
    assert_eq!(row["gains"], gains);
    assert!(row.get("warning").is_none());
}

#[test]
fn pid_missing_model_gains_keep_default_step() {
    let row = pid_gain_row(json!({"tune": {"gains": {"other": {"kp": 0, "ki": 0, "kd": 0}}}}));
    assert_eq!(row["level"], 9);
    assert_eq!(row["gains"], pid::Gains::default().to_json());
    assert!(row.get("warning").is_none());
}

#[test]
fn pid_malformed_model_gains_warn_and_use_all_defaults() {
    for bad in [
        Value::Null,
        json!({"kp": 0, "ki": 0}),
        json!({"kp": 0, "ki": "bad", "kd": 0}),
        json!({"kp": -1, "ki": 0, "kd": 0}),
    ] {
        let row = pid_gain_row(json!({
            "tune": {"gains": {"m": bad}},
            "gains": {"m": {"kp": 0, "ki": 0, "kd": 0}}
        }));
        assert_eq!(row["level"], 9);
        assert_eq!(row["gains"], pid::Gains::default().to_json());
        assert!(row["warning"].as_str().unwrap().contains("tune.gains.m"));
    }
}

#[test]
fn tune_step_uses_the_gains_tune_stored_and_falls_back_to_the_constants() {
    let t = pid::Tune {
        agent: Some("A"),
        metric: pid::Metric::Landed,
        setpoint: 0.7,
        dry_run: false,
        now: "2026-12-31T00:00:00Z",
    };
    // Zero gains (as `aeon tune` would store them): no push, the level holds.
    let d = tmp();
    ab::save_state(
        &d,
        &json!({"agents": {"A": {"gains": {"m": {"kp": 0.0, "ki": 0.0, "kd": 0.0}}}}}),
    )
    .unwrap();
    pid_ledger(&d, "A", 0, &[false; 20]);
    let doc = pid::tune_step(&d, &t).unwrap();
    assert_eq!(doc["rows"][0]["action"], "held", "{doc}");
    assert_eq!(doc["rows"][0]["gains"]["kp"], 0.0);
    // Another model's gains do not apply; a missing field is the constant.
    let d = tmp();
    ab::save_state(
        &d,
        &json!({"agents": {"A": {"gains": {"other": {"kp": 0.0, "ki": 0.0, "kd": 0.0}}}}}),
    )
    .unwrap();
    pid_ledger(&d, "A", 0, &[false; 20]);
    let doc = pid::tune_step(&d, &t).unwrap();
    assert_eq!(doc["rows"][0]["action"], "changed", "{doc}");
    assert_eq!(doc["rows"][0]["gains"]["kp"], pid::KP);
    let g = pid::Gains::from_json(&json!({"kp": 1.5}));
    assert_eq!((g.kp, g.ki, g.kd), (1.5, pid::KI, pid::KD));
}

fn select_env(d: &Path) -> String {
    let args = ["select", "--agent", "A", "--model", "m", "--env", "--root"]
        .iter()
        .map(OsString::from)
        .chain([d.to_path_buf().into_os_string()])
        .collect();
    execute_prompt(args).unwrap().0
}

#[test]
fn select_uses_the_probation_tier_and_carries_its_limits() {
    let d = tmp();
    let mut st = json!({"agents": {"A": {"tune": {"model": "m", "status": "probation", "tier": "T1",
        "probation": {"tier": "T1", "start_seen": 0, "need": 10, "demotions": 0,
                      "limits": {"stall_minutes": 15, "cross_repo": false, "review": "every"}}}}}});
    ab::save_state(&d, &st).unwrap();
    let out = select_env(&d);
    assert!(out.contains("DISPATCH_TIER=advisory\n"), "{out}");
    assert!(out.ends_with(
        "DISPATCH_PROBATION=1\nDISPATCH_PROBATION_STALL_MINUTES=15\nDISPATCH_PROBATION_CROSS_REPO=0\nDISPATCH_PROBATION_REVIEW=every"
    ), "{out}");
    let args = ["select", "--agent", "A", "--model", "m", "--json", "--root"]
        .iter()
        .map(OsString::from)
        .chain([d.clone().into_os_string()])
        .collect();
    let doc: Value = serde_json::from_str(&execute_prompt(args).unwrap().0).unwrap();
    assert_eq!(doc["selected"]["tier"], "T1");
    assert_eq!(doc["tier"], "advisory", "nothing compiled: no --prompt-out");
    assert_eq!(doc["probation"]["stall_minutes"], 15);
    assert_eq!(doc["probation"]["cross_repo"], false);
    assert_eq!(doc["probation"]["review"], "every");
    // Graduated: the measured tier (T3 with no data) and no probation lines.
    st["agents"]["A"]["tune"]["status"] = json!("graduated");
    st["agents"]["A"]["tune"]["probation"] = Value::Null;
    ab::save_state(&d, &st).unwrap();
    let out = select_env(&d);
    assert!(!out.contains("PROBATION"), "{out}");
    let args = ["select", "--agent", "A", "--model", "m", "--json", "--root"]
        .iter()
        .map(OsString::from)
        .chain([d.clone().into_os_string()])
        .collect();
    let doc: Value = serde_json::from_str(&execute_prompt(args).unwrap().0).unwrap();
    assert_eq!(doc["selected"]["tier"], "T3");
    // Probation of another model does not apply.
    st["agents"]["A"]["tune"]["status"] = json!("probation");
    st["agents"]["A"]["tune"]["model"] = json!("other");
    st["agents"]["A"]["tune"]["probation"] = json!({"tier": "T1", "limits": {}});
    ab::save_state(&d, &st).unwrap();
    assert!(!select_env(&d).contains("PROBATION"));
}

#[test]
fn tune_all_due_seeds_ledger_agents_with_no_tune_state_skipping_agents_off() {
    let d = tmp();
    let line = |a: &str, m: &str| {
        format!(
            "{{\"event\":\"end\",\"run_id\":\"r-{a}\",\"agent\":\"{a}\",\"model\":\"{m}\",\"ts\":\"2026-12-01T00:00:00Z\"}}\n"
        )
    };
    fs::write(
        crate::store::ledger_dir(&d).join("runs.jsonl"),
        line("grok", "g1") + &line("Gemini-AG", "gm") + &line("codex", "c1"),
    )
    .unwrap();
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    fs::write(
        crate::store::config(&d, "off.json"),
        "{\"_doc\":\"x\",\"Gemini-AG\":\"2027-01-06\",\"Codex\":\"2026-12-01\"}",
    )
    .unwrap();
    let mut f = Fake::new(1.0, 0.2, 0.1);
    let dry = run_tune(&d, &mut f, &opts(None, None, true, "2026-12-04T00:00:00Z"));
    let rows = dry["rows"].as_array().unwrap();
    let names: Vec<&str> = rows.iter().map(|r| r["agent"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2, "{dry}");
    assert!(!names.contains(&"Gemini-AG"), "off until 2027: {dry}");
    assert!(
        rows.iter()
            .all(|r| r["action"] == "would calibrate" && r["why"] == "never tuned")
    );
    assert!(f.calls.is_empty(), "dry run calibrates nothing");
    assert!(ab::load_state(&d).unwrap()["agents"]["Codex"]["tune"].is_null());
    let doc = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-04T00:00:00Z"));
    assert!(
        doc["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["action"] == "calibrated"),
        "{doc}"
    );
    let s = ab::load_state(&d).unwrap();
    let grok = names
        .iter()
        .find(|n| n.eq_ignore_ascii_case("grok"))
        .unwrap();
    assert_eq!(s["agents"][grok]["tune"]["model"], "g1");
    assert_eq!(s["agents"]["Codex"]["tune"]["model"], "c1");
    assert!(s["agents"]["Gemini-AG"]["tune"].is_null());
    // Seeded agents are now tuned: the next pass does not seed them again.
    let again = run_tune(&d, &mut f, &opts(None, None, false, "2026-12-04T01:00:00Z"));
    assert!(
        again["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["action"] == "not due"),
        "{again}"
    );
}

#[test]
fn model_prices_come_from_models_json_with_or_without_the_host_prefix() {
    let d = tmp();
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    fs::write(
        crate::store::config(&d, "models.json"),
        r#"{"OpenRouter":{"prices":{"meta/muse-ember-1.1":[0.07,0.35],"bad":["x",1]}}}"#,
    )
    .unwrap();
    assert_eq!(
        tune::model_price(&d, "openrouter/meta/muse-ember-1.1"),
        Some((0.07, 0.35))
    );
    assert_eq!(
        tune::model_price(&d, "meta/muse-ember-1.1"),
        Some((0.07, 0.35))
    );
    assert_eq!(tune::model_price(&d, "bad"), None);
    assert_eq!(tune::model_price(&d, "other"), None);
}

struct Budgeted(Fake, Vec<Option<f64>>);

impl tune::Runner for Budgeted {
    fn calibrate(&mut self, a: &str, m: &str, t: &str) -> io::Result<Value> {
        self.0.calibrate(a, m, t)
    }
    fn set_budget(&mut self, usd: Option<f64>) {
        self.1.push(usd);
    }
    fn has_set(&self, t: Tier) -> bool {
        self.0.has_set(t)
    }
}

#[test]
fn each_calibration_gets_the_dollars_left_under_the_cap() {
    let d = tmp();
    let mut f = Fake::new(1.0, 1.0, 1.0);
    f.usd = Some(0.001);
    let mut r = Budgeted(f, vec![]);
    let o = tune::Opts {
        max_usd: 2.0,
        ..opts(Some("Ember-OR"), Some("m"), false, "2026-12-03T00:00:00Z")
    };
    run_tune(&d, &mut r, &o);
    assert!(r.1.len() >= 2, "{:?}", r.1);
    assert_eq!(r.1[0], Some(2.0));
    assert!(
        r.1[1].unwrap() < 2.0,
        "the first tier's spend is taken off: {:?}",
        r.1
    );
    // An agent with no cap gets none.
    let d = tmp();
    let mut r = Budgeted(Fake::new(1.0, 1.0, 1.0), vec![]);
    run_tune(
        &d,
        &mut r,
        &opts(Some("Codex"), Some("m"), false, "2026-12-03T00:00:00Z"),
    );
    assert!(r.1.iter().all(Option::is_none), "{:?}", r.1);
}

#[test]
fn bench_uses_the_dispatch_model_settings_file() {
    let d = tmp();
    fs::create_dir_all(d.join("tools")).unwrap();
    fs::write(
        d.join("tools/aider-ember.model.settings.yml"),
        "- name: x\n  edit_format: diff\n",
    )
    .unwrap();
    assert_eq!(
        tune::model_settings(&d, "Ember-OR"),
        Some(d.join("tools/aider-ember.model.settings.yml"))
    );
    assert_eq!(tune::model_settings(&d, "Nemotron-OR"), None);
    assert_eq!(tune::model_settings(&d, "Codex"), None);
}

// ---- context sweep ----

use super::context::{self, Setting};

fn att(task: &str, trial: usize, pass: bool, usd: f64, harness: Option<&str>) -> Value {
    json!({"task": task, "trial": trial, "pass": pass, "usd": usd, "harness": harness})
}

#[test]
fn context_best_compares_settings_task_by_task_not_by_raw_rate() {
    // A: easy tasks always pass, hard tasks never. B: the harness voided
    // every hard-task attempt and it fails a third of the easy ones, so its
    // raw rate (0.67) beats A's (0.5) and it is cheaper; on the tasks both
    // judged it is worse every time.
    let mut a = vec![];
    let mut b = vec![];
    for trial in 1..=3 {
        for t in ["e1", "e2", "e3", "e4"] {
            a.push(att(t, trial, true, 0.02, None));
            b.push(att(t, trial, trial != 1, 0.01, None));
        }
        for t in ["h1", "h2", "h3", "h4"] {
            a.push(att(t, trial, false, 0.02, None));
            b.push(att(t, trial, false, 0.01, Some("provider")));
        }
    }
    let runs = vec![("A".to_owned(), a), ("B".to_owned(), b)];
    let best = context::best(&runs, 0.05, 0.1).unwrap();
    assert_eq!(best["setting"], "A", "{best}");
    assert_eq!(best["top"], "A");
    assert_eq!(best["common_tasks"], 4);
    let rows = best["settings"].as_array().unwrap();
    assert!(rows[1]["pass_rate"].as_f64().unwrap() > rows[0]["pass_rate"].as_f64().unwrap());
    assert_eq!(rows[1]["eligible"], false);
}

#[test]
fn context_best_takes_the_cheapest_setting_not_shown_worse() {
    // Same per-task results, C costs half per attempt: C wins on $/pass.
    let mk = |usd: f64, flip: &str| -> Vec<Value> {
        let mut v = vec![];
        for trial in 1..=3 {
            for t in ["t1", "t2", "t3", "t4", "t5"] {
                v.push(att(t, trial, t != flip, usd, None));
            }
        }
        v
    };
    let runs = vec![
        ("base".to_owned(), mk(0.04, "t5")),
        ("C".to_owned(), mk(0.02, "t4")),
    ];
    let best = context::best(&runs, 0.05, 0.1).unwrap();
    assert_eq!(best["setting"], "C", "{best}");
    assert!((best["usd_per_pass"].as_f64().unwrap() - 0.025).abs() < 1e-9);
    // Unknown dollars count at the given estimate.
    let runs = vec![
        ("base".to_owned(), mk(0.04, "t5")),
        (
            "C".to_owned(),
            mk(0.02, "t4")
                .into_iter()
                .map(|mut a| {
                    a["usd"] = Value::Null;
                    a
                })
                .collect(),
        ),
    ];
    assert_eq!(context::best(&runs, 0.05, 0.1).unwrap()["setting"], "base");
}

#[test]
fn context_settings_parse_round_trip_and_fit_their_cli() {
    for g in context::grid("Qwen-OR")
        .iter()
        .chain(&context::grid("Codex"))
    {
        assert_eq!(Setting::parse(&g.spec()).as_ref(), Some(g));
    }
    assert_eq!(context::grid("Qwen-OR").len(), 7);
    assert_eq!(context::grid("Codex").len(), 3);
    assert!(context::grid("Grok").is_empty() && context::grid("Gemini-AG").is_empty());
    let map = Setting::parse("map=2048,files=all").unwrap();
    assert!(map.fits("Qwen-OR") && !map.fits("Codex") && map.needs_git());
    let compact = Setting::parse("compact=32000").unwrap();
    assert!(compact.fits("Codex") && !compact.fits("Qwen-OR") && !compact.needs_git());
    assert!(Setting::parse("map=1,map=2").is_none());
    assert!(Setting::parse("files=some").is_none());
    assert_eq!(context::interleave(3, 1), [1, 2, 0]);
    assert_eq!(context::interleave(3, 2), [2, 0, 1]);
}

/// A runner with a context lever: each setting passes tasks by a rule,
/// with its harness fingerprint carrying the setting.
struct CtxLever(Vec<(usize, String, Tier)>);
impl tune::Runner for CtxLever {
    fn calibrate(&mut self, _: &str, _: &str, _: &str) -> io::Result<Value> {
        Err(io::Error::other("no calibration in a context sweep"))
    }
    fn calibrate_context(
        &mut self,
        _: &str,
        _: &str,
        _: &str,
        tier: Tier,
        s: &Setting,
        trial: usize,
    ) -> io::Result<Value> {
        self.0.push((trial, s.spec(), tier));
        // map=0 loses two of twelve tasks; map=4096 matches the baseline but
        // costs three times as much; the rest match the baseline's cost.
        let usd = if s.map_tokens == Some(4096) {
            0.03
        } else {
            0.01
        };
        let attempts: Vec<Value> = (0..12)
            .map(|i| {
                let pass = !(s.map_tokens == Some(0) && i < 2) && i != 5;
                json!({"task": format!("{}-{i}", tier.name()), "trial": trial, "pass": pass,
                       "usd": usd, "tokens": 1000, "context": s.spec()})
            })
            .collect();
        Ok(json!({"attempts": attempts, "harness": {"context": s.spec()}}))
    }
}

fn tuned_at(d: &Path, agent: &str, tier: &str) {
    ab::save_state(
        d,
        &json!({"agents": {agent: {"tune": {"model": "m", "status": "graduated", "tier": tier}}}}),
    )
    .unwrap();
}

#[test]
fn the_context_sweep_runs_trials_outside_interleaved_and_stores_advice() {
    let d = tmp();
    tuned_at(&d, "Qwen-OR", "T2");
    let o = tune::Opts {
        context_sweep: true,
        ..opts(Some("Qwen-OR"), Some("m"), false, "2026-12-01T00:00:00Z")
    };
    let mut r = CtxLever(vec![]);
    let doc = try_tune(&d, &mut r, &o).unwrap();
    let grid: Vec<String> = context::grid("Qwen-OR").iter().map(Setting::spec).collect();
    // 3 trials x 2 tiers (placed at T2) x 7 settings; trial outermost.
    assert_eq!(r.0.len(), 3 * 2 * 7);
    let trials: Vec<usize> = r.0.iter().map(|c| c.0).collect();
    assert!(trials.windows(2).all(|w| w[0] <= w[1]), "{trials:?}");
    assert!(r.0.iter().any(|c| c.2 == Tier::T2) && r.0.iter().any(|c| c.2 == Tier::T3));
    // Interleaved: each trial starts with a different setting.
    let firsts: Vec<&String> = [1, 2, 3]
        .iter()
        .map(|t| &r.0.iter().find(|c| c.0 == *t).unwrap().1)
        .collect();
    assert!(
        firsts[0] != firsts[1] && firsts[1] != firsts[2],
        "{firsts:?}"
    );
    let st = ab::load_state(&d).unwrap();
    let best = &st["agents"]["Qwen-OR"]["tune"]["context_best"]["m"];
    assert_eq!(best["setting"], grid[0], "{best}");
    assert_eq!(best["applied"], false);
    assert!(best["ci95"].is_array() && best["usd_per_pass"].is_number());
    assert_eq!(best["harness"][&grid[3]]["context"], grid[3]);
    assert_eq!(best["cost"]["attempts"], 3 * 2 * 7 * 12);
    // The tune itself is kept.
    assert_eq!(st["agents"]["Qwen-OR"]["tune"]["status"], "graduated");
    assert_eq!(doc["rows"][0]["action"], "context swept");
    // Spend recorded.
    assert!(
        fs::read_to_string(d.join(tune::COST_LEDGER))
            .unwrap()
            .contains("context sweep")
    );
}

#[test]
fn the_context_sweep_plan_shows_its_grid_and_cost_and_refuses_without_a_lever() {
    let d = tmp();
    tuned_at(&d, "Qwen-OR", "T3");
    fs::create_dir_all(crate::store::config_dir(&d)).unwrap();
    fs::write(
        crate::store::config(&d, "models.json"),
        r#"{"openrouter": {"prices": {"m": [1.0, 10.0]}}}"#,
    )
    .unwrap();
    let o = tune::Opts {
        context_sweep: true,
        dry_run: true,
        ..opts(Some("Qwen-OR"), Some("m"), true, "2026-12-01T00:00:00Z")
    };
    let mut r = CtxLever(vec![]);
    let doc = try_tune(&d, &mut r, &o).unwrap();
    assert!(r.0.is_empty(), "a dry run dispatches nothing");
    let p = &doc["plan"]["calibrations"][0];
    assert_eq!(p["kind"], "context_sweep", "{doc}");
    assert_eq!(p["settings"], 7);
    assert_eq!(
        p["tiers"].as_array().unwrap().len(),
        1,
        "T3 only when placed at T3"
    );
    let tasks = p["tasks"].as_u64().unwrap();
    assert!(tasks > 0);
    assert_eq!(p["attempts"].as_u64().unwrap(), 7 * tasks * 3);
    // 30k tokens: 27k in at $1/M + 3k out at $10/M = $0.057 an attempt.
    assert!((p["est_usd_per_attempt"].as_f64().unwrap() - 0.057).abs() < 1e-9);
    assert!(doc["approval_token"].is_string());
    // A real pass without the token is refused.
    let real = tune::Opts {
        dry_run: false,
        ..o
    };
    let events = ab::read_ledger(&d).unwrap();
    assert!(tune::run_on(&d, &events, &[], &mut r, &real).is_err());
    assert!(r.0.is_empty());
    // No lever, or not tuned: refused in the plan.
    tuned_at(&d, "Grok", "T3");
    let grok = tune::Opts {
        agent: Some("Grok"),
        ..o
    };
    let doc = try_tune(&d, &mut r, &grok).unwrap();
    assert!(
        doc["plan"]["refused"][0]["refused"]
            .as_str()
            .unwrap()
            .contains("no context lever")
    );
    let fresh = tmp();
    let doc = try_tune(&fresh, &mut r, &o).unwrap();
    assert!(
        doc["plan"]["refused"][0]["refused"]
            .as_str()
            .unwrap()
            .contains("not tuned")
    );
}

#[test]
fn select_prints_the_context_advice_without_applying_it() {
    let d = tmp();
    ab::save_state(
        &d,
        &json!({"agents": {"A": {"tune": {"model": "m", "status": "graduated", "tier": "T3",
            "context_best": {"m": {"setting": "map=2048,files=target", "pass_rate": 0.8,
                                   "usd_per_pass": 0.02, "ci95": [0.6, 0.9]}}}}}}),
    )
    .unwrap();
    let out = select_env(&d);
    assert!(
        out.contains("\nDISPATCH_CONTEXT_ADVICE=map=2048,files=target\nDISPATCH_CONTEXT_APPLIED=0"),
        "{out}"
    );
    let args = ["select", "--agent", "A", "--model", "m", "--json", "--root"]
        .iter()
        .map(OsString::from)
        .chain([d.clone().into_os_string()])
        .collect();
    let doc: Value = serde_json::from_str(&execute_prompt(args).unwrap().0).unwrap();
    assert_eq!(doc["context_advice"]["setting"], "map=2048,files=target");
    assert_eq!(doc["context_advice"]["applied"], false);
    // Another model: no advice.
    let args = ["select", "--agent", "A", "--model", "x", "--env", "--root"]
        .iter()
        .map(OsString::from)
        .chain([d.clone().into_os_string()])
        .collect();
    assert!(!execute_prompt(args).unwrap().0.contains("CONTEXT"));
}

#[test]
fn import_pools_legacy_builds_and_resumes_without_replaying_spend_or_applying_a_tier() {
    let root = tmp();
    let dir = root.join("results");
    let write = |name: &str, doc: &Value| {
        let p = dir.join(name);
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("result.json"), doc.to_string()).unwrap();
    };
    let import = |p: &Path| {
        crate::bench::execute(vec![
            "import".into(),
            p.into(),
            "--root".into(),
            root.clone().into_os_string(),
            "--json".into(),
        ])
    };
    let first = json!({"agent":"Nemotron-OR","model":"m","suite":"calibration-t2","template":"T2-v1",
        "suite_hash":"048faa7fe919918a","harness":{"aeon":"0.1.0 62c270f","test_command":"test.cmd"},
        "timestamp":10,"error":"spend cap","attempts":[
           {"task":"a","trial":1,"pass":true,"run_id":"r1","usd":0.03},
           {"task":"a","trial":2,"pass":false,"run_id":"r2","harness":"provider"}]});
    write("old", &first);
    assert_eq!(import(&dir.join("old")).unwrap()["attempts_added"], 2);
    let state = ab::load_state(&root).unwrap();
    let t = &state["agents"]["Nemotron-OR"]["tune"];
    assert_eq!(t["status"], "partial");
    assert_eq!(t["reason"], "spend cap");
    assert_eq!(t["results"][0]["attempts_judged"], 1);
    let mut resumed = first.clone();
    resumed["harness"]["aeon"] = json!("0.1.0 b86a497");
    resumed["timestamp"] = json!(20);
    resumed["error"] = Value::Null;
    resumed["attempts"][1] = json!({"task":"a","trial":2,"pass":false,"run_id":"r3"});
    write("new", &resumed);
    let mut other = first.clone();
    other["harness"]["test_command"] = json!("changed");
    other["attempts"] = json!([{"task":"b","trial":1,"pass":true,"run_id":"r4"}]);
    write("other", &other);
    write("void", &json!({"void":"broken test"}));
    let report = import(&dir).unwrap();
    assert_eq!(report["attempts_added"], 2);
    assert_eq!(report["skipped_void"], 1);
    let state = ab::load_state(&root).unwrap();
    let a = &state["agents"]["Nemotron-OR"];
    let t = &a["tune"];
    assert_eq!(t["measurements"].as_array().unwrap().len(), 2);
    let group = &t["measurements"][0];
    assert_eq!(group["builds"].as_array().unwrap().len(), 2);
    assert_eq!(group["role"], "coder");
    assert_eq!(group["attempts"][0]["role"], "coder");
    assert_eq!(group["summary"]["role"], "coder");
    assert_eq!(group["attempts"].as_array().unwrap().len(), 3);
    assert_eq!(group["summary"]["attempts_judged"], 2);
    assert_eq!(group["summary"]["attempts_passed"], 1);
    assert_eq!(group["summary"]["passed"], 0);
    assert_eq!(group["summary"]["harness"]["provider"], 1);
    assert_eq!(t["status"], "imported");
    assert_eq!(t["last_partial"]["reason"], "spend cap");
    assert!(a["tier"].is_null() && t["probation"].is_null());
    assert!(!root.join(tune::COST_LEDGER).exists());
    assert_eq!(import(&dir).unwrap()["attempts_added"], 0);
    assert_eq!(ab::load_state(&root).unwrap(), state);
    write("malformed", &json!({"attempts":[{}]}));
    assert!(import(&dir).is_err());
    assert_eq!(ab::load_state(&root).unwrap(), state);
}

#[test]
fn stopped_recalibration_keeps_the_placement_and_charges_only_new_attempts() {
    struct Stopped(tune::BenchRunner);
    impl tune::Runner for Stopped {
        fn calibrate(&mut self, agent: &str, model: &str, template: &str) -> io::Result<Value> {
            self.0.run_suites(
                (agent, model),
                template,
                &["calibration-rust", "calibration-t3-py", "calibration-t2"],
                None,
                None,
                |args| {
                    if args.iter().any(|arg| arg == "calibration-rust") {
                        return Ok(json!({"suite":"calibration-rust","attempts":[
                            {"task":"one","run_id":"a","pass":true,"resumed":true,"usd":0.5}
                        ]}));
                    }
                    assert!(
                        args.iter().any(|arg| arg == "calibration-t3-py"),
                        "a stop must end the suite loop"
                    );
                    Ok(
                        json!({"suite":"calibration-t3-py","error":"agent timeout","attempts":[
                            {"task":"two","run_id":"b","pass":false,"harness":"timeout","usd":0.1}
                        ]}),
                    )
                },
            )
        }
    }
    let root = due_at("T3");
    let mut runner = Stopped(tune::BenchRunner {
        root: root.clone(),
        pace: None,
        budget: None,
    });
    let before = ab::load_state(&root).unwrap();
    let err = try_tune(
        &root,
        &mut runner,
        &opts(None, None, false, "2026-12-03T01:00:00Z"),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "agent timeout");
    let state = ab::load_state(&root).unwrap();
    let a = &state["agents"]["Codex"];
    let t = &a["tune"];
    for key in ["status", "tier", "calibrated_at", "probation", "results"] {
        assert_eq!(t[key], before["agents"]["Codex"]["tune"][key]);
    }
    assert_eq!(t["last_partial"]["reason"], "agent timeout");
    assert_eq!(t["measurements"][0]["attempts"][0]["run_id"], "a");
    assert_eq!(t["measurements"][1]["attempts"][0]["harness"], "timeout");
    let recs = ab::read_ledger_from(&fs::read_to_string(root.join(tune::COST_LEDGER)).unwrap());
    assert_eq!(recs[1]["attempts"], 1);
    assert_eq!(recs[1]["usd"], 0.1);
}

#[test]
fn queue_lists_and_feature_specs_are_bounded() {
    let d = crate::bounded::scratch("prompt-bounded");
    let q = d.join("Q.json");
    fs::write(&q, "[]").unwrap();
    assert!(read_list(&q).unwrap().is_empty());
    fs::write(
        &q,
        format!("[]{}", " ".repeat(crate::bounded::STATE_MAX as usize)),
    )
    .unwrap();
    assert_eq!(
        read_list(&q).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    let spec = crate::store::config(&d, effort::FEATURES_FILE);
    fs::create_dir_all(spec.parent().unwrap()).unwrap();
    fs::write(&spec, "{\"a\":1}").unwrap();
    assert_eq!(effort::read_spec(&d)["a"], 1);
    fs::write(
        &spec,
        format!(
            "{{\"a\":1}}{}",
            " ".repeat(crate::bounded::STATE_MAX as usize)
        ),
    )
    .unwrap();
    assert_eq!(effort::read_spec(&d), Value::Null);
}
