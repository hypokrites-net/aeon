// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use serde_json::json;

fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

fn apply(conn: &mut Connection, v: Value) -> Result<(), String> {
    let tx = conn.transaction().unwrap();
    let outcome = record(&tx, &v).unwrap();
    tx.commit().unwrap();
    outcome
}

fn cell<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> T {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn field_helpers_only_read_values_of_their_own_type() {
    let v = json!({"name": "x", "n": -3, "f": 2.5, "tokens": {"in": 7, "out": "9"}});
    assert_eq!(s(&v, "name").as_deref(), Some("x"));
    assert_eq!(s(&v, "n"), None);
    assert_eq!(s(&v, "absent"), None);
    assert_eq!(i(&v, "n"), Some(-3));
    assert_eq!(i(&v, "f"), None);
    assert_eq!(i(&v, "name"), None);
    assert_eq!(f(&v, "f"), Some(2.5));
    assert_eq!(f(&v, "n"), Some(-3.0));
    assert_eq!(tok(&v, "in"), Some(7));
    assert_eq!(tok(&v, "out"), None);
    assert_eq!(tok(&json!({"tokens": 5}), "in"), None);
    assert_eq!(tok(&json!({}), "in"), None);
}

#[test]
fn records_missing_a_run_or_a_known_event_are_skipped() {
    let mut conn = db();
    let cases = [
        (json!({"event": "start"}), "no run_id: start"),
        (json!({"ts": "x"}), "no run_id: -"),
        (json!({"run_id": 5, "event": "start"}), "no run_id: start"),
        (json!({"run_id": "r", "event": ""}), "no event"),
        (json!({"run_id": "r"}), "no event"),
        (
            json!({"run_id": "r", "event": "bogus"}),
            "not a transaction: bogus",
        ),
        (
            json!({"run_id": "r", "event": "flag"}),
            "not a transaction: flag",
        ),
    ];
    for (v, reason) in cases {
        assert_eq!(apply(&mut conn, v), Err(reason.to_string()));
    }
    assert_eq!(cell::<i64>(&conn, "SELECT COUNT(*) FROM run"), 0);
    assert_eq!(cell::<i64>(&conn, "SELECT COUNT(*) FROM flag"), 0);
}

#[test]
fn start_and_end_fill_one_run_and_a_repeat_is_reported_as_duplicate() {
    let mut conn = db();
    let start = json!({"run_id": "r1", "event": "start", "ts": "2026-12-01T10:00:00Z",
            "task": "T9", "agent": "Haiku", "model": "m-7", "effort": "high",
            "objective": "O3", "branch": "haiku/T9-x", "cli_version": "1.2.3",
            "difficulty": 0.25, "top_k": 40, "seed": 7});
    assert_eq!(apply(&mut conn, start.clone()), Ok(()));
    assert_eq!(apply(&mut conn, start), Err("duplicate start".to_string()));
    assert_eq!(
        cell::<String>(&conn, "SELECT task FROM dispatch WHERE run_id='r1'"),
        "T9"
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT agent FROM dispatch WHERE run_id='r1'"),
        "Haiku"
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT start FROM run WHERE run_id='r1'"),
        "2026-12-01T10:00:00Z"
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT effort FROM run WHERE run_id='r1'"),
        "high"
    );
    assert_eq!(
        cell::<f64>(&conn, "SELECT difficulty FROM run WHERE run_id='r1'"),
        0.25
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT top_k FROM run WHERE run_id='r1'"),
        40
    );

    let end = json!({"run_id": "r1", "event": "end", "ts": "2026-12-01T10:05:00Z",
            "exit": 2, "duration_s": 300.5, "files": 4, "lines_added": 80, "lines_deleted": 3,
            "tokens": {"in": 1200, "out": 340, "fresh_in": 90, "source": "api"}});
    assert_eq!(apply(&mut conn, end.clone()), Ok(()));
    assert_eq!(apply(&mut conn, end), Err("duplicate end".to_string()));
    assert_eq!(
        cell::<i64>(&conn, "SELECT exit FROM run WHERE run_id='r1'"),
        2
    );
    assert_eq!(
        cell::<f64>(&conn, "SELECT duration_s FROM run WHERE run_id='r1'"),
        300.5
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT tokens_in FROM run WHERE run_id='r1'"),
        1200
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT tokens_out FROM run WHERE run_id='r1'"),
        340
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT tokens_fresh_in FROM run WHERE run_id='r1'"),
        90
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT token_source FROM run WHERE run_id='r1'"),
        "api"
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT status FROM output WHERE run_id='r1'"),
        "exit=2"
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT files FROM output WHERE run_id='r1'"),
        4
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT lines_deleted FROM output WHERE run_id='r1'"),
        3
    );

    apply(
        &mut conn,
        json!({"run_id": "r2", "event": "end", "exit": -1}),
    )
    .unwrap();
    assert_eq!(
        cell::<String>(&conn, "SELECT status FROM output WHERE run_id='r2'"),
        "exit=-1"
    );
    assert_eq!(
        cell::<Option<i64>>(&conn, "SELECT tokens_in FROM run WHERE run_id='r2'"),
        None
    );
}

#[test]
fn verdicts_are_numbered_per_run_and_undo_marks_the_last_verdict() {
    let mut conn = db();
    apply(
        &mut conn,
        json!({"run_id": "r1", "event": "verdict", "ts": "a", "verdict": "fail",
            "outcome": "rework", "check": "c1", "reasons": ["x", "y"]}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "r1", "event": "verdict", "ts": "b", "verdict": "pass",
            "outcome": "landed", "check": "c2"}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "r2", "event": "verdict", "ts": "c", "verdict": "pass",
            "outcome": "landed", "check": "c3"}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "r1", "event": "outcome", "result": "landed",
            "undo_survived": false}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "r2", "event": "outcome", "result": "landed",
            "undo_survived": true}),
    )
    .unwrap();

    assert_eq!(
        cell::<i64>(&conn, "SELECT seq FROM review WHERE run_id='r1' AND ts='b'"),
        1
    );
    assert_eq!(
        cell::<String>(
            &conn,
            "SELECT findings FROM review WHERE run_id='r1' AND seq=0"
        ),
        r#"["x","y"]"#
    );
    assert_eq!(
        cell::<Option<String>>(
            &conn,
            "SELECT findings FROM review WHERE run_id='r1' AND seq=1"
        ),
        None
    );
    assert_eq!(
        cell::<Option<i64>>(
            &conn,
            "SELECT undo_caught FROM review WHERE run_id='r1' AND seq=0"
        ),
        None
    );
    assert_eq!(
        cell::<Option<i64>>(
            &conn,
            "SELECT undo_caught FROM review WHERE run_id='r1' AND seq=1"
        ),
        Some(1)
    );
    assert_eq!(
        cell::<Option<i64>>(
            &conn,
            "SELECT undo_caught FROM review WHERE run_id='r2' AND seq=0"
        ),
        Some(0)
    );
}

#[test]
fn outcome_without_a_result_keeps_the_recorded_status() {
    let mut conn = db();
    apply(
        &mut conn,
        json!({"run_id": "r1", "event": "outcome", "result": "landed"}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "r1", "event": "outcome", "rework_rounds": 2}),
    )
    .unwrap();
    assert_eq!(
        cell::<String>(&conn, "SELECT status FROM output WHERE run_id='r1'"),
        "landed"
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT fix_round FROM run WHERE run_id='r1'"),
        2
    );
}

#[test]
fn landed_outcome_records_the_landing_split_and_other_results_do_not() {
    let mut conn = db();
    apply(
        &mut conn,
        json!({"run_id": "r1", "event": "outcome", "result": "landed",
            "repo": "liminal", "commit": "abc123", "ts": "t9", "landed_added": 40,
            "landed_removed": 5, "test_lines": 12, "code_lines": 28}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "r2", "event": "outcome", "result": "failed",
            "repo": "liminal", "commit": "def456", "ts": "t8", "landed_added": 9}),
    )
    .unwrap();
    assert_eq!(
        cell::<String>(&conn, "SELECT commit_id FROM landing WHERE run_id='r1'"),
        "abc123"
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT lines_added FROM landing WHERE run_id='r1'"),
        40
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT lines_removed FROM landing WHERE run_id='r1'"),
        5
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT test_lines FROM landing WHERE run_id='r1'"),
        12
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT code_lines FROM landing WHERE run_id='r1'"),
        28
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT COUNT(*) FROM landing WHERE run_id='r2'"),
        0
    );
}

#[test]
fn orch_serves_are_sorted_and_unique_and_tokens_fall_back_to_the_input_sum() {
    let mut conn = db();
    let first = json!({"run_id": "o1", "event": "orch", "role": "orchestrator", "ts": "t1",
            "kind": "chat-read", "agent": "Claude", "serves": ["T9", "T2", "T9"], "est": true,
            "tokens": {"fresh_in": 5, "cache_write": 7, "cached_in": 11, "out": 3}});
    apply(&mut conn, first.clone()).unwrap();
    assert_eq!(apply(&mut conn, first), Err("duplicate orch".to_string()));
    assert_eq!(
        cell::<String>(&conn, "SELECT task FROM orchestration WHERE run_id='o1'"),
        "T2"
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT serves FROM orchestration WHERE run_id='o1'"),
        r#"["T2","T9"]"#
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_in FROM orchestration WHERE run_id='o1'"
        ),
        23
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_out FROM orchestration WHERE run_id='o1'"
        ),
        3
    );
    assert_eq!(
        cell::<Option<i64>>(
            &conn,
            "SELECT total_tokens FROM orchestration WHERE run_id='o1'"
        ),
        None
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT est FROM orchestration WHERE run_id='o1'"),
        1
    );

    apply(
        &mut conn,
        json!({"run_id": "o2", "event": "orch", "ts": "t2",
            "tokens": {"total": 50, "fresh_in": 5}}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "o3", "event": "orch", "ts": "t3",
            "tokens": {"total": -4, "fresh_in": 5}}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "o4", "event": "orch", "ts": "t4",
            "tokens": {"fresh_in": i64::MAX, "cache_write": 1}}),
    )
    .unwrap();
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_in FROM orchestration WHERE run_id='o2'"
        ),
        50
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT total_tokens FROM orchestration WHERE run_id='o2'"
        ),
        50
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_in FROM orchestration WHERE run_id='o3'"
        ),
        5
    );
    assert_eq!(
        cell::<Option<i64>>(
            &conn,
            "SELECT total_tokens FROM orchestration WHERE run_id='o3'"
        ),
        None
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_in FROM orchestration WHERE run_id='o4'"
        ),
        i64::MAX
    );
}

#[test]
fn task_start_then_task_end_update_one_orchestration_row() {
    let mut conn = db();
    apply(
        &mut conn,
        json!({"run_id": "k1", "event": "task-start", "task": "T7",
            "role": "coder", "ts": "s1", "serves": ["T7"]}),
    )
    .unwrap();
    assert_eq!(
        apply(
            &mut conn,
            json!({"run_id": "k1", "event": "task-start", "task": "T7",
                "role": "coder", "ts": "s2"})
        ),
        Err("duplicate task-start".to_string())
    );
    apply(
        &mut conn,
        json!({"run_id": "k1", "event": "task-end", "task": "T7",
            "role": "coder", "ts": "e1", "tokens": {"in": 100, "out": 20},
            "serves": ["T7", "T8"]}),
    )
    .unwrap();
    assert_eq!(
        cell::<String>(&conn, "SELECT start FROM orchestration WHERE run_id='k1'"),
        "s1"
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT end FROM orchestration WHERE run_id='k1'"),
        "e1"
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_in FROM orchestration WHERE run_id='k1'"
        ),
        100
    );
    assert_eq!(
        cell::<i64>(
            &conn,
            "SELECT tokens_out FROM orchestration WHERE run_id='k1'"
        ),
        20
    );
    assert_eq!(
        cell::<String>(&conn, "SELECT serves FROM orchestration WHERE run_id='k1'"),
        r#"["T7","T8"]"#
    );
}

#[test]
fn ensure_quota_adds_reading_ids_to_an_old_quota_dispatch_table() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE quota_dispatch (agent TEXT NOT NULL, window TEXT NOT NULL,
               observed_at TEXT NOT NULL, run_id TEXT NOT NULL, phase TEXT NOT NULL,
               source TEXT NOT NULL, missing_reason TEXT, PRIMARY KEY(agent, window, observed_at));
             INSERT INTO quota_dispatch VALUES ('Codex', '5h', '2026-12-01T00:00:00Z', 'r1',
               'end', 'probe', NULL);
             INSERT INTO quota_dispatch VALUES ('Grok', 'wk', '2026-12-02T00:00:00Z', 'r2',
               'end', 'probe', 'no quota page');",
    )
    .unwrap();
    ensure_quota(&conn).unwrap();
    ensure_quota(&conn).unwrap();
    assert_eq!(
        cell::<String>(
            &conn,
            "SELECT reading_id FROM quota_dispatch WHERE agent='Codex'"
        ),
        "Codex:5h:2026-12-01T00:00:00Z"
    );
    assert_eq!(
        cell::<String>(
            &conn,
            "SELECT reading_id FROM quota_dispatch WHERE agent='Grok'"
        ),
        "missing:Grok:wk:2026-12-02T00:00:00Z"
    );
}

#[test]
fn dump_lists_rows_table_by_table_with_typed_cells() {
    let mut conn = db();
    assert!(dump(&conn).unwrap().is_empty());
    apply(
        &mut conn,
        json!({"run_id": "f1", "event": "flag", "flag": "slow", "ts": "t",
            "agent": "Grok", "task": "T1"}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "f2", "event": "flag", "flag": "x"}),
    )
    .unwrap();
    assert_eq!(
        dump(&conn).unwrap(),
        vec![
            r#"flag|Text("f1")|Text("slow")|Text("t")|Text("Grok")|Text("T1")"#.to_string(),
            r#"flag|Text("f2")|Text("x")|Null|Null|Null"#.to_string(),
        ]
    );
}

/// Every cell of one row as `dump` prints it, optional columns included.
fn row(conn: &Connection, table: &str, run: &str) -> Vec<String> {
    conn.query_row(
        &format!("SELECT * FROM {table} WHERE run_id = ?1"),
        [run],
        |r| {
            let n = r.as_ref().column_count();
            (0..n)
                .map(|c| {
                    Ok(match r.get_ref(c)? {
                        ValueRef::Null => "-".into(),
                        ValueRef::Integer(i) => i.to_string(),
                        ValueRef::Real(f) => format!("{f:?}"),
                        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                        ValueRef::Blob(_) => "blob".into(),
                    })
                })
                .collect()
        },
    )
    .unwrap()
}

/// Every field has its own value, so a swapped or dropped column shows.
#[test]
fn every_recorded_field_lands_in_its_own_column() {
    let mut conn = db();
    let end = json!({"run_id": "r", "event": "end", "ts": "e", "exit": 3, "duration_s": 1.5,
            "files": 4, "lines_added": 5, "lines_deleted": 6, "finish_reason": "fr",
            "request_id": "rq", "prompt_class": "pc", "tier": "T2", "template_version": "tv",
            "tokens": {"in": 7, "out": 8, "fresh_in": 9, "source": "ts"}});
    let start = json!({"run_id": "r", "event": "start", "ts": "s", "task": "t", "agent": "a",
            "model": "m", "objective": "o", "branch": "b", "reason": "why", "project": "pr", "cli_version": "cv",
            "effort": "ef", "effort_class": "ec", "difficulty": 0.5, "temperature": 0.25,
            "top_p": 0.75, "top_k": 10, "seed": 11, "cutoffs_source": "cs",
            "params_unsupported": ["seed"]});
    // The end record first: the start still fills its own half of the row.
    apply(&mut conn, end).unwrap();
    apply(&mut conn, start.clone()).unwrap();
    assert_eq!(
        row(&conn, "dispatch", "r"),
        ["r", "t", "a", "m", "o", "b", "-", "s", "-", "why", "pr"]
    );
    let run = [
        "r",
        "s",
        "e",
        "3",
        "1.5",
        "7",
        "8",
        "ts",
        "-",
        "-",
        "-",
        "9",
        "fr",
        "rq",
        "pc",
        "T2",
        "tv",
        "m",
        "cv",
        "ef",
        "ec",
        "0.5",
        "0.25",
        "0.75",
        "10",
        "11",
        "cs",
        "[\"seed\"]",
    ];
    assert_eq!(row(&conn, "run", "r"), run);
    assert_eq!(
        row(&conn, "output", "r"),
        ["r", "-", "exit=3", "4", "5", "6", "-", "-", "-"]
    );

    // A second start or end changes nothing.
    let mut again = start;
    again["ts"] = json!("s2");
    again["model"] = json!("m2");
    assert_eq!(apply(&mut conn, again), Err("duplicate start".to_string()));
    let late = json!({"run_id": "r", "event": "end", "ts": "e2", "exit": 0, "files": 99});
    assert_eq!(apply(&mut conn, late), Err("duplicate end".to_string()));
    assert_eq!(row(&conn, "run", "r"), run);
    assert_eq!(
        row(&conn, "output", "r"),
        ["r", "-", "exit=3", "4", "5", "6", "-", "-", "-"]
    );

    apply(
        &mut conn,
        json!({"run_id": "r", "event": "verdict", "ts": "vt", "verdict": "vv",
            "outcome": "vo", "check": "vc", "reasons": null}),
    )
    .unwrap();
    assert_eq!(
        row(&conn, "review", "r"),
        ["r", "0", "vt", "vv", "vo", "vc", "-", "-", "-"]
    );
    apply(
        &mut conn,
        json!({"run_id": "n", "event": "start", "params_unsupported": null}),
    )
    .unwrap();
    assert_eq!(row(&conn, "run", "n")[1..], ["-"; 27]);
    apply(&mut conn, json!({"run_id": "x", "event": "end"})).unwrap();
    assert_eq!(row(&conn, "output", "x")[1..], ["-"; 8]);
    // The time of the outcome that gave the status, not of a later one without.
    apply(
        &mut conn,
        json!({"run_id": "x", "event": "outcome", "ts": "o1", "result": "held"}),
    )
    .unwrap();
    apply(
        &mut conn,
        json!({"run_id": "x", "event": "outcome", "ts": "o2", "rework_rounds": 1}),
    )
    .unwrap();
    let decided = cell::<String>(&conn, "SELECT decided FROM output WHERE run_id = 'x'");
    assert_eq!(decided, "o1");
}

#[test]
fn an_orchestration_record_keeps_every_field() {
    let mut conn = db();
    apply(
        &mut conn,
        json!({"run_id": "o", "event": "orch", "role": "ro", "ts": "s", "end": "e",
            "kind": "ki", "sub": "su", "agent": "ag", "model": "mo", "effort": "ef",
            "backfilled": true, "duration_s": 2.5, "serves": ["T4"],
            "tokens": {"total": 90, "fresh_in": 1, "cache_write": 2, "cached_in": 3, "out": 4}}),
    )
    .unwrap();
    assert_eq!(
        row(&conn, "orchestration", "o"),
        [
            "o", "T4", "ro", "s", "e", "90", "4", "-", "[\"T4\"]", "ki", "su", "ag", "mo", "ef",
            "3", "0", "-", "1", "2.5", "90"
        ]
    );
    // No input tokens at all is unknown, never zero.
    for (run, tokens) in [
        ("none", json!({})),
        ("zero", json!({"total": 0, "fresh_in": 0})),
    ] {
        apply(
            &mut conn,
            json!({"run_id": run, "event": "orch", "tokens": tokens}),
        )
        .unwrap();
        let cells = row(&conn, "orchestration", run);
        assert_eq!((cells[5].as_str(), cells[19].as_str()), ("-", "-"));
    }
}

#[test]
fn a_later_landing_replaces_the_earlier_one() {
    let mut conn = db();
    for (commit, ts, added) in [("c1", "t1", 10), ("c2", "t2", 20)] {
        apply(
            &mut conn,
            json!({"run_id": "r", "event": "outcome", "result": "landed", "repo": "re",
                "commit": commit, "ts": ts, "landed_added": added, "rework_rounds": added}),
        )
        .unwrap();
    }
    assert_eq!(
        row(&conn, "landing", "r"),
        ["r", "re", "c2", "t2", "20", "-", "-", "-", "-"]
    );
    assert_eq!(cell::<i64>(&conn, "SELECT fix_round FROM run"), 20);
}

/// The export keeps its original positions: later columns stay out of it.
#[test]
fn dump_leaves_optional_columns_out_and_sorts_by_key() {
    let mut conn = db();
    for run in ["b", "a"] {
        apply(
            &mut conn,
            json!({"run_id": run, "event": "end", "tokens": {"in": 5, "fresh_in": 2}}),
        )
        .unwrap();
        apply(
            &mut conn,
            json!({"run_id": run, "event": "orch", "kind": "hidden"}),
        )
        .unwrap();
    }
    let rows = dump(&conn).unwrap();
    let nulls = |n: usize| vec!["Null"; n].join("|");
    for (at, run) in [(0, "a"), (1, "b")] {
        assert_eq!(
            rows[at],
            format!(
                "run|Text(\"{run}\")|{}|Integer(5)|{}|Integer(2)|{}",
                nulls(4),
                nulls(5),
                nulls(5)
            )
        );
        assert_eq!(
            rows[4 + at],
            format!("orchestration|Text(\"{run}\")|{}|Text(\"[]\")", nulls(7))
        );
    }
    // Within a run, verdicts keep their sequence.
    for ts in ["first", "second"] {
        apply(
            &mut conn,
            json!({"run_id": "a", "event": "verdict", "ts": ts}),
        )
        .unwrap();
    }
    let reviews: Vec<_> = dump(&conn)
        .unwrap()
        .into_iter()
        .filter(|r| r.starts_with("review|"))
        .collect();
    assert!(reviews[0].contains("|Integer(0)|Text(\"first\")"));
    assert!(reviews[1].contains("|Integer(1)|Text(\"second\")"));
}

fn temp(name: &str) -> crate::scratch::Scratch {
    let dir = crate::scratch::test_dir(&format!("db-unit-{name}"));
    fs::create_dir_all(crate::store::ledger_dir(&dir)).unwrap();
    dir
}

/// Lines keep their file and number; run flags are read from ROOT/logs,
/// where nothing but a flag counts.
#[test]
fn a_new_state_dir_builds_an_empty_database() {
    let root = temp("new-state");
    fs::remove_dir_all(crate::store::ledger_dir(&root)).unwrap();
    let s = build_with(&root, Vec::new()).unwrap();
    assert_eq!((s.records, s.rows), (0, 0));
    assert!(crate::store::ledger_db(&root).is_file());
    // A folder that is not there is not made: it may be misspelt.
    let missing = root.join("missing");
    assert!(build_with(&missing, Vec::new()).is_err());
    assert!(!missing.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn import_records_where_each_line_came_from() {
    let root = temp("import");
    let dir = crate::store::ledger_dir(&root);
    fs::write(
        dir.join("a.jsonl"),
        concat!(
            "\n",
            "{\"run_id\":\"r\",\"event\":\"start\"}\n",
            "  \t\n",
            "{broken\n",
            "{\"run_id\":\"r\",\"event\":\"flag\",\"flag\":\"slow\"}\n",
        ),
    )
    .unwrap();
    let logs = root.join("logs/r");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("flags.jsonl"),
        concat!(
            "{\"run_id\":\"r\",\"event\":\"flag\",\"flag\":\"timed_out\"}\n",
            "{\"run_id\":\"q\",\"event\":\"start\"}\n",
        ),
    )
    .unwrap();
    let mut conn = Connection::open_in_memory().unwrap();
    assert_eq!(
        import(&mut conn, &dir).unwrap(),
        Summary {
            records: 5,
            rows: 3,
            skips: 2
        }
    );
    let list = |sql: &str| -> Vec<(i64, String)> {
        conn.prepare(sql)
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let named = |rows: &[(i64, &str)]| -> Vec<(i64, String)> {
        rows.iter().map(|(n, s)| (*n, s.to_string())).collect()
    };
    assert_eq!(
        list("SELECT line, file FROM src WHERE file = 'a.jsonl' ORDER BY line"),
        named(&[(2, "a.jsonl"), (5, "a.jsonl")])
    );
    assert_eq!(
        list("SELECT line, reason FROM skip ORDER BY file, line"),
        named(&[(4, "malformed"), (2, "invalid flag record")])
    );
    assert_eq!(
        cell::<i64>(&conn, "SELECT COUNT(*) FROM src WHERE file LIKE 'logs%'"),
        1
    );
    assert_eq!(cell::<i64>(&conn, "SELECT COUNT(*) FROM dispatch"), 1);

    // Flags alone are enough; neither ledger nor flags is an error.
    fs::remove_dir_all(&dir).unwrap();
    let mut conn = Connection::open_in_memory().unwrap();
    assert_eq!(import(&mut conn, &dir).unwrap().rows, 1);
    fs::remove_dir_all(root.join("logs")).unwrap();
    let mut conn = Connection::open_in_memory().unwrap();
    assert!(import(&mut conn, &dir).is_err());
    fs::remove_dir_all(&root).unwrap();
}

fn reading(observed_at: &str, used_pct: f64) -> crate::sessions::Quota {
    crate::sessions::Quota {
        agent: "Codex".into(),
        window: "weekly".into(),
        used_pct,
        resets_at: None,
        observed_at: observed_at.into(),
        source: "rollout".into(),
        unavailable_since: None,
        probe_failed_at: None,
    }
}

/// What is not in the JSONL survives a rebuild; what the JSONL says wins.
#[test]
fn a_rebuild_carries_quota_survival_and_measured_landings() {
    let root = temp("carry");
    let ledger = crate::store::ledger_dir(&root).join("a.jsonl");
    let landed = |run: &str, commit: &str| {
        format!(
            "{}\n",
            json!({"run_id": run, "event": "outcome", "result": "landed", "repo": "json",
                    "commit": commit, "landed_added": 1})
        )
    };
    fs::write(&ledger, landed("r1", "c1") + &landed("r2", "c2")).unwrap();
    // A database left half built by a killed run must not be added to.
    fs::write(crate::store::ledger_db_building(&root), "leftover").unwrap();
    build_with(&root, vec![reading("2026-12-01T00:00:00Z", 10.0)]).unwrap();
    assert!(!crate::store::ledger_db_building(&root).exists());
    let path = crate::store::ledger_db(&root);
    let old = Connection::open(&path).unwrap();
    super::super::survival::ensure_columns(&old).unwrap();
    old.execute_batch(
        "INSERT INTO quota_dispatch VALUES ('Codex','weekly','o1','r1','end','probe',NULL,'id1');
             INSERT INTO quota_error (error_id, agent, run_id, matched_text)
               VALUES ('e1','Codex','r1','limit');
             INSERT INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive)
               VALUES ('c1','2026-12-08',70,7,5,65);
             INSERT INTO repo_index VALUES ('repo','head');
             INSERT INTO repo_commit VALUES ('c1','repo');
             INSERT INTO survival_attempt VALUES ('c9','r9','when');
             UPDATE landing SET repo='git', commit_id='c1full', lines_added=11, lines_removed=12,
               test_lines=13, code_lines=14, skipped=15 WHERE run_id='r1';
             UPDATE landing SET repo='unmeasured' WHERE run_id='r2';",
    )
    .unwrap();
    drop(old);
    build_with(
        &root,
        vec![
            reading("2026-12-01T00:00:00Z", 99.0),
            reading("2026-12-02T00:00:00Z", 20.5),
        ],
    )
    .unwrap();
    let conn = Connection::open(&path).unwrap();
    let used: Vec<f64> = conn
        .prepare("SELECT used_pct FROM quota ORDER BY observed_at")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(used, [10.0, 20.5], "a saved reading is never rewritten");
    for (sql, want) in [
        ("SELECT reading_id FROM quota_dispatch", "id1"),
        ("SELECT matched_text FROM quota_error", "limit"),
        (
            "SELECT commit_id || check_date || lines_alive || '/' || days || '/' || test_alive
                 || '/' || code_alive FROM survival",
            "c12026-12-0870/7/5/65",
        ),
        ("SELECT repo || head FROM repo_index", "repohead"),
        ("SELECT commit_id || repo FROM repo_commit", "c1repo"),
        (
            "SELECT commit_id || run_id || tried FROM survival_attempt",
            "c9r9when",
        ),
    ] {
        assert_eq!(cell::<String>(&conn, sql), want, "{sql}");
    }
    assert_eq!(
        row(&conn, "landing", "r1"),
        ["r1", "git", "c1full", "-", "11", "12", "13", "14", "15"]
    );
    assert_eq!(
        row(&conn, "landing", "r2"),
        ["r2", "json", "c2", "-", "1", "-", "-", "-", "-"],
        "an unmeasured landing is read from the JSONL again"
    );
    drop(conn);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_build_replaces_the_file_while_the_live_view_reads_it() {
    let root = crate::scratch::test_dir("db-reader");
    fs::create_dir_all(crate::store::ledger_dir(&root)).unwrap();
    build_with(&root, vec![reading("2026-12-01T00:00:00Z", 1.)]).unwrap();
    let old = crate::store::ledger_db(&root);
    let reader = Connection::open(&old).unwrap();
    let tmp = old.with_file_name("new.db");
    fs::write(&tmp, "new").unwrap();
    let hold = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(reader);
    });
    replace(&tmp, &old).unwrap();
    hold.join().unwrap();
    assert_eq!(fs::read(&old).unwrap(), b"new");
    fs::remove_dir_all(&root).unwrap();
}

/// A records.db from before reading ids and survival splits still carries.
#[test]
fn carry_reads_a_database_with_the_old_columns() {
    let root = temp("carry-old");
    let old = root.join("old.db");
    let conn = Connection::open(&old).unwrap();
    conn.execute_batch(
        "CREATE TABLE quota_dispatch (agent TEXT NOT NULL, window TEXT NOT NULL,
               observed_at TEXT NOT NULL, run_id TEXT NOT NULL, phase TEXT NOT NULL,
               source TEXT NOT NULL, missing_reason TEXT,
               PRIMARY KEY(agent, window, observed_at));
             INSERT INTO quota_dispatch VALUES ('Grok','wk','o','r','end','probe',NULL);
             CREATE TABLE survival (commit_id TEXT, check_date TEXT, lines_alive INTEGER,
               PRIMARY KEY (commit_id, check_date));
             INSERT INTO survival VALUES ('c','d',3);
             CREATE TABLE landing (run_id TEXT PRIMARY KEY, repo TEXT, commit_id TEXT, ts TEXT,
               lines_added INTEGER, lines_removed INTEGER, test_lines INTEGER,
               code_lines INTEGER);",
    )
    .unwrap();
    drop(conn);
    let new = db();
    carry(&new, &old).unwrap();
    assert_eq!(
        cell::<String>(&new, "SELECT reading_id FROM quota_dispatch"),
        "Grok:wk:o"
    );
    assert_eq!(cell::<i64>(&new, "SELECT lines_alive FROM survival"), 3);
    assert_eq!(
        cell::<i64>(
            &new,
            "SELECT COUNT(*) FROM pragma_database_list WHERE name = 'old'"
        ),
        0,
        "detached"
    );
    fs::remove_dir_all(&root).unwrap();
}
