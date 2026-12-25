// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::run::supervise::runs_on;

const START: &str = r#"{"schema":1,"type":"start","ts":"2024-02-29T00:00:00.000Z","agent":"café","task":"T262","run_id":"old","cwd":"/work","command":"safe"}"#;
/// Long after all of these runs.
const LATER: u64 = 2_000_000_000_000;

/// What `aeon runs` prints of the logs below `root`.
pub(in crate::run) fn printed(root: &Path, state: &Path, config: Option<&Path>) -> Value {
    let mut out = Vec::new();
    runs_on(root, state, config, None, &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

/// The flags of a log at its last row.
pub(in crate::run) fn check(actions: &[Value], p: &Policy) -> Vec<Flag> {
    let mut run = Run::default();
    let mut now = 0;
    for (i, a) in actions.iter().enumerate() {
        run.apply(a, p, i + 1);
        now = a["ts"].as_str().and_then(millis).unwrap_or(now);
    }
    let nowhere = Path::new("no such folder");
    let flags = run.flags(nowhere, p, &Quotas::default(), now);
    flags.into_keys().collect()
}

/// One look of `aeon watch` at the time `now`: the rows it prints.
fn look(tail: &mut Tail, dir: &Path, p: &Policy, now: u64, each: bool) -> Vec<Value> {
    let mut out = Vec::new();
    tail.watch(dir, p, &Quotas::default(), now, each, &mut out)
        .unwrap();
    let rows = serde_json::Deserializer::from_slice(&out).into_iter();
    rows.map(Result::unwrap).collect()
}

fn states(rows: &[Value]) -> Vec<&str> {
    rows.iter().map(|r| r["state"].as_str().unwrap()).collect()
}

#[test]
fn lists_live_and_ended_with_policy() {
    let dir = crate::scratch::test_dir("runs");
    let other = dir.join("nested");
    fs::create_dir(&other).unwrap();
    let policy = dir.join("policy.json");
    fs::write(&policy,r#"{"forbidden_commands":["bad"],"no_network_agents":["café"],"idle_minutes":1,"max_duration_minutes":2}"#).unwrap();
    let log = |dir: &Path, start: &str, rows: &str| {
        fs::write(dir.join(LOG), format!("{start}\n{rows}")).unwrap();
    };
    log(
        &dir,
        START,
        r#"{"schema":1,"type":"proc_start","run_id":"old","pid":11,"command":"bin/bad.exe arg"}
{"schema":1,"type":"net","run_id":"old","pid":11}
{"schema":1,"type":"file","run_id":"old","op":"write","path":"/work2/file"}
{"schema":1,"type":"sample","run_id":"old","cpu_ms":33,"peak_memory":444}
"#,
    );
    log(
        &other,
        &START.replace("old", "clean").replace("café", "other"),
        r#"{"schema":1,"type":"proc_start","run_id":"clean","pid":12,"command":"safe bad"}
{"schema":1,"type":"net","run_id":"clean"}
{"schema":1,"type":"file","run_id":"clean","op":"write","path":"/work/file"}
{"schema":1,"type":"resources","run_id":"clean","cpu_ms":2,"peak_memory":99}
{"schema":1,"type":"end","run_id":"clean","exit_code":3,"duration_ms":500}
"#,
    );
    let rows = printed(&dir, &dir, Some(&policy));
    let expect = |row: &Value, expected: Value| {
        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(&row[key], value, "{key} of {row}");
        }
    };
    expect(
        &rows[0],
        json!({"agent":"café","task":"T262","run_id":"old","state":"stalled","process_count":1,
            "cpu_ms":33,"peak_memory":444,"exit_code":null,
            "flags":["duration_cap","forbidden_command","network","no_output","outside_worktree"]}),
    );
    expect(
        &rows[1],
        json!({"run_id":"clean","state":"closed","elapsed_ms":500,"process_count":1,"cpu_ms":2,
            "peak_memory":99,"exit_code":3,"flags":[]}),
    );
}

/// The two commands read one log the same way, a pause included.
#[test]
fn runs_and_watch_say_the_same_of_a_pause() {
    let dir = crate::scratch::test_dir("same");
    let ago = |minutes: u64| log::stamp(clock() - minutes * 60_000);
    let row = |kind: &str, minutes: u64, more: Value| {
        let mut row = json!({"schema":1,"type":kind,"run_id":"r","ts":ago(minutes)});
        row.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        format!("{row}\n")
    };
    // Six hours, nearly all of them a pause. The work before it counts.
    let steps = [
        (row("waiting", 381, json!({"agent":"A"})), "paused"),
        (row("start", 380, json!({"agent":"A"})), "stalled"),
        (
            row("sample", 360, json!({"last_progress":ago(360)})),
            "stalled",
        ),
        (row("signal", 358, json!({"outcome":"paused"})), "paused"),
        (
            row(
                "signal",
                5,
                json!({"outcome":"resumed","paused_ms":353 * 60_000}),
            ),
            "running",
        ),
        (
            row("end", 0, json!({"exit_code":1,"duration_ms":380 * 60_000})),
            "closed",
        ),
    ];
    let mut text = String::new();
    let mut tail = Tail::default();
    for (row, state) in steps {
        text.push_str(&row);
        fs::write(dir.join(LOG), &text).unwrap();
        let runs = printed(&dir, &dir, None);
        assert_eq!(runs[0]["state"], state, "{row}");
        assert_eq!(
            states(&look(&mut tail, &dir, &Policy::default(), clock(), true)).last(),
            Some(&state)
        );
    }
}

/// One folder with trouble does not hide the runs of the others.
#[test]
fn a_bad_folder_does_not_stop_the_others() {
    use crate::run::supervise::Command;
    let root = crate::scratch::test_dir("bad-folder");
    let end = r#"{"schema":1,"type":"end","run_id":"old","exit_code":0,"duration_ms":9,"timed_out":true}"#;
    for id in ["bad", "good"] {
        let log = format!("{START}\n{end}\n").replace("old", id);
        fs::create_dir(root.join(id)).unwrap();
        fs::write(root.join(id).join(LOG), log).unwrap();
    }
    // Its flags cannot be written.
    fs::create_dir(root.join("bad/flags.jsonl")).unwrap();
    let ids = |rows: &Value| {
        let rows = rows.as_array().unwrap().iter();
        rows.map(|r| r["run_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&printed(&root, &root, None)), ["bad", "good"]);
    // A log that cannot be read leaves its own row out.
    let mut notes = Notes::default();
    let dirs = log_dirs(&root, &mut notes).unwrap();
    let read = |dir: &Path| match dir.ends_with("bad") {
        true => Err(io::ErrorKind::PermissionDenied.into()),
        false => inspect(dir, |_| {}),
    };
    let rows = rows(dirs, &root, None, &mut notes, read).unwrap();
    assert_eq!(ids(&json!(rows)), ["good"]);
    let stop = Command::Stop("good".into()).execute(&root, None);
    assert_eq!(stop.unwrap_err().to_string(), "run already ended");
}

#[test]
fn watch_reads_whole_lines_only_and_prints_a_state_once() {
    let dir = crate::scratch::test_dir("watch");
    let p = Policy {
        idle_minutes: Some(1),
        no_network_agents: vec!["café".into()],
        ..Policy::default()
    };
    let mut log = File::create(dir.join(LOG)).unwrap();
    writeln!(log, "{START}").unwrap();
    let mut tail = Tail::default();
    let rows = look(&mut tail, &dir, &p, LATER, false);
    assert_eq!(rows[0]["flags"], json!(["no_output"]));
    assert!(rows[0].get("flag_details").is_none());
    write!(log, r#"{{"schema":1,"type":"net","#).unwrap();
    assert!(look(&mut tail, &dir, &p, LATER, true).is_empty());
    assert!(!tail.run.flags.contains_key("network"));
    writeln!(log, r#""run_id":"old"}}"#).unwrap();
    assert!(look(&mut tail, &dir, &p, LATER, true).is_empty());
    assert!(tail.run.flags.contains_key("network"));
}

#[test]
fn watch_prints_each_change_of_state_until_the_review_is_due() {
    let dir = crate::scratch::test_dir("review");
    let start = millis("2024-02-29T00:00:00.000Z").unwrap();
    let mut log = File::create(dir.join(LOG)).unwrap();
    let mut tail = Tail::default();
    let mut rows = Vec::new();
    let mut at = |row: &str, ms: u64| {
        if !row.is_empty() {
            writeln!(log, "{row}").unwrap();
        }
        rows.extend(look(&mut tail, &dir, &Policy::default(), start + ms, false));
    };
    at(START, 0);
    at("", 1);
    at(
        r#"{"schema":1,"type":"sample","run_id":"old","cpu_ms":0}"#,
        600_000,
    );
    at(
        r#"{"schema":1,"type":"sample","run_id":"old","last_progress":"2024-02-29T00:11:00.000Z"}"#,
        660_000,
    );
    at(
        r#"{"schema":1,"type":"end","run_id":"old","exit_code":0,"duration_ms":700000}"#,
        700_000,
    );
    at("", 700_000 + 7_199_999);
    at("", 700_000 + 7_200_000);
    let ledger = dir.join("ledger.jsonl");
    let verdict = |run: &str| json!({"run_id":run,"event":"verdict","verdict":"done"}).to_string();
    fs::write(&ledger, verdict("other")).unwrap();
    at("", 7_950_000);
    fs::write(&ledger, verdict("old")).unwrap();
    at("", 8_000_000);
    assert_eq!(
        states(&rows),
        [
            "running",
            "quiet",
            "running",
            "closed",
            "finished-unreviewed",
            "closed"
        ]
    );
    assert_eq!(rows[4]["last_progress"], "2024-02-29T00:11:00.000Z");
}

#[test]
fn a_recorded_stall_outlasts_the_end() {
    let dir = crate::scratch::test_dir("stall");
    fs::write(dir.join(LOG),format!(r#"{START}
{{"type":"sample","schema":1,"run_id":"old","state":"stalled","last_progress":"2024-02-29T00:01:00.000Z"}}
{{"type":"resources","schema":1,"run_id":"old","cpu_ms":50,"ts":"2024-02-29T00:31:00.000Z"}}
{{"type":"end","schema":1,"run_id":"old","exit_code":-1,"duration_ms":1860000}}
"#)).unwrap();
    let mut tail = Tail::default();
    let rows = look(&mut tail, &dir, &Policy::default(), LATER, false);
    assert_eq!(states(&rows), ["stalled"]);
    assert_eq!(rows[0]["last_progress"], "2024-02-29T00:01:00.000Z");
    assert!(look(&mut tail, &dir, &Policy::default(), LATER, true).is_empty());
}

#[test]
fn gemini_gpt_in_run_views() {
    let dir = crate::scratch::test_dir("gemini");
    for name in ["Gemini-AG (Claude/GPT)", "Gemini-GPT"] {
        fs::write(dir.join(LOG), format!("{}\n", START.replace("café", name))).unwrap();
        let summary = crate::run::summarize(&dir, &[]).unwrap();
        assert_eq!(summary.agent, "Gemini-GPT");
        assert_eq!(printed(&dir, &dir, None)[0]["agent"], "Gemini-GPT");
    }
}

#[test]
fn weekly_quota_tracks_ledger_changes_without_new_actions() {
    let root = crate::scratch::test_dir("quota");
    let logs = root.join("logs");
    let dir = logs.join("day/task");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir(crate::store::ledger_dir(&root)).unwrap();
    let config = root.join("policy.json");
    fs::write(&config, r#"{"quota_cap_points":2.5,"spend_cap_usd":1.25}"#).unwrap();
    let p = Policy::load(&config).unwrap();
    fs::write(
        dir.join(LOG),
        concat!(
            "{\"schema\":1,\"type\":\"start\",\"run_id\":\"r\",\"agent\":\"codex\"}\n",
            "{\"schema\":1,\"type\":\"spend\",\"run_id\":\"r\",\"cost_usd\":1.26}\n"
        ),
    )
    .unwrap();
    let mut ledger =
        File::create(crate::store::ledger_dir(&root).join("2026-12-14.jsonl")).unwrap();
    writeln!(
        ledger,
        "{}",
        json!({"event":"start","agent":"Codex","run_id":"r",
        "ts":"2026-12-18T10:00:00Z","window":"weekly","quota_before_pct":40,
        "quota_reset":"2026-12-19T00:00:00Z"})
    )
    .unwrap();
    let mut quotas = Quotas::default();
    let mut tail = Tail::default();
    for (agent, window, at, used, reset, breach) in [
        ("Codex", "weekly", "10:01", 42.5, 19, false),
        ("Other", "weekly", "10:02", 90., 19, false),
        ("Codex", "5h", "10:03", 99., 19, false),
        ("Codex", "weekly", "10:05", 42.51, 19, true),
        ("Codex", "weekly", "10:04", 41., 19, true),
        // Within a week of start, so only the reset mismatch rules it out.
        ("Codex", "weekly", "10:06", 50., 20, false),
        ("Codex", "weekly", "10:07", 50., 26, false),
    ] {
        writeln!(
            ledger,
            "{}",
            json!({"event":"probe","agent":agent,"window":window,
            "ts":format!("2026-12-18T{at}:00Z"),"used_pct":used,
            "resets_at":format!("2026-12-{reset}T00:00:00Z")})
        )
        .unwrap();
        quotas.refresh(&root).unwrap();
        tail.read(&dir, &p).unwrap();
        let row = tail.row(&dir, &p, &quotas, 0).unwrap().unwrap();
        let flags = if breach {
            json!(["quota_cap", "spend_cap"])
        } else {
            json!(["spend_cap"])
        };
        assert_eq!(row["flags"], flags, "{at}");
        assert_eq!(printed(&logs, &root, Some(&config))[0]["flags"], flags);
    }
    drop(ledger);
}

#[test]
fn the_weekly_cap_also_counts_readings_only_the_database_holds() {
    let root = crate::scratch::test_dir("quota-db");
    fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    let start = json!({"event":"start","agent":"Codex","run_id":"r",
        "ts":"2026-12-18T10:00:00Z","window":"weekly","quota_before_pct":40,
        "quota_reset":"2026-12-22T00:00:00Z"});
    fs::write(crate::store::records_file(&root), format!("{start}\n")).unwrap();
    let db = rusqlite::Connection::open(crate::store::ledger_db(&root)).unwrap();
    db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
    let mut quotas = Quotas::default();
    quotas.refresh(&root).unwrap();
    let p = Policy {
        quota_cap_points: Some(2.5),
        ..Policy::default()
    };
    assert_eq!(quotas.over("r", "Codex", None, &p), None);
    // `aeon run` stores Codex's week under its position.
    let blob = "x".repeat(8192);
    db.execute_batch(&format!(
        "INSERT INTO quota VALUES('Codex','primary','2026-12-18T10:05:00Z',43,
         '2026-12-22T00:00:00Z','{blob}')"
    ))
    .unwrap();
    quotas.refresh(&root).unwrap();
    assert!(quotas.over("r", "Codex", None, &p).is_some());
    drop(db);
}

#[test]
fn policy_flags_survive_repeated_watch_and_runs() {
    let root = crate::scratch::test_dir("flags");
    let dir = root.join("logs/day/task");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(LOG), concat!(
        "{\"schema\":1,\"type\":\"start\",\"run_id\":\"r\",\"agent\":\"offline\",\"task\":\"T1\",\"ts\":\"2026-01-01T00:00:00Z\"}\n",
        "{\"schema\":1,\"type\":\"net\",\"run_id\":\"r\"}\n"
    )).unwrap();
    let config = root.join("policy.json");
    fs::write(&config, r#"{"no_network_agents":["offline"]}"#).unwrap();
    let policy = Policy::load(&config).unwrap();
    let now = millis("2026-01-01T01:00:00.000Z").unwrap();
    for _ in 0..2 {
        look(&mut Tail::default(), &dir, &policy, now, true);
    }
    let path = dir.join("flags.jsonl");
    let original = fs::read_to_string(&path).unwrap();
    printed(&root, &root, Some(&config));
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(original.lines().count(), 1);
    let flag: Value = serde_json::from_str(&original).unwrap();
    assert_eq!(flag["flag"], "network");
    assert_eq!(flag["task"], "T1");
    fs::remove_file(dir.join(LOG)).unwrap();
    let summary = crate::ledger::db::build(&root).unwrap();
    assert_eq!((summary.rows, summary.skips), (1, 0));
    use crate::report::hourly::{document, parse_time};
    let doc = document(
        &root,
        "2026-01-02".parse().unwrap(),
        parse_time("2026-01-02T01:00:00Z").unwrap(),
    )
    .unwrap();
    assert_eq!(doc["cover"]["flags"], json!([flag]));
    let earlier = document(
        &root,
        "2026-01-01".parse().unwrap(),
        parse_time("2026-01-01T01:00:00.000Z").unwrap(),
    )
    .unwrap();
    assert_eq!(earlier["cover"]["flags"], json!([]));
}

#[test]
fn a_run_held_before_its_start_shows_paused_until_it_starts() {
    let mut run = Run::default();
    let row = |kind: &str| json!({"run_id":"r","type":kind,"agent":"Codex","task":"T1"});
    run.apply(&row("waiting"), &Policy::default(), 1);
    assert!(run.paused);
    assert_eq!((&*run.id, &*run.agent, &*run.task), ("r", "Codex", "T1"));
    run.apply(&row("start"), &Policy::default(), 1);
    assert!(!run.paused);
}
#[test]
fn watch_recovers_loop_stop_from_matching_ledger_end() {
    let dir = crate::scratch::test_dir("loop-end");
    fs::write(dir.join(LOG), concat!(
        "{\"schema\":1,\"type\":\"start\",\"run_id\":\"r\",\"ts\":\"2026-01-01T00:00:00.000Z\"}\n",
        "{\"schema\":1,\"type\":\"end\",\"run_id\":\"r\",\"ts\":\"2026-01-01T00:02:00.000Z\",\"exit_code\":-1,\"stopped\":true}\n"
    )).unwrap();
    let end = json!({"event":"end","run_id":"r","exit":-1,
        "reason":"looping: retry x121","last_progress":"2026-01-01T00:01:00.000Z"});
    fs::write(dir.join("ledger.jsonl"), format!("{end}\n")).unwrap();
    let now = millis("2026-01-01T00:03:00.000Z").unwrap();
    let rows = look(&mut Tail::default(), &dir, &Policy::default(), now, true);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["state"], "stalled");
    assert_eq!(rows[1]["last_progress"], end["last_progress"]);
}

#[test]
fn watchdog_end_preserves_progress_without_a_final_sample() {
    for reason in ["stall", "stalled: no progress", "looping: retry x121"] {
        let mut run = Run::default();
        let start = "2026-01-01T00:00:00.000Z";
        for event in [
            json!({"type":"start","run_id":"r","ts":start}),
            json!({"type":"end","run_id":"r","exit_code":-1,
                "reason":reason,"stopped":true,"last_progress":"2026-01-01T00:01:00.000Z"}),
        ] {
            run.apply(&event, &Policy::default(), 1);
        }
        assert_eq!(run.state(run.start + 31 * 60_000), "stalled");
        assert_eq!(run.last(), run.start + 60_000);
    }
}

#[test]
fn probation_watch_uses_recorded_limits_and_review_flag() {
    let start = json!({"type":"start","run_id":"id","probation":true});
    let mut run = Run::default();
    run.apply(&start, &Policy::default(), 1);
    assert_eq!(run.state(run.start + 900_000), "stalled");
    assert!(run.flags.contains_key("review_required"));
}

#[test]
fn output_resets_idle_without_resetting_duration() {
    let dir = crate::scratch::test_dir("idle");
    let p = Policy {
        idle_minutes: Some(1),
        max_duration_minutes: Some(2),
        ..Policy::default()
    };
    let start = millis("2024-02-29T00:00:00.000Z").unwrap();
    let mut run = Run {
        start,
        ..Run::default()
    };
    let flags = |run: &Run, ms| {
        let flags = run.flags(&dir, &p, &Quotas::default(), start + ms);
        flags.into_keys().collect::<Vec<_>>()
    };
    assert!(flags(&run, 59_999).is_empty());
    assert_eq!(flags(&run, 120_000), ["no_output"]);
    run.last_output = start + 120_000;
    assert_eq!(flags(&run, 120_001), ["duration_cap"]);
}

/// The rows a page of the manual shows as JSON.
fn examples(page: &str) -> Vec<Value> {
    let blocks = page.split("```json").skip(1);
    let blocks = blocks.map(|block| block.split("```").next().unwrap());
    blocks.map(|b| serde_json::from_str(b).unwrap()).collect()
}

/// The names of all fields, those within others too.
fn keys(row: &Value) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for (key, value) in row.as_object().into_iter().flatten() {
        let inner = value.as_array().and_then(|rows| rows.first());
        let inner = keys(inner.unwrap_or(value)).into_iter();
        // What shows a flag is another for each.
        let inner = inner.filter(|_| key != "evidence");
        all.extend(inner.map(|k| format!("{key}.{k}")));
        all.insert(key.clone());
    }
    all
}

#[test]
fn the_manual_shows_rows_as_they_are_written() {
    let dir = crate::scratch::test_dir("manual");
    let supervise = examples(include_str!("../../docs/SUPERVISE.md"));
    let [runs, watched, policy, stop] = &supervise[..] else {
        panic!("{supervise:?}")
    };
    let mut log = log::ActionLog::create(&dir.join(LOG), "b").unwrap();
    log.line("start", "\"agent\":\"fixture\"").unwrap();
    crate::run::supervise::write_stop(&mut log, "aeon stop (pid 1)", "graceful").unwrap();
    log.stopped = true;
    log.close_with(1).unwrap();
    let written = fs::read_to_string(dir.join(LOG)).unwrap();
    let written: Vec<Value> = written
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(keys(stop), keys(&written[1]));
    let row = printed(&dir, &dir, None)[0].take();
    assert_eq!(keys(&runs[1]), keys(&row));
    let mut unasked = keys(&row);
    unasked.retain(|key| key != "requested_by" && key != "stop_outcome");
    assert_eq!(keys(&runs[0]), unasked);
    unasked.retain(|key| !key.starts_with("flag_details"));
    assert_eq!(keys(watched), unasked);
    fs::write(dir.join("policy.json"), policy.to_string()).unwrap();
    let p = Policy::load(&dir.join("policy.json")).unwrap();
    assert!(!p.forbidden_commands.is_empty() && !p.no_network_agents.is_empty());
    assert!(p.idle_minutes.is_some() && p.max_duration_minutes.is_some());
    assert!(p.spend_cap_usd.is_some() && p.quota_cap_points.is_some());

    let actions = examples(include_str!("../../docs/ACTIONS.md"));
    let [call, summary] = &actions[..] else {
        panic!("{actions:?}")
    };
    assert_eq!(keys(call), keys(&log::tests::a_model_call()));
    let real = crate::run::summarize(&dir, &[]).unwrap().to_json();
    assert_eq!(keys(summary), keys(&serde_json::from_str(&real).unwrap()));
}

#[test]
fn a_paused_runs_running_time_stands_still_while_its_whole_time_goes_on() {
    const MIN: u64 = 60_000;
    let t0 = millis("2026-12-21T12:00:00.000Z").unwrap();
    let row = |kind: &str, after: u64, more: Value| {
        let mut row = json!({"run_id":"r","type":kind,"agent":"Codex","task":"T1",
            "ts":log::stamp(t0 + after)});
        let more = more.as_object().unwrap().clone();
        row.as_object_mut().unwrap().extend(more);
        row
    };
    let mut run = Run::default();
    let p = Policy::default();
    let times = |run: &Run, after: u64| {
        let row = run.row(&BTreeMap::new(), t0 + after);
        let ms = |key: &str| row[key].as_u64().unwrap() / MIN;
        (ms("running_ms"), ms("paused_ms"), ms("elapsed_ms"))
    };
    run.apply(&row("start", 0, json!({})), &p, 1);
    assert_eq!(times(&run, 10 * MIN), (10, 0, 10));
    run.apply(&row("signal", 10 * MIN, json!({"outcome":"paused"})), &p, 2);
    assert_eq!(times(&run, 10 * MIN), (10, 0, 10));
    assert_eq!(times(&run, 25 * MIN), (10, 15, 25));
    assert_eq!(times(&run, 40 * MIN), (10, 30, 40));
    // It goes on: the pause is over, and what it took is known.
    let resumed = json!({"outcome":"resumed","paused_ms":30 * MIN});
    run.apply(&row("signal", 40 * MIN, resumed), &p, 3);
    assert_eq!(times(&run, 45 * MIN), (15, 30, 45));
    // Its end cuts a second pause short.
    run.apply(&row("signal", 50 * MIN, json!({"outcome":"paused"})), &p, 4);
    let end = json!({"exit_code":0,"duration_ms":55 * MIN});
    run.apply(&row("end", 55 * MIN, end), &p, 5);
    assert_eq!(times(&run, 90 * MIN), (20, 35, 55));
    // A wait before its start is no running time.
    run.apply(&row("waiting", 0, json!({})), &p, 1);
    assert_eq!(times(&run, 7 * MIN), (0, 7, 7));
}
