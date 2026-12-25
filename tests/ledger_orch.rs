// SPDX-License-Identifier: BSD-3-Clause
use aeon::ledger::{cost, db};
use rusqlite::Connection;
use std::fs;

#[test]
fn native_ledger_fields_and_shares_survive_repricing() {
    let root = aeon::scratch::test_dir("orch");
    fs::create_dir_all(aeon::store::ledger_dir(&root)).unwrap();
    fs::create_dir_all(aeon::store::market_dir(&root)).unwrap();
    fs::write(
        aeon::store::market_prices(&root),
        r#"{"date":"2026-12-18","in":2,"out":4,"cache_read":0.5}"#,
    )
    .unwrap();
    fs::create_dir_all(aeon::store::config_dir(&root)).unwrap();
    fs::write(
        aeon::store::config(&root, "plans.md"),
        "| Claude | Max | $100 | monthly | 2026-12-18 |\n",
    )
    .unwrap();
    fs::write(aeon::store::ledger_dir(&root).join("a.jsonl"),r#"{"event":"end","run_id":"r","exit":0}
{"event":"start","run_id":"r","ts":"now","model":"m","cli_version":"v","effort":"high","effort_class":"c","difficulty":1.5,"temperature":0.2,"top_p":0.9,"top_k":7,"seed":42,"cutoffs_source":"config","params_unsupported":["seed"]}
{"event":"orch","run_id":"s","serves":["B","A","A"],"role":"plan","ts":"t","end":"e","kind":"command","sub":"tick","agent":"Claude","model":"m","effort":"low","backfilled":true,"tokens":{"fresh_in":3,"cache_write":2,"cached_in":4,"out":1}}
{"event":"orch","run_id":"d","duration_s":3600,"est":true,"serves":["D"]}
{"event":"orch","run_id":"u","tokens":{"total":12},"serves":["B"]}
"#).unwrap();
    let mut conn = Connection::open_in_memory().unwrap();
    assert_eq!(
        db::import(&mut conn, &aeon::store::ledger_dir(&root))
            .unwrap()
            .skips,
        0
    );
    let exists = |c: &Connection, sql: &str| c.prepare(sql).unwrap().exists([]).unwrap();
    assert!(exists(
        &conn,
        r#"SELECT 1 FROM run WHERE run_id='r' AND exit=0 AND start='now'
        AND model='m' AND cli_version='v' AND effort='high' AND effort_class='c'
        AND difficulty=1.5 AND temperature=0.2 AND top_p=0.9 AND top_k=7 AND seed=42
        AND cutoffs_source='config' AND params_unsupported='["seed"]'"#
    ));
    for _ in 0..2 {
        cost::apply(&mut conn, &root).unwrap();
        assert!(exists(
            &conn,
            "SELECT 1 FROM orchestration WHERE run_id='s' AND task='A'
            AND role='plan' AND start='t' AND end='e' AND kind='command' AND sub='tick'
            AND agent='Claude' AND model='m' AND effort='low' AND backfilled=1 AND tokens_in=9
            AND tokens_out=1 AND cache_in=4 AND est=0 AND usd_source='estimated:market' AND usd=16"
        ));
        assert!(exists(
            &conn,
            "SELECT 1 FROM orchestration WHERE run_id='u' AND est=1 AND usd=6 AND usd_source='estimated:market-total'"
        ));
        let monthly = 100.;
        let hour:f64=conn.query_row("SELECT usd FROM orchestration WHERE run_id='d' AND est=1 AND usd_source='estimated:plan-hour'",[],|r|r.get(0)).unwrap();
        assert_eq!(hour, monthly / 730.);
        assert!(exists(
            &conn,
            "SELECT 1 FROM task_cost WHERE task='B' AND orchestration_usd=14 AND true_usd=14"
        ));
        assert!(exists(
            &conn,
            "SELECT count(*) FROM orch_applied HAVING count(*)=3"
        ));
    }
    fs::remove_dir_all(root).unwrap();
}
