// SPDX-License-Identifier: BSD-3-Clause
//! T619 (A1-PROMPT run records): every run's end record carries finish_reason,
//! the provider request id, prompt class/tier/template and usd with usd_source;
//! a failed OpenRouter run keeps its real cost, and a failed run of unknown
//! cost makes its task's cost unknown in `ledger report`, never $0.
use aeon::ledger::{cost, report};
use rusqlite::Connection;
use std::{fs, path::PathBuf};

const LEDGER: &str = r#"{"ts":"2026-12-17T00:00:00Z","event":"start","run_id":"or1","agent":"GLM-OR","model":"z-ai/glm-4.6","task":"T1"}
{"ts":"2026-12-17T00:10:00Z","event":"end","run_id":"or1","agent":"GLM-OR","task":"T1","exit":5,"finish_reason":"length","request_id":"gen-111","prompt_class":null,"tier":null,"template_version":null,"usd":0.0123,"usd_source":"openrouter:generation","tokens":{"in":9000,"fresh_in":9000,"cached_in":0,"out":4000,"source":"openrouter:generation"}}
{"ts":"2026-12-17T01:00:00Z","event":"start","run_id":"or2","agent":"GLM-OR","model":"z-ai/glm-4.6","task":"T1"}
{"ts":"2026-12-17T01:10:00Z","event":"end","run_id":"or2","agent":"GLM-OR","task":"T1","exit":0,"finish_reason":"stop","request_id":"gen-222","usd":0.02,"usd_source":"openrouter:generation","tokens":{"in":1000,"out":100,"source":"openrouter:generation"}}
{"ts":"2026-12-17T01:20:00Z","event":"outcome","run_id":"or2","result":"landed","commit":"c1","landed_added":10,"landed_removed":0,"test_lines":0,"code_lines":10}
{"ts":"2026-12-17T02:00:00Z","event":"start","run_id":"or3","agent":"Flint-OR","model":"f","task":"T2"}
{"ts":"2026-12-17T02:10:00Z","event":"end","run_id":"or3","agent":"Flint-OR","task":"T2","exit":5,"finish_reason":null,"request_id":null,"usd":0.0,"usd_source":"unknown","tokens":{"in":null,"out":null,"source":null}}
{"ts":"2026-12-17T03:00:00Z","event":"start","run_id":"or4","agent":"Flint-OR","model":"f","task":"T2"}
{"ts":"2026-12-17T03:10:00Z","event":"end","run_id":"or4","agent":"Flint-OR","task":"T2","exit":0,"usd":0.01,"usd_source":"openrouter:generation","tokens":{"in":100,"out":10}}
{"ts":"2026-12-17T03:20:00Z","event":"outcome","run_id":"or4","result":"landed","commit":"c2","landed_added":5,"landed_removed":0,"test_lines":0,"code_lines":5}
"#;

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-run-records-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(aeon::store::ledger_dir(&dir)).unwrap();
    fs::write(
        aeon::store::ledger_dir(&dir).join("2026-12-14.jsonl"),
        LEDGER,
    )
    .unwrap();
    dir
}

#[test]
fn end_record_fields_reach_the_run_table() {
    let r = root("fields");
    cost::build(&r).unwrap();
    let c = Connection::open(aeon::store::ledger_db(&r)).unwrap();
    let row: (Option<String>, Option<String>, Option<String>, f64, String) = c
        .query_row(
            "SELECT finish_reason, request_id, tier, usd, usd_source FROM run WHERE run_id = 'or1'",
            [],
            |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?)),
        )
        .unwrap();
    assert_eq!(row.0.as_deref(), Some("length"));
    assert_eq!(row.1.as_deref(), Some("gen-111"));
    assert_eq!(row.2, None);
    assert!((row.3 - 0.0123).abs() < 1e-12);
    assert_eq!(row.4, "openrouter:generation");
    drop(c);
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn failed_openrouter_run_keeps_its_real_cost() {
    let r = root("failed");
    let (_, costs) = cost::build(&r).unwrap();
    let t1 = costs.tasks.iter().find(|t| t.task == "T1").unwrap();
    assert_eq!(t1.failed, 1);
    assert!((t1.failed_usd - 0.0123).abs() < 1e-12, "{}", t1.failed_usd);
    assert_eq!(t1.failed_unknown, 0);
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn unknown_cost_of_a_failed_run_is_not_zero() {
    let r = root("unknown");
    cost::build(&r).unwrap();
    let c = Connection::open(aeon::store::ledger_db(&r)).unwrap();
    let (usd, src): (Option<f64>, String) = c
        .query_row(
            "SELECT usd, usd_source FROM run WHERE run_id = 'or3'",
            [],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )
        .unwrap();
    assert_eq!((usd, src.as_str()), (None, "unknown"));
    let fu: i64 = c
        .query_row(
            "SELECT failed_unknown FROM task_cost WHERE task = 'T2'",
            [],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(fu, 1);
    // Need survival rows for days; the report's usd per group is what matters.
    let v = report::compute(&c, None).unwrap();
    let t = |name: &str| {
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["task"] == name)
            .unwrap()
            .clone()
    };
    assert!(t("T2")["usd"].is_null(), "{}", t("T2"));
    assert_eq!(t("T2")["cost_unknown"], 1);
    assert!((t("T1")["usd"].as_f64().unwrap() - 0.0323).abs() < 1e-9);
    let flint = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["agent"] == "Flint-OR")
        .unwrap();
    assert!(flint["usd"].is_null());
    assert!(report::text(&v).contains("$unknown"));
    drop(c);
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn older_ledger_db_gains_the_columns_as_null() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE run (run_id TEXT PRIMARY KEY, start TEXT, end TEXT, exit INTEGER,
           duration_s REAL, tokens_in INTEGER, tokens_out INTEGER, token_source TEXT,
           usd REAL, usd_source TEXT, fix_round INTEGER);
         CREATE TABLE survival (commit_id TEXT, check_date TEXT, lines_alive INTEGER);
         CREATE TABLE task_cost (task TEXT PRIMARY KEY, runs INTEGER, run_usd REAL,
           failed INTEGER, failed_usd REAL, fix_rounds INTEGER, orchestration_usd REAL,
           unknown_runs INTEGER, true_usd REAL);
         INSERT INTO run (run_id) VALUES ('old');",
    )
    .unwrap();
    aeon::ledger::survival::ensure_columns(&c).unwrap();
    cost::ensure_schema(&c).unwrap();
    let fr: Option<String> = c
        .query_row(
            "SELECT finish_reason FROM run WHERE run_id = 'old'",
            [],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(fr, None);
    for col in ["request_id", "prompt_class", "tier", "template_version"] {
        c.query_row(&format!("SELECT {col} FROM run"), [], |x| {
            x.get::<_, Option<String>>(0)
        })
        .unwrap();
    }
    c.prepare("SELECT failed_unknown FROM task_cost").unwrap();
}
