// SPDX-License-Identifier: BSD-3-Clause
use super::*;
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-replay-{}-{}", generation(), name));
    fs::create_dir_all(&dir).unwrap();
    dir
}

const START: &str = r#"{"schema":1,"type":"start","ts":"2024-02-29T00:00:00.000Z","agent":"café","task":"T262","run_id":"old","cwd":"/work","command":"safe"}"#;

#[test]
fn lists_live_and_ended_with_policy() {
    let dir = scratch("runs");
    let other = dir.join("nested");
    fs::create_dir(&other).unwrap();
    let policy = dir.join("policy.json");
    fs::write(&policy,r#"{"forbidden_commands":["bad"],"no_network_agents":["café"],"idle_minutes":1,"max_duration_minutes":2}"#).unwrap();
    fs::write(
        dir.join("actions.jsonl"),
        format!(
            r#"{START}
{{"schema":1,"type":"proc_start","run_id":"old","pid":11,"command":"bin/bad.exe arg"}}
{{"schema":1,"type":"net","run_id":"old","pid":11}}
{{"schema":1,"type":"file","run_id":"old","op":"write","path":"/work2/file"}}
{{"schema":1,"type":"sample","run_id":"old","cpu_ms":33,"peak_memory":444}}
"#
        ),
    )
    .unwrap();
    fs::write(
        other.join("actions.jsonl"),
        format!(
            r#"{}
{{"schema":1,"type":"proc_start","run_id":"clean","pid":12,"command":"safe bad"}}
{{"schema":1,"type":"net","run_id":"clean"}}
{{"schema":1,"type":"file","run_id":"clean","op":"write","path":"/work/file"}}
{{"schema":1,"type":"resources","run_id":"clean","cpu_ms":2,"peak_memory":99}}
{{"schema":1,"type":"end","run_id":"clean","exit_code":3,"duration_ms":500}}
"#,
            START.replace("old", "clean").replace("café", "other")
        ),
    )
    .unwrap();
    let p = Policy::load(&policy).unwrap();
    let mut rows = vec![];
    for path in discover(&dir).unwrap() {
        let mut tail = Tail::default();
        tail.poll(&path, &p, 2_000_000_000_000, false, io::sink())
            .unwrap();
        rows.push(tail.run.json(2_000_000_000_000));
    }
    let s = format!("[{}]", rows.join(","));
    assert!(s.starts_with("[{") && s.trim_end().ends_with("}]"), "{s}");
    assert!(
        s.contains(r#""agent":"café","task":"T262","run_id":"old","state":"stalled""#),
        "{s}"
    );
    assert!(s.contains(r#""process_count":1,"cpu_ms":33,"peak_memory":444,"exit_code":null,"flags":["duration_cap","forbidden_command","network","no_output","outside_worktree"]"#),"{s}");
    assert!(s.contains(r#""run_id":"clean","state":"closed","elapsed_ms":500,"process_count":1,"cpu_ms":2,"peak_memory":99,"exit_code":3,"flags":[]"#),"{s}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn watch_tails_complete_lines_across_runs() {
    use std::io::Write;
    let dir = scratch("watch");
    let policy = dir.join("policy.json");
    fs::write(
        &policy,
        r#"{"idle_minutes":1,"no_network_agents":["café"]}"#,
    )
    .unwrap();
    let mut log = fs::File::create(dir.join("actions.jsonl")).unwrap();
    writeln!(log, "{START}").unwrap();
    let mut tail = Tail::default();
    let p = Policy::load(&policy).unwrap();
    let mut output = vec![];
    tail.poll(&dir, &p, 2_000_000_000_000, false, &mut output)
        .unwrap();
    assert!(String::from_utf8(output).unwrap().contains("no_output"));
    write!(log, r#"{{"schema":1,"type":"net","#).unwrap();
    let mut output = vec![];
    tail.poll(&dir, &p, 2_000_000_000_000, true, &mut output)
        .unwrap();
    assert!(!tail.run.flags.contains("network"));
    writeln!(log, r#""run_id":"old"}}"#).unwrap();
    tail.poll(&dir, &p, 2_000_000_000_000, true, &mut output)
        .unwrap();
    assert!(tail.run.flags.contains("network"));
    assert!(output.is_empty());
    let nested = dir.join("new");
    fs::create_dir(&nested).unwrap();
    fs::write(
        nested.join("actions.jsonl"),
        format!("{}\n", START.replace("old", "new")),
    )
    .unwrap();
    Tail::default()
        .poll(&nested, &p, 2_000_000_000_000, true, &mut output)
        .unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains(r#""run_id":"new""#)
    );
    drop(log);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn watch_only_emits_transitions_including_review_deadline() {
    let dir = scratch("review");
    let mut tail = Tail::default();
    let p = Policy::default();
    let mut out = vec![];
    let start = millis("2024-02-29T00:00:00.000Z").unwrap();
    let mut apply = |line: &str, ms: u64| {
        let Some(Value::Object(m)) = parse_json(line) else {
            panic!()
        };
        tail.run.apply(&m, &p);
        tail.emit(start + ms, &mut out).unwrap();
    };
    apply(START, 0);
    apply(START, 1);
    apply(r#"{"type":"sample","run_id":"old","cpu_ms":0}"#, 600000);
    apply(
        r#"{"type":"sample","run_id":"old","last_progress":"2024-02-29T00:11:00.000Z"}"#,
        660000,
    );
    apply(
        r#"{"type":"end","run_id":"old","exit_code":0,"duration_ms":700000}"#,
        700000,
    );
    tail.emit(start + 700000 + 7199999, &mut out).unwrap();
    assert_eq!(tail.run.state(start + 700000 + 7199999), State::Closed);
    tail.emit(start + 700000 + 7200000, &mut out).unwrap();
    let ledger = dir.join("ledger.jsonl");
    fs::write(
        &ledger,
        r#"{"run_id":"other","event":"verdict","verdict":"done"}"#,
    )
    .unwrap();
    tail.verdict(&dir).unwrap();
    assert!(!tail.run.reviewed);
    fs::write(
        &ledger,
        r#"{"run_id":"old","event":"verdict","verdict":"done"}"#,
    )
    .unwrap();
    tail.verdict(&dir).unwrap();
    tail.emit(start + 8000000, &mut out).unwrap();
    let rows: Vec<serde_json::Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(
        rows.iter()
            .map(|r| r["state"].as_str().unwrap())
            .collect::<Vec<_>>(),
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
    assert_eq!(State::ended(Some(1), false, 8000000), State::Closed);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recorded_stall_survives_end_and_replay() {
    let dir = scratch("stall");
    fs::write(dir.join("actions.jsonl"),format!(r#"{START}
{{"type":"sample","schema":1,"run_id":"old","state":"stalled","last_progress":"2024-02-29T00:01:00.000Z"}}
{{"type":"resources","schema":1,"run_id":"old","cpu_ms":50,"ts":"2024-02-29T00:31:00.000Z"}}
{{"type":"end","schema":1,"run_id":"old","exit_code":-1,"duration_ms":1860000}}
"#)).unwrap();
    let mut tail = Tail::default();
    let mut out = vec![];
    tail.poll(&dir, &Policy::default(), 2_000_000_000_000, false, &mut out)
        .unwrap();
    tail.poll(&dir, &Policy::default(), 2_000_000_000_000, true, &mut out)
        .unwrap();
    let row: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(row["state"], "stalled");
    assert_eq!(row["last_progress"], "2024-02-29T00:01:00.000Z");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn gemini_gpt_in_run_views() {
    let dir = scratch("gemini");
    for name in ["Gemini-AG (Claude/GPT)", "Gemini-GPT"] {
        let path = dir.join("actions.jsonl");
        fs::write(&path, format!("{}\n", START.replace("café", name))).unwrap();
        assert_eq!(
            crate::run::summarize(&dir, &[]).unwrap().agent,
            "Gemini-GPT"
        );
        let mut tail = Tail::default();
        tail.poll(
            &dir,
            &Policy::default(),
            2_000_000_000_000,
            false,
            io::sink(),
        )
        .unwrap();
        assert!(
            tail.run
                .json(2_000_000_000_000)
                .contains(r#""agent":"Gemini-GPT""#)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
