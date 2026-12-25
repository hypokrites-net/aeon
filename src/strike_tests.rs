// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::scratch::test_dir;
use crate::sign::fake::Fake;
use std::fs;

const DAY: &str = "2026-12-17";

/// Three judged runs of one agent: `good` landed, `bad` failed, `lost` failed
/// by the machine.
fn ledger() -> Vec<Value> {
    let mut out = vec![];
    for (id, agent, result, usd) in [
        ("good", "Codex", "landed", 1.),
        ("bad", "Codex", "rejected", 2.),
        ("lost", "Codex", "rejected", 4.),
        ("only", "Grok", "rejected", 8.),
    ] {
        let at = |h: u32| format!("{DAY}T{h:02}:00:00Z");
        out.push(
            json!({"event":"start","run_id":id,"agent":agent,"model":"m","task":"T1::P",
            "role":"code","ts":at(10)}),
        );
        out.push(json!({"event":"end","run_id":id,"exit":0,"cost_usd":usd,"usd":usd,"ts":at(11)}));
        out.push(json!({"event":"verdict","run_id":id,"verdict":if id == "good" {"done"} else {"not_done"},"ts":at(12)}));
        out.push(
            json!({"event":"outcome","run_id":id,"result":result,"agent_fault":true,
            "landed_added":10,"landed_removed":0,"ts":at(12)}),
        );
    }
    out
}

fn state(name: &str, rows: &[Value]) -> crate::scratch::Scratch {
    let root = test_dir(name);
    fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    write(&root, rows);
    root
}

fn write(root: &Path, rows: &[Value]) {
    let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(crate::store::ledger_dir(root).join("a.jsonl"), text).unwrap();
}

/// Scripts record the seconds of a run under another name than Aeon.
#[test]
fn the_time_of_a_run_counts_under_either_name() {
    let mut rows = ledger();
    rows.push(json!({"event":"end","run_id":"good","wall_s":90,"ts":format!("{DAY}T11:30:00Z")}));
    let root = state("strike-seconds", &rows);
    let strikes = Strikes::load(&root).unwrap();
    assert_eq!(strikes.feedback.runs["good"]["duration_s"], 90);
}

#[test]
fn the_records_are_read_again_only_after_the_log_or_the_records_change() {
    let root = state("strike-kept", &ledger());
    let log = crate::ledger::own::log(&root);
    fs::write(&log, "{}\n").unwrap();
    let mut kept = Read::default();
    let mut read = || Strikes::kept(&mut kept, &root).unwrap();
    let first = read();
    // Every event is written to this database too, a moment later.
    crate::ledger::own::catch_up(&root, std::time::Duration::from_secs(5)).unwrap();
    assert!(crate::store::ledger_db(&root).is_file());
    assert!(Arc::ptr_eq(&first, &read()));
    fs::write(&log, "{}\n{}\n").unwrap();
    let second = read();
    assert!(!Arc::ptr_eq(&first, &second));
    write(&root, &ledger()[..4]);
    assert!(!Arc::ptr_eq(&second, &read()));
}

/// The commands of these tests are the owner's, wherever the tests run.
fn owner(_: &Path) -> feedback::Caller {
    feedback::Caller::default()
}

fn call(root: &Path, words: &str) -> io::Result<String> {
    let words = words.split_whitespace().map(|w| w.replace('~', " "));
    let end = ["--root".into(), root.as_os_str().to_owned()];
    let words = words.map(OsString::from).chain(end).collect();
    let said = feedback::cli(words, false, owner)?;
    // The first decision also says that it made the person's key.
    let said = said
        .lines()
        .filter(|l| !l.starts_with("made the signing key"));
    Ok(said.collect::<Vec<_>>().join("\n"))
}

/// The words of a command, with the state dir.
fn args(root: &Path, words: &str) -> Vec<OsString> {
    let words = words.split_whitespace().map(|w| w.replace('~', " ").into());
    words
        .chain(["--root".into(), root.as_os_str().to_owned()])
        .collect()
}

/// The person of this account, as figures name them.
fn me() -> String {
    let me = crate::discover::dispatch::me();
    let me = if me.is_empty() { "owner" } else { &me };
    format!("{me} (administrator)")
}

fn costs(root: &Path) -> Result<crate::ledger::cost::Costs, String> {
    let mut db = rusqlite::Connection::open(crate::store::ledger_db(root)).unwrap();
    crate::ledger::cost::apply(&mut db, root)
}

fn records(root: &Path) -> String {
    let mut files: Vec<_> = fs::read_dir(crate::store::ledger_dir(root))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files
        .iter()
        .map(|p| fs::read_to_string(p).unwrap())
        .collect()
}

#[test]
fn a_strike_and_its_undo_are_added_records_and_nothing_else_changes() {
    let root = state("strike-add", &ledger());
    let before = records(&root);
    call(&root, "strike-me --reason x").unwrap_err();
    let e = call(&root, "lost nobody --reason machine~crashed").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    assert!(e.to_string().contains("nobody") && e.to_string().contains("nothing was written"));
    for wrong in [
        "lost",
        "lost --reason ~",
        "lost --reason x --fault model",
        "--reason x",
        "--undo",
        "--list lost",
        "--undo lost --reason x",
        "lost --reason x --list",
    ] {
        assert_eq!(
            call(&root, wrong).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{wrong}"
        );
    }
    assert_eq!(records(&root), before);

    let said = call(&root, "lost lost --reason machine~crashed --fault setup").unwrap();
    assert_eq!(said, "lost struck");
    let once = records(&root);
    let added: Vec<Value> = once
        .strip_prefix(&before)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        // The chain begins with this record, and so does who decides.
        .filter(|e: &Value| {
            e["event"] != crate::chain::EVENT && e["event"] != crate::identity::IDENTITY
        })
        .collect();
    assert_eq!(added.len(), 1);
    for (key, value) in [
        ("event", STRIKE),
        ("run_id", "lost"),
        ("reason", "machine crashed"),
        ("fault", "setup"),
    ] {
        assert_eq!(added[0][key], value);
    }
    assert!(added[0]["ts"].is_string());
    assert_eq!(
        call(&root, "lost --reason again").unwrap(),
        "lost was struck already"
    );
    assert_eq!(records(&root), once, "no second record");
    let list: Value = serde_json::from_str(&call(&root, "--list --json").unwrap()).unwrap();
    assert_eq!(list["struck"][0]["run_id"], "lost");
    assert_eq!(list["struck"][0]["reason"], "machine crashed");
    assert!(
        call(&root, "--list")
            .unwrap()
            .contains("setup: machine crashed")
    );

    assert_eq!(call(&root, "--undo lost").unwrap(), "lost counts again");
    let undone = records(&root);
    assert!(undone.starts_with(&once) && undone.lines().count() == once.lines().count() + 1);
    assert_eq!(call(&root, "--undo lost").unwrap(), "lost was not struck");
    assert_eq!(records(&root), undone);
    assert_eq!(call(&root, "--list").unwrap(), "nothing is struck");
    call(&root, "lost --reason machine~crashed").unwrap();
    assert!(
        Strikes::load(&root).unwrap().has("lost"),
        "struck again after the undo"
    );
}

#[test]
fn a_secret_in_a_reason_is_not_kept() {
    let root = state("strike-secret", &ledger());
    call(&root, "lost --reason API_KEY=abcdef").unwrap();
    assert!(!records(&root).contains("abcdef"));
}

#[test]
fn a_correction_that_names_the_setup_or_the_provider_strikes() {
    let mut rows = vec![];
    for (id, kind) in [
        ("a", "permission-stop"),
        ("b", "harness-timeout"),
        ("c", "harness:files-not-in-chat"),
        ("d", "files_not_in_chat"),
        ("e", "stale-base"),
        ("f", "rate limit"),
        ("g", "Provider-Error"),
        ("x", "reasoning-overflow"),
        ("y", "wrong-result"),
    ] {
        rows.push(json!({"event":"correction","run_id":id,"failure_kind":kind,"ts":"2026-01-01T00:00:00Z"}));
    }
    // One of another field, and one that names the run as `replaces`.
    rows.push(json!({"event":"correction","run_id":"z","cost_usd":1}));
    let s = Strikes::from_events(&rows);
    assert_eq!(s.ids().collect::<String>(), "abcdefg");
    assert_eq!(s.get("f").unwrap().fault, "provider");
    assert_eq!(s.get("a").unwrap().from, "correction");
    // The newest correction of the kind holds, and an undo is above both.
    rows.push(json!({"event":"correction","run_id":"a","failure_kind":"wrong-result","ts":"2026-01-02T00:00:00Z"}));
    rows.push(json!({"event":UNDO,"run_id":"b","ts":"2026-01-02T00:00:00Z"}));
    assert_eq!(
        Strikes::from_events(&rows).ids().collect::<String>(),
        "cdefg"
    );
    // A correction of the model's kind is no undo of a strike.
    let rows = [
        json!({"event":STRIKE,"run_id":"s","reason":"r","ts":"2026-01-01T00:00:00Z"}),
        json!({"event":"correction","run_id":"s","failure_kind":"wrong-result","ts":"2026-01-02T00:00:00Z"}),
    ];
    assert!(Strikes::from_events(&rows).has("s"));
    // The time decides, not the order of the lines.
    let rows = [
        json!({"event":UNDO,"run_id":"s","ts":"2026-01-02T00:00:00Z"}),
        json!({"event":STRIKE,"run_id":"s","reason":"r","ts":"2026-01-01T00:00:00Z"}),
    ];
    assert!(!Strikes::from_events(&rows).has("s"));
}

fn end(id: &str, agent: &str, cause: &str, hour: u32) -> Value {
    json!({"event":"end","run_id":id,"agent":agent,"model":"m","exit":1,"cause":cause,
        "cause_line":"the line","ts":format!("{DAY}T{hour:02}:00:00Z")})
}

#[test]
fn a_run_in_a_packed_file_stays_left_out() {
    let root = state("strike-packed", &[]);
    let file = crate::store::ledger_dir(&root).join("2026-01-01.jsonl");
    fs::write(&file, format!("{}\n", end("r", "Codex", "setup", 1))).unwrap();
    fs::write(file.with_file_name("2026-03-01.jsonl"), "{}\n").unwrap();
    crate::ledger::db::build(&root).unwrap();
    let options = crate::ledger::archive::Options {
        older_than: 14,
        dry_run: false,
        today: "2026-03-02".parse().unwrap(),
        archived_at: "now".into(),
    };
    crate::ledger::archive::run(&root, &options).unwrap();
    assert!(!file.exists());
    assert!(Strikes::load(&root).unwrap().get("r").is_some());
}

#[test]
fn a_run_the_setup_ended_is_left_out_from_the_start() {
    let mut rows: Vec<Value> = [
        "setup",
        "permission",
        "limit",
        "provider",
        "failed",
        "timeout",
        "no change",
        "stopped",
        "unknown",
    ]
    .iter()
    .enumerate()
    .map(|(i, cause)| end(cause, "Codex", cause, i as u32))
    .collect();
    let s = Strikes::from_events(&rows);
    assert_eq!(
        s.ids().collect::<Vec<_>>(),
        ["limit", "permission", "provider", "setup"]
    );
    assert_eq!(s.why("permission").unwrap(), "setup: cause permission");
    // Work that landed counts, and so does a run the user takes back.
    rows.push(json!({"event":"outcome","run_id":"limit","result":"landed"}));
    rows.push(json!({"event":UNDO,"run_id":"setup"}));
    let s = Strikes::from_events(&rows);
    assert_eq!(s.ids().collect::<Vec<_>>(), ["permission", "provider"]);
}

#[test]
fn three_in_a_row_by_the_setup_are_one_problem() {
    let mut rows = vec![
        end("a", "Codex", "setup", 1),
        end("b", "codex", "limit", 2),
        end("g", "Grok", "failed", 3),
    ];
    assert_eq!(Strikes::from_events(&rows).problems(), Vec::<Value>::new());
    rows.push(end("c", "Codex", "permission", 4));
    let s = Strikes::from_events(&rows);
    let problems = s.problems();
    assert_eq!(problems.len(), 1);
    assert_eq!(
        (&problems[0]["agent"], &problems[0]["runs"]),
        (&json!("Codex"), &json!(3))
    );
    assert_eq!(problems[0]["cause"], "permission");
    assert!(
        problem(&problems[0])
            .starts_with("setup problem of Codex: 3 runs in a row ended by permission: the line. ")
    );
    assert!(s.just_now("codex").is_some() && s.just_now("Grok").is_none());
    // A fourth is the same problem and is not said again.
    rows.push(end("d", "Codex", "setup", 5));
    let s = Strikes::from_events(&rows);
    assert_eq!(s.problems()[0]["runs"], 4);
    assert!(s.just_now("Codex").is_none());
    // A run of the model's own ends the row.
    rows.push(end("e", "Codex", "failed", 6));
    rows.push(end("f", "Codex", "setup", 7));
    let s = Strikes::from_events(&rows);
    assert_eq!(s.problems().len(), 1);
    assert!(s.just_now("Codex").is_none());
}

#[test]
fn readings_of_the_account_outlive_a_struck_run() {
    let rows = vec![
        json!({"event":STRIKE,"run_id":"s","reason":"r"}),
        json!({"event":"start","run_id":"s","agent":"Codex","model":"m","ts":"2026-01-01T00:00:00Z"}),
        json!({"event":"probe","run_id":"s","agent":"Codex","used_pct":3}),
        json!({"event":"balance","run_id":"s","agent":"Codex","usd_remaining":9,"cost_usd":1}),
        json!({"event":"balance","run_id":"s","agent":"Codex","cost_usd":1}),
        json!({"event":"task-end","run_id":"s","agent":"Codex","result":"failed","pacing":{"t":1,"pct":2}}),
        json!({"event":"end","run_id":"other","agent":"Codex"}),
    ];
    let kept = Strikes::from_events(&rows).keep(rows);
    let kinds: Vec<_> = kept.iter().map(|e| e["event"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["probe", "balance", "task-end", "end", LEFT]);
    assert_eq!(
        kept[1],
        json!({"event":"balance","agent":"Codex","usd_remaining":9})
    );
    assert!(kept[2]["result"].is_null());
    assert_eq!(
        (&kept[4]["agent"], &kept[4]["model"]),
        (&json!("Codex"), &json!("m"))
    );
    assert_eq!(
        line(&Left::of(&kept).json()).unwrap(),
        "left out 1 run: 1 record: r; decided by somebody (unsigned) 1"
    );
}

/// Each figure before and after one strike: what counted is gone, and what is
/// left out is said.
#[test]
fn every_figure_skips_a_struck_run_and_says_so() {
    let root = state("strike-figures", &ledger());
    let day: chrono::NaiveDate = DAY.parse().unwrap();
    crate::ledger::db::build(&root).unwrap();
    let now = crate::report::hourly::parse_time("2026-12-17T20:00:00Z").unwrap();
    let report = |name: &str| {
        let found = crate::report::registry()
            .into_iter()
            .find(|r| r.name() == name);
        found.unwrap().data(&root, Some(day)).unwrap()
    };
    let input = crate::profile::Inputs {
        root: root.to_path_buf(),
        benchmarks: crate::store::benchmarks(&root),
    };
    // (name, the figure, where the document says what was left out)
    type Figure<'a> = (&'a str, Box<dyn Fn() -> (Value, Value) + 'a>);
    let of = |rows: &Value, agent: &str| -> Value {
        let mut rows = rows.as_array().unwrap().iter();
        rows.find(|r| r["agent"] == agent || r["unit"]["agent"] == agent)
            .cloned()
            .unwrap_or_default()
    };
    let figures: Vec<Figure> = vec![
        (
            "weekly",
            Box::new(|| {
                let d = report("weekly");
                (
                    of(&d["by_agent"]["rows"], "Codex")["usd"].clone(),
                    d["week"]["left_out"].clone(),
                )
            }),
        ),
        (
            "agent",
            Box::new(|| {
                let d = crate::report::agent::document(&root, "Codex", day).unwrap();
                (d["totals"]["usd"].clone(), d["totals"]["left_out"].clone())
            }),
        ),
        (
            "hourly",
            Box::new(|| {
                let d = crate::report::hourly::document_with(&root, now.date_naive(), now, &[])
                    .unwrap();
                (
                    of(&d["by_agent"]["rows"], "Codex")["usd"].clone(),
                    d["cover"]["left_out"].clone(),
                )
            }),
        ),
        (
            "rating",
            Box::new(|| {
                let d =
                    crate::bench::rating::read(&root, now.timestamp(), Some("Codex"), None, false)
                        .unwrap();
                (
                    d["ratings"][0]["work"]["tasks"].clone(),
                    d["left_out"].clone(),
                )
            }),
        ),
        (
            "profile",
            Box::new(|| {
                let d = crate::profile::build(&input, Some("Codex")).unwrap();
                assert_eq!(d["left_out"], d["brief"]["left_out"]);
                (d["profiles"][0]["n"].clone(), d["left_out"].clone())
            }),
        ),
        (
            "cost",
            Box::new(|| {
                let d = costs(&root).unwrap().to_json();
                (d["tasks"][0]["true_usd"].clone(), d["left_out"].clone())
            }),
        ),
        (
            "ledger report",
            Box::new(|| {
                let d = crate::ledger::report::report(&root).unwrap();
                (
                    of(&d["agents"], "Codex")["usd"].clone(),
                    d["left_out"].clone(),
                )
            }),
        ),
        (
            "failures",
            Box::new(|| {
                let d = crate::bench::execute(
                    ["failures", "--json", "--root"]
                        .map(OsString::from)
                        .into_iter()
                        .chain([root.as_os_str().to_owned()])
                        .collect(),
                )
                .unwrap();
                (d["attempts"].clone(), d["left_out"].clone())
            }),
        ),
        (
            "tune",
            Box::new(|| {
                let events = crate::prompt::ab::read_ledger(&root).unwrap();
                let runs = crate::prompt::pid::judged_runs(&events);
                let n = runs[&("Codex".to_owned(), "m".to_owned())].len();
                (json!(n), Left::of(&events).json())
            }),
        ),
    ];
    let before: Vec<Value> = figures
        .iter()
        .map(|(name, f)| {
            let (value, left) = f();
            assert!(value.as_f64().unwrap() > 0., "{name}: {value}");
            assert!(left.is_null() || left["runs"] == 0, "{name}: {left}");
            value
        })
        .collect();
    call(&root, "lost --reason machine~crashed --fault setup").unwrap();
    for ((name, f), was) in figures.iter().zip(&before) {
        let (value, left) = f();
        assert!(
            value.as_f64().unwrap() < was.as_f64().unwrap(),
            "{name}: {value} was {was}"
        );
        assert_eq!(left["runs"], 1, "{name}: {left}");
        assert_eq!(left["why"]["setup: machine crashed"], 1, "{name}");
        assert_eq!(left["agents"]["Codex"], 1, "{name}");
    }
    call(&root, "--undo lost").unwrap();
    for ((name, f), was) in figures.iter().zip(&before) {
        assert_eq!(f().0, *was, "{name}");
    }
}

/// The sums in records.db are brought up to date by the strike itself.
#[test]
fn a_strike_reprices_its_task() {
    let root = state("strike-reprice", &ledger());
    crate::ledger::db::build(&root).unwrap();
    costs(&root).unwrap();
    let stored = || -> f64 {
        let db = rusqlite::Connection::open(crate::store::ledger_db(&root)).unwrap();
        db.query_row(
            "SELECT true_usd FROM task_cost WHERE task = 'T1::P'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let before = stored();
    call(&root, "lost --reason x").unwrap();
    assert_eq!(stored(), before - 4.);
    call(&root, "--undo lost").unwrap();
    assert_eq!(stored(), before);
}

#[test]
fn an_agent_with_only_struck_runs_is_not_measured() {
    let root = state("strike-only", &ledger());
    call(&root, "only --reason x").unwrap();
    let input = crate::profile::Inputs {
        root: root.to_path_buf(),
        benchmarks: crate::store::benchmarks(&root),
    };
    let d = crate::profile::build(&input, None).unwrap();
    let p = d["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["agent"] == "Grok")
        .unwrap();
    assert_eq!(p["work"]["overall"]["note"], "not measured");
    assert_eq!(p["left_out"]["reasons"][0]["reason"], "record: x");
    let now = crate::report::hourly::parse_time("2026-12-17T20:00:00Z").unwrap();
    let hourly = crate::report::hourly::document_with(&root, now.date_naive(), now, &[]).unwrap();
    let weekly = crate::report::weekly::document(&root, DAY.parse().unwrap()).unwrap();
    for report in [hourly, weekly] {
        let grok = report["by_agent"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["agent"] == "Grok")
            .unwrap();
        assert_eq!(grok["left_out"], p["left_out"]);
    }
    assert!(p["landed_rate"].is_null() && p["work"]["overall"]["score"].is_null());
    assert!(
        d["brief"]["agents"]
            .as_array()
            .unwrap()
            .contains(&json!("Grok·m"))
    );
    let rating = crate::bench::rating::read(&root, i64::MAX, Some("Grok"), None, false).unwrap();
    assert_eq!(rating["ratings"][0]["note"], "not measured");
    assert!(rating["ratings"][0]["combined"]["score"].is_null());
    let text = crate::bench::rating::text(&rating);
    assert!(
        text.contains("not measured") && text.contains("left out 1 run: 1 record: x"),
        "{text}"
    );
    let agent = crate::report::agent::document(&root, "Grok", DAY.parse().unwrap()).unwrap();
    assert_eq!(agent["totals"]["note"], "not measured");
    assert_eq!(agent["profile"][0]["left_out"], p["left_out"]);
    assert!(agent["totals"]["landed_rate"].is_null());
}

#[test]
fn the_heat_cell_of_an_unmeasured_agent_says_so() {
    let mut rows = ledger();
    for r in rows.iter_mut().filter(|r| r["event"] == "start") {
        r["branch"] = json!("rust");
    }
    let root = state("strike-heat", &rows);
    call(&root, "only --reason x").unwrap();
    let input = crate::profile::Inputs {
        root: root.to_path_buf(),
        benchmarks: crate::store::benchmarks(&root),
    };
    let brief = &crate::profile::build(&input, None).unwrap()["brief"];
    let at = brief["agents"]
        .as_array()
        .unwrap()
        .iter()
        .position(|a| a == "Grok·m")
        .unwrap();
    assert_eq!(
        brief["rows"][0]["cells"][at],
        json!({"n":0,"text":"not measured"})
    );
}

fn pass(root: &Path, id: &str, attempts: Value) -> PathBuf {
    let dir = crate::store::bench(root).join(id);
    fs::create_dir_all(&dir).unwrap();
    let doc = json!({"suite":"core","version":1,"agent":"Gemini-AG","model":"m","role":"coder",
        "timestamp":100,"trials":1,"attempts":attempts});
    fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    dir
}

fn attempt(id: &str, task: &str, passed: bool) -> Value {
    json!({"run_id":id,"task":task,"trial":1,"pass":passed,"harness":null,"exit":0,
        "empty_diff":!passed,"outside_scope":false,"test_only":false})
}

fn bench_report(root: &Path) -> Value {
    let args = ["report", "--json", "--root"].map(OsString::from);
    let dir = crate::store::bench(root).into_os_string();
    crate::bench::execute(args.into_iter().chain([dir]).collect()).unwrap()
}

#[test]
fn a_struck_attempt_and_a_struck_pass_leave_the_benchmark() {
    let root = state("strike-bench", &[]);
    pass(
        &root,
        "bench-1-2",
        json!([
            attempt("bench-1-2-a-1", "a", true),
            attempt("bench-1-2-b-1", "b", false)
        ]),
    );
    let median = |d: &Value| d[0]["all"]["pass@1"]["median"].clone();
    let rating = || crate::bench::rating::read(&root, 200, None, None, false).unwrap();
    assert_eq!(median(&bench_report(&root)), 0.5);
    assert_eq!(rating()["ratings"][0]["test"]["tasks"], 2);
    call(&root, "bench-1-2-b-1 --reason disk~full").unwrap();
    let d = bench_report(&root);
    assert_eq!(median(&d), 1.);
    assert_eq!(d[0]["left_out"]["why"]["record: disk full"], 1);
    assert_eq!(rating()["ratings"][0]["test"]["tasks"], 1);
    assert_eq!(rating()["left_out"]["runs"], 1);
    assert_eq!(rating()["ratings"][0]["test"]["unclear"], 0);
    call(&root, "bench-1-2 --reason old~suite").unwrap();
    let d = bench_report(&root);
    assert_eq!(
        (&d[0]["measured"], &d[0]["note"]),
        (&json!(false), &json!("not measured"))
    );
    assert_eq!(d[0]["all"], json!({"n":0}));
    assert_eq!(rating()["ratings"][0]["note"], "not measured");
    // Nothing measured: the schedule asks for the first pass again.
    let roster =
        json!([{"agent":"Gemini-AG","model":"m","provider":"p","tier":"free","pace_ok":true}]);
    let mut history = d.clone();
    history[0]["trials"] = json!(3);
    history[0]["provider"] = json!("p");
    history[0]["version"] = json!(2);
    let due = crate::bench::plan_schedule(&roster, &history, 101, false).unwrap();
    assert_eq!(due["due"][0]["reason"], "initial");
    call(&root, "--undo bench-1-2 bench-1-2-b-1").unwrap();
    assert_eq!(median(&bench_report(&root)), 0.5);
}

/// A rating written to its stream before the strike is read from the pass.
#[test]
fn a_strike_reaches_a_rating_that_was_streamed_before() {
    let root = state("strike-stream", &[]);
    pass(
        &root,
        "bench-1-2",
        json!([attempt("bench-1-2-a-1", "a", true)]),
    );
    let dir = crate::store::ledger_dir(&root).join("ratings");
    fs::create_dir_all(&dir).unwrap();
    let event = json!({"unit":{"agent":"Gemini-AG","model":"m","version":"unknown","effort":"unknown","role":"coder"},
        "timestamp":100,"source":"bench","run_id":"bench-1-2","task":"a","outcome":"pass","checked":true,
        "size":1,"difficulty":0.0,"judgements":[true],"usd":null,"quota_pct":null});
    fs::write(dir.join("bench-1-2.jsonl"), format!("{event}\n")).unwrap();
    let tasks = || {
        crate::bench::rating::read(&root, 200, None, None, false).unwrap()["ratings"][0]["test"]["tasks"].clone()
    };
    assert_eq!(tasks(), 1);
    call(&root, "bench-1-2-a-1 --reason x").unwrap();
    assert_eq!(tasks(), 0);
    call(&root, "--undo bench-1-2-a-1").unwrap();
    call(&root, "bench-1-2 --reason x").unwrap();
    fs::remove_dir_all(crate::store::bench(&root)).unwrap();
    assert_eq!(tasks(), 0, "a struck pass whose folder is gone");
}

const REFUSED: &str = "jetski: no output produced \u{2014} a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied.";

/// The passes measured before Aeon kept causes: exit 0, no harness fault, and
/// the refusal only in the log.
#[test]
fn an_old_attempt_refused_a_tool_is_void_when_read() {
    let root = state("strike-refused", &[]);
    let old = json!([
        attempt("bench-1-2-a-1", "a", true),
        attempt("bench-1-2-b-1", "b", false),
        attempt("bench-1-2-c-1", "c", false)
    ]);
    let dir = pass(&root, "bench-1-2", old);
    for (id, text) in [
        ("bench-1-2-b-1", REFUSED),
        ("bench-1-2-c-1", "I could not find the bug."),
        ("bench-1-2-a-1", REFUSED),
    ] {
        fs::create_dir(dir.join(id)).unwrap();
        fs::write(dir.join(id).join("stderr.log"), text).unwrap();
    }
    let d = bench_report(&root);
    assert_eq!(d[0]["all"]["pass@1"]["median"], 0.5, "a passed, c failed");
    assert_eq!(
        d[0]["left_out"]["why"],
        json!({"setup: cause permission":1})
    );
    // The user may still have it counted.
    let list = call(&root, "--list").unwrap();
    assert!(
        list.starts_with("bench-1-2-b-1") && list.contains("(from its cause)"),
        "{list}"
    );
    call(&root, "--undo bench-1-2-b-1").unwrap();
    assert!(bench_report(&root)[0]["left_out"].is_null());
    assert_eq!(call(&root, "--list").unwrap(), "nothing is struck");
}

/// Results from before `empty_diff` do not say whether anything was edited.
#[test]
fn an_older_attempt_is_void_only_when_its_cli_ended_with_the_error() {
    let root = state("strike-older", &[]);
    let old = |id: &str, exit: i64, harness: Value| json!({"run_id":id,"task":id,"trial":1,"pass":false,"harness":harness,"exit":exit});
    let dir = pass(
        &root,
        "bench-1-2",
        json!([
            old("bench-1-2-a-1", 0, Value::Null),
            old("bench-1-2-b-1", 2, json!("cli"))
        ]),
    );
    for (id, text) in [
        ("bench-1-2-a-1", "error: model not found\n"),
        (
            "bench-1-2-b-1",
            "aider: error: unrecognized arguments: a.rs\n",
        ),
    ] {
        fs::create_dir(dir.join(id)).unwrap();
        fs::write(dir.join(id).join("stderr.log"), text).unwrap();
    }
    let list = call(&root, "--list").unwrap();
    assert!(
        list.starts_with("bench-1-2-b-1") && list.lines().count() == 1,
        "{list}"
    );
}

#[test]
fn a_result_cannot_point_the_reader_at_another_folder() {
    let root = state("strike-outside", &[]);
    let dir = pass(&root, "bench-1-2", json!([attempt("../b", "b", false)]));
    fs::create_dir(dir.with_file_name("b")).unwrap();
    fs::write(dir.with_file_name("b").join("stderr.log"), REFUSED).unwrap();
    assert!(bench_report(&root)[0]["left_out"].is_null());
}

#[test]
fn stored_calibration_measurements_are_shown_without_struck_attempts() {
    let root = state("strike-tuning", &[]);
    let row = json!({"tier":"T3","suite":"s","template":"T3-v1","n":2,"passed":1,"pass_rate":0.5,
        "attempts_judged":2,"ci95":[0.1,0.9],"harness":{}});
    let tuning = json!({"agents":{"Codex":{"tune":{"model":"m","tier":"T3","rate":0.5,"results":[row],
        "measurements":[{"model":"m","role":"coder","suite":"s","template":"T3-v1","measurement":{},
            "attempts":[attempt("r1","a",true),attempt("r2","b",false)]}]}}}});
    fs::write(root.join("tuning-state.json"), tuning.to_string()).unwrap();
    write(&root, &[json!({"event":STRIKE,"run_id":"r2","reason":"x"})]);
    let tune = crate::prompt::tuning(&root, None).unwrap()["agents"]["Codex"]["tune"].clone();
    assert_eq!(
        (&tune["rate"], &tune["results"][0]["n"]),
        (&json!(1.), &json!(1))
    );
    assert_eq!(tune["left_out"]["runs"], 1);
    write(
        &root,
        &[
            json!({"event":STRIKE,"run_id":"r2","reason":"x"}),
            json!({"event":STRIKE,"run_id":"r1","reason":"x"}),
        ],
    );
    let tune = crate::prompt::tuning(&root, None).unwrap()["agents"]["Codex"]["tune"].clone();
    assert!(tune["rate"].is_null() && tune["results"][0]["ci95"].is_null());
    assert_eq!(tune["results"][0]["note"], "not measured");
    assert_eq!(
        fs::read_to_string(root.join("tuning-state.json")).unwrap(),
        tuning.to_string()
    );
}

#[test]
fn a_struck_attempt_is_no_calibration_evidence() {
    let root = state(
        "strike-import",
        &[json!({"event":STRIKE,"run_id":"r2","reason":"x"})],
    );
    let dir = crate::store::calibration(&root).join("bench-1-2");
    fs::create_dir_all(&dir).unwrap();
    let mut doc = json!({"agent":"Codex","model":"m","suite":"calibration-rust","suite_hash":"h",
        "template":"T3-v1","timestamp":10,"harness":{},"error":"stopped","attempts":[
            {"task":"one","run_id":"r1","trial":1,"pass":true,"harness":null},
            {"task":"two","run_id":"r2","trial":1,"pass":false,"harness":null}]});
    fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    crate::prompt::tune::import_results(&root, &dir).unwrap();
    let state = crate::prompt::ab::load_state(&root).unwrap();
    assert_eq!(
        state["agents"]["Codex"]["tune"]["measurements"][0]["summary"]["n"],
        1
    );
    // The same for the profile's calibration layer.
    assert_eq!(
        crate::profile::calibration_judged(
            &crate::store::calibration(&root),
            &super::Strikes::load(&root).unwrap()
        )
        .0
        .len(),
        1
    );
    // A pass whose every attempt is struck is skipped like a void one.
    let rows = ["r1", "r2"].map(|id| json!({"event":STRIKE,"run_id":id,"reason":"x"}));
    write(&root, &rows);
    let said = crate::prompt::tune::import_results(&root, &dir).unwrap();
    assert_eq!(
        (&said["imported"], &said["skipped_void"]),
        (&json!(0), &json!(1))
    );
    // A struck pass is not taken up again where it stopped.
    let resume = || {
        let dir = crate::store::calibration(&root);
        crate::prompt::tune::resumable(&dir, "Codex", "m", "calibration-rust", "T3-v1", 11)
    };
    doc["void"] = json!(false);
    fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    assert_eq!(resume(), Some(dir.clone()));
    write(
        &root,
        &[json!({"event":STRIKE,"run_id":"bench-1-2","reason":"x"})],
    );
    assert_eq!(resume(), None);
}

#[test]
fn the_mcp_tools_show_a_struck_run_and_an_older_pass_that_counts() {
    let root = state("strike-mcp", &ledger());
    pass(
        &root,
        "bench-1-2",
        json!([attempt("bench-1-2-a-1", "a", true)]),
    );
    let late = pass(
        &root,
        "bench-3-4",
        json!([attempt("bench-3-4-a-1", "a", true)]),
    );
    let mut doc: Value =
        serde_json::from_str(&fs::read_to_string(late.join("result.json")).unwrap()).unwrap();
    doc["timestamp"] = json!(200);
    doc["model"] = json!("newer");
    fs::write(late.join("result.json"), doc.to_string()).unwrap();
    let newest = || crate::mcp::tools::bench_results(&root).unwrap()[0]["model"].clone();
    assert_eq!(newest(), "newer");
    call(&root, "bench-3-4 lost --reason x").unwrap();
    assert_eq!(newest(), "m");
    let runs = crate::mcp::tools::agent_runs(&root, &Default::default()).unwrap();
    let runs = runs["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 4);
    let lost = runs.iter().find(|r| r["run_id"] == "lost").unwrap();
    assert_eq!(lost["struck"]["reason"], "x");
    assert!(runs.iter().filter(|r| r["struck"].is_object()).count() == 1);
}

fn failures() -> Vec<Value> {
    let mut rows = ledger();
    for r in &mut rows {
        if r["run_id"] == "lost" {
            if r["event"] == "start" {
                r["effort"] = json!("high");
                r["ts"] = json!("2026-12-18T01:00:00Z");
            }
            if r["event"] == "end" {
                r["cause"] = json!("failed");
                r["cause_line"] = json!("wrong environment");
                r["stderr_tail"] = json!("no runtime\nwrong environment");
            }
        }
    }
    rows
}

#[test]
fn batch_preview_matches_apply_and_undo() {
    let root = state("batch", &failures());
    let before = records(&root);
    let ask = |where_: &str| -> Value {
        serde_json::from_str(
            &call(&root, &format!("--where {where_} --reason broken --json")).unwrap(),
        )
        .unwrap()
    };
    assert!(call(&root, "--where --reason missing --yes").is_err());
    let filters = [
        "--agent Codex",
        "--model m",
        "--effort high",
        "--task T1::P",
        "--since 2026-12-18",
        "--until 2026-12-18",
        "--cause failed",
        "--match no~runtime",
    ];
    for (f, n) in filters.iter().zip([2, 3, 1, 3, 1, 3, 1, 1]) {
        assert_eq!(ask(f)["count"], n, "{f}");
    }
    assert_eq!(ask("--until 2026-12-17")["count"], 2);
    assert_eq!(ask("--model m --include-landed")["count"], 4);
    assert_eq!(ask("--agent Grok --effort high")["count"], 0);
    assert_eq!(ask(&filters.join(" "))["sample"], json!(["lost"]));
    let preview = ask("--agent Codex");
    assert_eq!(before, records(&root));
    // The same out of the tables, and they stay as they are.
    crate::ledger::db::build(&root).unwrap();
    let tables = || fs::read(crate::store::ledger_db(&root)).unwrap();
    let was = tables();
    assert_eq!(ask("--agent Codex")["figures"], preview["figures"]);
    assert!(tables() == was);
    let saved = ask("--agent Codex --yes");
    assert_eq!(preview["sample"], saved["struck"]);
    assert_eq!(preview["figures"], saved["figures"]);
    for key in ["rating ", "profile ", "cost "] {
        assert!(
            saved["figures"]
                .as_object()
                .unwrap()
                .keys()
                .any(|name| name.starts_with(key)),
            "{key}"
        );
    }
    assert_eq!(saved["figures"]["all"]["before"]["runs"], 4);
    assert_eq!(saved["figures"]["all"]["after"]["runs"], 2);
    let batch = saved["batch"].as_str().unwrap();
    assert_eq!(call(&root, "--list").unwrap().lines().count(), 1);
    assert!(
        call(&root, &format!("--list {batch}"))
            .unwrap()
            .contains("lost")
    );
    assert!(!Strikes::load(&root).unwrap().has("good"));
    call(&root, &format!("--undo {batch}")).unwrap();
    assert_eq!(Strikes::load(&root).unwrap().ids().count(), 0);
}

fn propose(root: &Path, words: &str) -> io::Result<Value> {
    let args = words
        .split_whitespace()
        .map(|s| OsString::from(s.replace('~', " ")))
        .chain(["--json".into(), "--root".into(), root.as_os_str().into()]);
    let said = feedback::cli(args.collect(), true, owner)?;
    Ok(serde_json::from_str(&said).unwrap())
}

#[test]
fn feedback_review_is_owner_only_and_known_problems_follow_the_line() {
    let mut rows = failures();
    let repeat = |id: &str| json!({"event":"end","agent":"Other","run_id":id,"ts":"2026-12-20T12:00:00Z","cause":"failed","cause_line":"wrong environment"});
    rows.push(repeat("another"));
    let root = state("feedback-review", &rows);
    let p = propose(
        &root,
        "lost --by m --reason bad~setup --evidence no~runtime --fix reinstalled",
    )
    .unwrap();
    let id = p["pending"][0]["flag_id"].as_str().unwrap();
    assert!(!Strikes::load(&root).unwrap().has("lost"));
    assert!(propose(&root, &format!("--accept {id} --by m")).is_err());
    let saved = propose(&root, &format!("--accept {id}")).unwrap();
    assert_eq!(saved["similar"], json!(["another"]));
    assert!(Strikes::load(&root).unwrap().has("lost"));
    assert!(Strikes::load(&root).unwrap().feedback.pending.is_empty());
    assert!(propose(&root, &format!("--refuse {id}")).is_err());
    rows.push(repeat("later"));
    write(&root, &rows);
    let d = crate::run::explain::explain(&root, "later").unwrap();
    assert!(crate::run::explain::text(&d).contains("Known problem: bad setup; fix: reinstalled"));
    assert!(!Strikes::load(&root).unwrap().has("later"));
    call(&root, "--undo lost --by another").unwrap();
    assert!(Strikes::load(&root).unwrap().has("lost"));
    call(&root, "--undo lost").unwrap();
    assert!(!Strikes::load(&root).unwrap().has("lost"));
    assert_eq!(
        propose(
            &root,
            "lost --by checker --reason bad --evidence no~runtime"
        )
        .unwrap()["pending"][0]["run_id"],
        "lost"
    );
}

#[test]
fn a_flag_waits_whatever_stands_behind_it_and_what_aeon_read_does_not() {
    let mut rows = failures();
    rows.push(json!({"event":"end","run_id":"setup","cause":"permission"}));
    let root = state("feedback-supported", &rows);
    let p = propose(
        &root,
        "lost bad setup --by checker --reason configuration --evidence no~runtime",
    )
    .unwrap();
    assert_eq!(p["struck"], json!([]));
    assert_eq!(p["pending"].as_array().unwrap().len(), 3);
    let strikes = Strikes::load(&root).unwrap();
    assert!(!strikes.has("lost"), "a flag with evidence waits too");
    let own = strikes.get("setup").unwrap();
    assert_eq!((own.from, own.decided_by.as_str()), ("cause", "Aeon"));
    let waiting = &p["pending"][0];
    assert_eq!(waiting["run_id"], "bad");
    assert!(!Strikes::load(&root).unwrap().has("bad"));
    propose(
        &root,
        &format!("--refuse {}", waiting["flag_id"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(Strikes::load(&root).unwrap().feedback.pending.len(), 2);
    call(&root, "bad --by checker --reason invalid").unwrap();
    assert!(!Strikes::load(&root).unwrap().has("bad"));
    let event = json!({"event":"flag","run_id":"only","reason":"missing","by":"Grok"});
    crate::store::record::run(&root, &["event".into(), event.to_string()]).unwrap();
    assert_eq!(Strikes::load(&root).unwrap().feedback.pending.len(), 4);
}

#[test]
fn feedback_mcp_previews_all_three_writers_and_checks_model() {
    let root = state("feedback-mcp", &failures());
    let before = records(&root);
    let tool = |name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        let reply = crate::mcp::handle(&root, &req.to_string()).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let args = json!({"run_ids":["lost"],"by":"checker","reason":"bad","evidence":"no runtime"});
    for name in ["flag_runs", "strike_runs"] {
        let preview = tool(name, args.clone());
        assert_eq!(preview["count"], 0);
        assert_eq!(preview["pending"][0]["run_id"], "lost");
    }
    assert_eq!(before, records(&root));
    let mut apply = args;
    apply["dry_run"] = false.into();
    apply["by"] = "m".into();
    assert_eq!(
        tool("strike_runs", apply.clone())["pending"][0]["run_id"],
        "lost"
    );
    assert!(!Strikes::load(&root).unwrap().has("lost"));
    apply["by"] = "checker".into();
    let told = tool("strike_runs", apply);
    assert_eq!(told["struck"], json!([]));
    assert_eq!(
        told["why_not"]["lost"],
        "checker is no orchestrator whose key this account has"
    );
    assert!(!Strikes::load(&root).unwrap().has("lost"));
    // Nor does a program take back what the person decided.
    call(&root, "lost --reason x").unwrap();
    let undo = json!({"match":"no runtime","by":"checker","dry_run":false});
    assert_eq!(tool("unstrike_runs", undo)["skipped"], json!(["lost"]));
    assert!(Strikes::load(&root).unwrap().has("lost"));
}

/// One that took the variables of its run away is told by its processes.
#[test]
fn a_worker_without_a_name_does_not_decide_as_the_owner() {
    use crate::run::control::testing::{Sign, pretend};
    let agent = Sign::Variable("AEON_FEEDBACK_AGENT", "AgentA");
    for (sign, by) in [(Sign::Processes, "a worker"), (agent, "AgentA")] {
        let root = state("strike-worker", &ledger());
        let _inside = pretend(sign);
        execute(args(&root, "bad --reason x")).unwrap();
        let strikes = Strikes::load(&root).unwrap();
        assert!(!strikes.has("bad"));
        let waits = strikes.feedback.pending.values().next().unwrap();
        assert_eq!(waits["by"], by);
        assert!(
            crate::identity::Book::load(&root, false)
                .unwrap()
                .all
                .is_empty()
        );
    }
}

#[test]
fn feedback_writers_keep_both_and_reasons_are_bounded_and_ranked() {
    let root = state("feedback-writers", &failures());
    for bad in ["x".repeat(501), "bad\u{1b}".into(), "x~\u{7}".into()] {
        assert!(call(&root, &format!("lost --reason {bad}")).is_err());
    }
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for id in ["lost", "bad"] {
            let (gate, dir) = (&gate, &root);
            scope.spawn(move || {
                gate.wait();
                call(dir, &format!("{id} --reason z")).unwrap();
            });
        }
    });
    call(&root, "only --reason a").unwrap();
    // Two that decide on one run at once: one record, and the other is told.
    let once = state("feedback-same", &failures());
    let gate = std::sync::Barrier::new(8);
    let said: Vec<String> = std::thread::scope(|scope| {
        let ask = || {
            gate.wait();
            call(&once, "lost --reason z").unwrap()
        };
        let all: Vec<_> = (0..8).map(|_| scope.spawn(ask)).collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(said.iter().filter(|s| *s == "lost struck").count(), 1);
    let kept = events(&once).unwrap();
    assert_eq!(kept.iter().filter(|e| e["event"] == STRIKE).count(), 1);
    let strikes = Strikes::load(&root).unwrap();
    let left = Left::of(&strikes.keep(events(&root).unwrap())).json();
    assert_eq!(left["runs"], 3);
    assert_eq!(left["reasons"][0]["reason"], "record: z");
    assert_eq!(
        line(&left).unwrap(),
        format!(
            "left out 3 runs: 2 record: z; 1 record: a; decided by {} 3",
            me()
        )
    );
}

#[test]
fn feedback_preview_is_bounded_and_landing_requires_opt_in() {
    let rows: Vec<_> = (0..23)
        .map(|i| end(&format!("r{i:02}"), "Codex", "failed", 10))
        .collect();
    let root = state("feedback-sample", &rows);
    let before = records(&root);
    let d: Value = serde_json::from_str(
        &call(&root, "--where --cause failed --reason mismatch --json").unwrap(),
    )
    .unwrap();
    assert_eq!(d["count"], 23);
    assert_eq!(d["sample"].as_array().unwrap().len(), 20);
    assert_eq!(d["sample"][19], "r19");
    assert_eq!(records(&root), before);
    let root = state("feedback-landed", &ledger());
    call(&root, "good --reason wrong").unwrap();
    assert!(!Strikes::load(&root).unwrap().has("good"));
    call(&root, "good --reason wrong --include-landed").unwrap();
    assert!(Strikes::load(&root).unwrap().has("good"));
}

/// A run whose records name no agent is in no figure's way, and is listed.
#[test]
fn the_list_names_the_runs_without_an_agent() {
    let root = crate::scratch::test_dir("strike-nameless");
    std::fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    let rows = [
        json!({"event":"outcome","run_id":"claude-T1-1","result":"failed","ts":"2026-12-01T00:00:00Z"}),
        json!({"event":"end","run_id":"b","agent":"Codex"}),
    ];
    let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(crate::store::records_file(&root), text).unwrap();
    assert_eq!(
        call(&root, "--list").unwrap(),
        "claude-T1-1  2026-12-01T00:00:00Z  record incomplete: no agent named"
    );
    call(&root, "claude-T1-1 --reason wrong").unwrap();
    assert!(Strikes::load(&root).unwrap().has("claude-T1-1"));
}

/// Ana set this up, and `orch` works for her: it created `a` and `b`, did
/// `own` itself, and nobody created `free`.
fn people(name: &str) -> crate::scratch::Scratch {
    let root = state(name, &[]);
    let identity = |words: &str| crate::identity::execute(args(&root, words)).unwrap();
    identity("create Ana --kind person");
    identity("create orch --kind orchestrator --model big-1");
    let event = |e: Value| {
        crate::store::record::append(&root, e.as_object().unwrap().clone()).unwrap();
    };
    for (run, model) in [
        ("a", "small"),
        ("b", "small"),
        ("own", "big-1"),
        ("free", "small"),
    ] {
        if run != "free" {
            let words =
                format!("created --run-id {run} --orchestrator orch --agent W --model {model}");
            let words: Vec<_> = words.split(' ').map(str::to_owned).collect();
            let said = crate::store::record::run(&root, &words).unwrap();
            assert_eq!(said, format!("{run} is a task of orch"));
        }
        event(
            json!({"event":"start","run_id":run,"agent":"W","model":model,"ts":"2026-12-20T10:00:00Z"}),
        );
        event(
            json!({"event":"end","run_id":run,"exit":1,"cause":"failed","cause_line":"no net","ts":"2026-12-20T11:00:00Z"}),
        );
    }
    Fake::of(&root).questions();
    root
}

fn by(root: &Path, id: &str) -> Option<String> {
    Strikes::load(root)
        .unwrap()
        .get(id)
        .map(|s| s.decided_by.clone())
}

#[test]
fn each_command_decides_only_for_who_may() {
    let root = people("decide-commands");
    let asked = || Fake::of(&root).questions();
    let validate = |words: &str| feedback::validate_as(args(&root, words), owner);
    let dispute = |words: &str| feedback::dispute_as(args(&root, words), owner);

    // A flag is no decision, also of one who may decide.
    propose(&root, "b --by orch --reason look").unwrap();
    assert_eq!(by(&root, "b"), None);
    assert_eq!(Strikes::load(&root).unwrap().feedback.pending.len(), 1);
    // The orchestrator on its own run: at once, and nobody is asked.
    call(&root, "a --reason no~net --fault setup --by orch").unwrap();
    assert_eq!(by(&root, "a").unwrap(), "orch (orchestrator)");
    // On what it did itself, and on a run of nobody, it only flags.
    for (run, why) in [
        ("own", "did the work itself"),
        ("free", "did not create the task"),
    ] {
        let said = call(&root, &format!("{run} --reason no~net --by orch")).unwrap();
        assert!(
            said.contains(&format!("{run}  not decided: orch {why}")),
            "{said}"
        );
        assert!(said.contains("to review: no net (by orch)"), "{said}");
        assert_eq!(by(&root, run), None);
    }
    let said = validate("free --by orch").unwrap();
    assert!(
        said.contains("free  not decided: orch did not create the task"),
        "{said}"
    );
    assert!(asked().is_empty());

    // Anybody disputes it, and the one who set this up settles it.
    let said = dispute("a --reason it~did~work --by W").unwrap();
    assert_eq!(said, "a  disputed: it did work (by W, unsigned)");
    assert_eq!(dispute("--list").unwrap(), said);
    assert_eq!(by(&root, "a").unwrap(), "orch (orchestrator)");
    let doc = crate::run::explain::explain(&root, "a").unwrap();
    let text = crate::run::explain::text(&doc);
    for part in [
        "Counts in no figure: setup: no net (decided by orch (orchestrator))",
        &format!(
            "Signed by orch (orchestrator) with the key {}",
            doc["decided_key"].as_str().unwrap()
        ),
        "Task of orch, for Ana",
        "Disputed by W: it did work",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert!(asked().is_empty());
    dispute("a --settle valid --reason seen").unwrap();
    let questions = asked();
    assert_eq!(questions.len(), 1);
    assert!(questions[0].contains(". Sign: settle the dispute: count the run "));
    assert!(
        questions[0].contains(r#""run_id":"a""#) && questions[0].contains(r#""reason":"seen""#)
    );
    assert_eq!(by(&root, "a"), None);
    assert_eq!(dispute("--list").unwrap(), "no open dispute");
    let again = dispute("a --settle invalid --reason seen").unwrap_err();
    assert_eq!(
        again.to_string(),
        "not decided: there is no open dispute about it"
    );
    let said = call(&root, "a --reason again --by orch").unwrap();
    assert!(said.contains("Ana (administrator) settled it"), "{said}");

    // The flag that waited is Ana's to accept.
    let pending = Strikes::load(&root).unwrap().feedback.pending.clone();
    let (id, _) = pending.iter().find(|(_, p)| p["run_id"] == "free").unwrap();
    let refused = propose(&root, &format!("--accept {id} --by orch")).unwrap_err();
    assert!(refused.to_string().contains("did not create the task"));
    propose(&root, &format!("--accept {id}")).unwrap();
    assert_eq!(by(&root, "free").unwrap(), "Ana (administrator)");
    let questions = asked();
    assert_eq!(questions.len(), 1);
    assert!(questions[0].contains(". Sign: leave the run out of the figures "));
    assert!(
        questions[0].contains(r#""run_id":"free""#)
            && questions[0].contains(r#""reason":"no net""#)
    );
    validate("free").unwrap();
    assert_eq!(by(&root, "free"), None);

    for words in [
        "",
        "a",
        "a b --reason x",
        "--list a",
        "a --settle maybe --reason x",
        "a --settle valid --fault setup --reason x",
        "a --settle valid --reason x --by orch",
    ] {
        let why = dispute(words).unwrap_err().to_string();
        assert_eq!(why, crate::WRONG_WORDS, "{words}");
    }
    assert_eq!(validate("").unwrap_err().to_string(), crate::WRONG_WORDS);
    assert!(dispute("no-run --reason x").is_err() && validate("no-run").is_err());
}

#[test]
fn only_a_signed_decision_names_a_key() {
    let strike = json!({"event":"strike","run_id":"r","reason":"x","by":"s","signer":"SHA256:x"});
    let strikes = Strikes::from_events(&[strike]);
    let strike = strikes.get("r").unwrap();
    assert_eq!(strike.decided_by, "s (unsigned)");
    assert_eq!(strike.key, None);
}

#[test]
fn a_person_is_asked_once_and_a_no_writes_nothing() {
    let root = people("decide-once");
    let keys = Fake::of(&root);
    let before = records(&root);
    keys.say_no(true);
    let why = call(&root, "a b --reason no~net").unwrap_err().to_string();
    assert_eq!(
        why,
        "nothing was written, as a decision counts only with a signature: not signed"
    );
    assert_eq!(records(&root), before);
    assert_eq!(keys.questions().len(), 1);
    keys.say_no(false);
    call(&root, "a b own free --reason no~net").unwrap();
    let asked = keys.questions();
    assert_eq!(asked.len(), 1);
    assert!(
        ["a", "b", "own", "free"]
            .iter()
            .all(|id| asked[0].contains(&format!(r#""run_id":"{id}""#))),
        "{asked:?}"
    );
    for run in ["a", "b", "own", "free"] {
        assert_eq!(by(&root, run).unwrap(), "Ana (administrator)");
    }
}

#[test]
fn the_first_decision_makes_the_persons_key_and_says_so() {
    let root = state("decide-first", &ledger());
    let said = feedback::cli(args(&root, "lost --reason x"), false, owner).unwrap();
    let mut lines = said.lines();
    assert_eq!(lines.next(), Some("lost struck"));
    let made = lines.next().unwrap();
    assert!(
        made.starts_with("made the signing key of ") && made.contains("a software key: SHA256:")
    );
    assert_eq!(
        Fake::of(&root).questions().len(),
        2,
        "for the key, and to sign"
    );
    let said = feedback::cli(args(&root, "bad --reason x"), false, owner).unwrap();
    assert_eq!(said, "bad struck");
}

#[test]
fn a_task_is_claimed_before_its_run_and_once() {
    let root = people("decide-claim");
    let run = |words: &str| {
        let words: Vec<_> = words.split(' ').map(str::to_owned).collect();
        crate::store::record::run(&root, &words).map_err(|e| e.to_string())
    };
    for (words, why) in [
        ("created --run-id x", "missing --orchestrator"),
        ("created --orchestrator orch", "missing --run-id"),
        (
            "created --run-id x --run-id y --orchestrator orch",
            "--run-id given twice",
        ),
        (
            "created --run-id free --orchestrator orch",
            "the run was there before it",
        ),
        (
            "created --run-id a --orchestrator orch",
            "the run has an orchestrator already",
        ),
        (
            "created --run-id x --orchestrator Ana",
            "Ana is a person, no orchestrator",
        ),
        (
            "created --run-id x --orchestrator orch --for Ben",
            "Ben is no person with an identity here",
        ),
    ] {
        assert_eq!(run(words).unwrap_err(), why, "{words}");
    }
    for (kind, why) in [
        ("identity", "use aeon identity"),
        ("created", "use aeon record created"),
        ("dispute", "use aeon dispute"),
    ] {
        let event = json!({"event": kind, "run_id": "a"}).to_string();
        let said = crate::store::record::run(&root, &["event".into(), event]).unwrap_err();
        assert_eq!(said.to_string(), why);
    }
}
