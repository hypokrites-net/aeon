// SPDX-License-Identifier: BSD-3-Clause
//! A1-LEDGER L/10¢ report (T573): a hand-filled records.db, every figure counted by hand.
use aeon::ledger::{cost::Market, db, report};
use rusqlite::Connection;
use serde_json::Value;

fn close(v: &Value, want: f64) -> bool {
    v.as_f64().is_some_and(|x| (x - want).abs() < 1e-5)
}

/// T1: r1 (codex, m1) lands c1, true cost $2. T2: r2 and r3 (grok, g) land c2
/// and c3, true cost $4, so $2 a landing. Tokens: r1 and r2 100k in, 10k out,
/// 100 lines each; r3 has no tokens. Survival c1: day 0 20 test + 80 code
/// (90 lines), day 7 10 + 70 (75); c2 day 0 0 + 100 (100); c3 day 0 50 + 0 (25).
/// Market $1 in, $4 out per 1M: 1000 in + 100 out tokens a line = $0.0014 a
/// line, market L/10¢ = 0.10 / 0.0014 = 71.428571.
fn fixture() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(db::SCHEMA).unwrap();
    c.execute_batch(aeon::ledger::cost::SCHEMA).unwrap();
    aeon::ledger::survival::ensure_columns(&c).unwrap();
    c.execute_batch(
        "INSERT INTO dispatch (run_id, task, agent, model) VALUES
           ('r1','T1','codex','m1'), ('r2','T2','grok','g'), ('r3','T2','grok','g');
         INSERT INTO run (run_id, tokens_in, tokens_out) VALUES
           ('r1',100000,10000), ('r2',100000,10000), ('r3',NULL,NULL);
         INSERT INTO landing (run_id, commit_id, lines_added, lines_removed) VALUES
           ('r1','c1',100,0), ('r2','c2',80,20), ('r3','c3',50,0);
         INSERT INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive) VALUES
           ('c1','d0',100,0,20,80), ('c1','d7',80,7,10,70),
           ('c2','d0',100,0,0,100), ('c3','d0',50,0,50,0);
         INSERT INTO task_cost (task, true_usd) VALUES ('T1', 2.0), ('T2', 4.0);",
    )
    .unwrap();
    c
}

fn market() -> Market {
    Market {
        date: "2026-12-17".into(),
        input: 1e-6,
        output: 4e-6,
        cache_read: None,
    }
}

fn row<'a>(v: &'a Value, section: &str, key: &str, name: &str) -> &'a Value {
    v[section]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[key] == name)
        .unwrap()
}

#[test]
fn market_rate_from_tokens_per_line() {
    let v = report::compute(&fixture(), Some(&market())).unwrap();
    let m = &v["market"];
    assert!(close(&m["tokens_per_line"]["in"], 1000.0));
    assert!(close(&m["tokens_per_line"]["out"], 100.0));
    assert!(close(&m["market_per_line"], 0.0014));
    assert!(close(&m["l_per_10c"], 0.10 / 0.0014));
}

#[test]
fn task_l_per_10c_and_value_by_day() {
    let v = report::compute(&fixture(), Some(&market())).unwrap();
    let mkt = 0.10 / 0.0014;
    let t1 = row(&v, "tasks", "task", "T1");
    assert!(close(&t1["usd"], 2.0));
    assert!(close(&t1["days"]["0"]["lines"], 90.0));
    assert!(close(&t1["days"]["0"]["l_per_10c"], 4.5));
    assert!(close(&t1["days"]["0"]["value"], 4.5 / mkt));
    assert!(close(&t1["days"]["7"]["l_per_10c"], 3.75));
    assert!(t1["days"]["30"].is_null());
    assert!(t1["days"]["90"].is_null());
    let t2 = row(&v, "tasks", "task", "T2");
    assert_eq!(t2["landings"], 2);
    assert!(close(&t2["usd"], 4.0));
    assert!(close(&t2["days"]["0"]["lines"], 125.0));
    assert!(close(&t2["days"]["0"]["l_per_10c"], 3.125));
}

#[test]
fn agents_and_models_split_task_cost_over_landings() {
    let v = report::compute(&fixture(), Some(&market())).unwrap();
    let g = row(&v, "agents", "agent", "Grok"); // "grok": one name (T618)
    assert!(close(&g["usd"], 4.0));
    assert!(close(&g["days"]["0"]["l_per_10c"], 3.125));
    let m = row(&v, "models", "model", "m1");
    assert!(close(&m["days"]["7"]["l_per_10c"], 3.75));
    assert!(g["days"]["7"].is_null());
}

#[test]
fn no_market_means_no_value() {
    let v = report::compute(&fixture(), None).unwrap();
    assert!(v["market"]["l_per_10c"].is_null());
    let t1 = row(&v, "tasks", "task", "T1");
    assert!(close(&t1["days"]["0"]["l_per_10c"], 4.5));
    assert!(t1["days"]["0"]["value"].is_null());
}

#[test]
fn formulas() {
    assert_eq!(report::lines(10, 5), 10.0);
    assert_eq!(report::per_10c(50.0, 1.0), Some(5.0));
    assert_eq!(report::per_10c(50.0, 0.0), None);
    assert_eq!(report::market_per_10c(0.01), Some(10.0));
    assert_eq!(report::value(Some(5.0), Some(10.0)), Some(0.5));
    assert_eq!(report::value(Some(5.0), None), None);
}

#[test]
fn text_lists_agents() {
    let v = report::compute(&fixture(), Some(&market())).unwrap();
    let t = report::text(&v);
    assert!(t.starts_with("market L/10c: 71.4\n"));
    assert!(t.contains("Codex") && !t.contains("codex"));
}

#[test]
fn missing_db_is_an_error() {
    let dir = std::env::temp_dir().join(format!("aeon-report-none-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    assert!(report::report(&dir).unwrap_err().contains("ledger build"));
}

/// T616: tokens per line count fresh input only (`tokens.fresh_in`, cached
/// reads excluded), as tools/value.py does; a landing whose run has no start
/// record is never listed as an agent, only under `unattributed`.
#[test]
fn fresh_input_and_unattributed_landings_from_the_log() {
    let root = std::env::temp_dir().join(format!("aeon-report-fresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(aeon::store::ledger_dir(&root)).unwrap();
    std::fs::write(
        aeon::store::ledger_dir(&root).join("2026-12-17.jsonl"),
        concat!(
            r#"{"ts":"2026-12-17T01:00:00Z","event":"start","run_id":"r1","agent":"codex","model":"m1","task":"T1"}"#, "\n",
            r#"{"ts":"2026-12-17T02:00:00Z","event":"end","run_id":"r1","exit":0,"tokens":{"in":100000,"fresh_in":2000,"cached_in":98000,"out":1000,"source":"session"}}"#, "\n",
            r#"{"ts":"2026-12-17T03:00:00Z","event":"outcome","run_id":"r1","result":"landed","landed_added":80,"landed_removed":20}"#, "\n",
            r#"{"ts":"2026-12-17T04:00:00Z","event":"outcome","run_id":"r9","result":"landed","landed_added":5}"#, "\n",
        ),
    )
    .unwrap();
    db::build(&root).unwrap();
    let conn = Connection::open(aeon::store::ledger_db(&root)).unwrap();
    let v = report::compute(&conn, Some(&market())).unwrap();
    let m = &v["market"];
    assert!(close(&m["tokens_per_line"]["in"], 20.0), "{m}");
    assert!(close(&m["tokens_per_line"]["out"], 10.0), "{m}");
    // T618: cached reads (98000 / 100 = 980 a line) at 0.1 × the input rate
    assert!(close(&m["tokens_per_line"]["cached"], 980.0), "{m}");
    assert!(
        close(&m["market_per_line"], 20.0e-6 + 980.0 * 0.1e-6 + 40.0e-6),
        "{m}"
    );
    let agents: Vec<&str> = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["agent"].as_str().unwrap())
        .collect();
    assert_eq!(agents, ["Codex"]);
    assert!(
        v["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["model"] != "(unknown)")
    );
    assert_eq!(v["unattributed"]["landings"], 1);
    assert!(report::text(&v).contains("unattributed: 1 landings"));
    drop(conn);
    let _ = std::fs::remove_dir_all(&root);
}

/// A records.db built before T616 has no tokens_fresh_in: the report adds the
/// column and falls back to tokens_in until the next rebuild.
#[test]
fn old_database_gains_the_fresh_column() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE run (run_id TEXT PRIMARY KEY, start TEXT, end TEXT, exit INTEGER,
           duration_s REAL, tokens_in INTEGER, tokens_out INTEGER, token_source TEXT,
           usd REAL, usd_source TEXT, fix_round INTEGER);
         CREATE TABLE dispatch (run_id TEXT PRIMARY KEY, task TEXT, agent TEXT, model TEXT,
           objective TEXT, branch TEXT, brief TEXT, sent TEXT, queue_wait_s REAL, reason TEXT);
         CREATE TABLE landing (run_id TEXT PRIMARY KEY, repo TEXT, commit_id TEXT, ts TEXT,
           lines_added INTEGER, lines_removed INTEGER, test_lines INTEGER, code_lines INTEGER);
         CREATE TABLE survival (commit_id TEXT, check_date TEXT, lines_alive INTEGER,
           PRIMARY KEY (commit_id, check_date));
         INSERT INTO run (run_id, tokens_in, tokens_out) VALUES ('r1', 1000, 100);
         INSERT INTO landing (run_id, lines_added) VALUES ('r1', 10);",
    )
    .unwrap();
    let v = report::compute(&c, Some(&market())).unwrap();
    assert!(close(&v["market"]["tokens_per_line"]["in"], 100.0));
}

/// T618: the market file's cache-read price beats the default fraction.
#[test]
fn market_cache_read_rate() {
    let mut m = market();
    assert_eq!(m.cache_fraction(), 0.1);
    m.cache_read = Some(0.25e-6);
    assert_eq!(m.cache_fraction(), 0.25);
    let mpl = report::market_per_line((10.0, 100.0, 1.0), &m);
    assert!(
        (mpl - (10.0e-6 + 100.0 * 0.25e-6 + 4.0e-6)).abs() < 1e-15,
        "{mpl}"
    );
}

/// T1606: an unattributed landing of unknown cost reads `$unknown`, not $0.
#[test]
fn unattributed_landings_of_unknown_cost_are_not_free() {
    let doc = |usd: serde_json::Value| {
        report::text(&serde_json::json!({"unattributed": {"landings": 2, "usd": usd}}))
    };
    let text = doc(serde_json::Value::Null);
    assert!(
        text.contains("unattributed: 2 landings ($unknown)"),
        "{text}"
    );
    let text = doc(serde_json::json!(1.5));
    assert!(text.contains("unattributed: 2 landings ($1.50)"), "{text}");
}
