// SPDX-License-Identifier: BSD-3-Clause
//! A1-LEDGER costs (T571): fixture ledger, plans and market priced by hand.
use aeon::ledger::cost;
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        let dest = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy(&p, &dest)
        } else {
            fs::copy(&p, &dest).unwrap();
        }
    }
}

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-ledger-cost-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    copy(Path::new("tests/fixtures/ledger-cost"), &dir);
    dir
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn task<'a>(c: &'a cost::Costs, t: &str) -> &'a cost::TaskCost {
    c.tasks.iter().find(|x| x.task == t).unwrap()
}

#[test]
fn runs_are_priced_by_source() {
    let r = root("runs");
    cost::build(&r).unwrap();
    let conn = Connection::open(aeon::store::ledger_db(&r)).unwrap();
    let mut st = conn
        .prepare("SELECT run_id, usd, usd_source FROM run ORDER BY run_id")
        .unwrap();
    let got: Vec<(String, Option<f64>, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let want = [
        ("r1", Some(1.4), "estimated:market"), // Codex subscription: 1M×$1 + 0.1M×$4
        ("r2", Some(2.0), "estimated:plan"),   // 2M×$0.50 + 0.5M×$2
        ("r3", Some(3.0), "estimated:plan"),   // $3 per 1M in + 1M out, split 1:4 by market
        ("r4", Some(0.0), "estimated:plan"),   // free
        ("r5", Some(0.25), "exact"),           // end record usd beats tokens
        ("r6", None, "unknown"),               // no end, no tokens
        ("r7", Some(0.5), "estimated:market"), // no outcome, exit 2: a failed attempt
    ];
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want) {
        assert_eq!(g.0, w.0);
        assert_eq!(g.2, w.2, "{}", g.0);
        match (g.1, w.1) {
            (Some(a), Some(b)) => assert!(close(a, b), "{} {a} {b}", g.0),
            (a, b) => assert_eq!(a, b),
        }
    }
    let orch: Vec<f64> = conn
        .prepare("SELECT usd FROM orchestration ORDER BY run_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(close(orch[0], 1.0) && close(orch[1], 1.0), "{orch:?}");
}

#[test]
fn combined_price_splits_by_market_ratio() {
    let p = cost::Plan {
        combined_per_m: Some(3.0),
        ..Default::default()
    };
    let m = cost::Market {
        date: "d".into(),
        input: 1e-6,
        output: 4e-6,
        cache_read: None,
    };
    let (i, o) = cost::token_price(&p, Some(&m)).unwrap();
    assert!(close(i * 1e6, 0.6) && close(o * 1e6, 2.4));
    let (i, o) = cost::token_price(&p, None).unwrap();
    assert!(close(i * 1e6, 1.5) && close(o * 1e6, 1.5));
}

#[test]
fn task_true_cost_and_totals() {
    let r = root("tasks");
    let (_, c) = cost::build(&r).unwrap();
    let t1 = task(&c, "T1");
    assert_eq!(
        (t1.runs, t1.failed, t1.fix_rounds, t1.unknown_runs),
        (2, 1, 2, 0)
    );
    assert!(
        close(t1.run_usd, 1.4) && close(t1.failed_usd, 2.0) && close(t1.orchestration_usd, 0.5)
    );
    assert!(close(t1.true_usd(), 3.9));
    let t2 = task(&c, "T2");
    assert_eq!((t2.runs, t2.failed, t2.fix_rounds), (3, 1, 1));
    assert!(close(t2.run_usd, 3.0) && close(t2.failed_usd, 0.25) && close(t2.true_usd(), 3.75));
    let t3 = task(&c, "T3");
    assert_eq!((t3.runs, t3.unknown_runs, t3.failed), (2, 1, 1));
    assert!(close(t3.failed_usd, 0.5) && close(t3.true_usd(), 0.5));
    // c2 serves nothing: charged to its own task.
    assert!(close(task(&c, "T9").orchestration_usd, 1.0));
    assert!(c.tasks.iter().all(|t| t.task != "T8"));
    assert!(
        close(c.runs_usd, 7.15) && close(c.orchestration_usd, 2.0) && close(c.total_usd(), 9.15)
    );
    let sum: f64 = c.tasks.iter().map(cost::TaskCost::true_usd).sum();
    assert!(close(sum, c.total_usd()));
    // The database agrees with the report.
    let conn = Connection::open(aeon::store::ledger_db(&r)).unwrap();
    let db: f64 = conn
        .query_row("SELECT SUM(true_usd) FROM task_cost", [], |r| r.get(0))
        .unwrap();
    let ledger: f64 = conn
        .query_row(
            "SELECT (SELECT TOTAL(usd) FROM run) + (SELECT TOTAL(usd) FROM orchestration)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(close(db, ledger) && close(ledger, 9.15));
    drop(conn);
    let j = cost::report(&r).unwrap();
    assert_eq!(j["total_usd"], 9.15);
    assert_eq!(j["tasks"][0]["task"], "T1");
    assert_eq!(j["tasks"][0]["true_usd"], 3.9);
}

#[test]
fn price_table_holds_plans_and_market() {
    let r = root("price");
    cost::build(&r).unwrap();
    let conn = Connection::open(aeon::store::ledger_db(&r)).unwrap();
    let rows: Vec<(String, String, Option<f64>, Option<f64>)> = conn
        .prepare("SELECT * FROM price ORDER BY agent, date")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Cheap-OR".into(), "2026-12-15".into(), None, None),
            ("Codex".into(), "2026-12-16".into(), Some(200.0), None),
            ("Combo-OR".into(), "2026-12-14".into(), None, None),
            ("Free-OR".into(), "2026-12-13".into(), None, None),
            ("market".into(), "2026-12-16".into(), None, Some(6.0)),
            ("market".into(), "2026-12-17".into(), None, Some(5.0)), // today's file beats history
        ]
    );
}

#[test]
fn rebuild_is_identical() {
    let r = root("again");
    let (_, a) = cost::build(&r).unwrap();
    let (_, b) = cost::build(&r).unwrap();
    assert_eq!(a, b);
}

#[test]
fn plan_names_match_first_word() {
    let p = cost::plans(
        "| Agent | Plan | Price | Period |\n|---|---|---|---|\n| Grok CLI | x | ~$30 | monthly; weekly |\n",
    );
    assert_eq!(p[0].plan_usd, Some(30.0));
    assert!(cost::plan_for(&p, "grok").is_some());
    assert!(cost::plan_for(&p, "Gro").is_none());
}

/// T618: cached input is priced at the cache-read rate, fresh at the full
/// input rate; with no fresh count all input is fresh.
#[test]
fn cached_input_at_the_cache_read_rate() {
    let m = cost::Market {
        date: "d".into(),
        input: 1e-6,
        output: 4e-6,
        cache_read: None,
    };
    let t = |fresh| cost::Tokens {
        input: Some(1_000_000),
        output: Some(100_000),
        fresh,
    };
    // 0.1M fresh × $1 + 0.9M cached × $0.10 + 0.1M out × $4 = 0.59
    let (u, src) = cost::price_run(None, t(Some(100_000)), None, Some(&m));
    assert!(
        close(u.unwrap(), 0.59) && src == "estimated:market",
        "{u:?}"
    );
    let (u, _) = cost::price_run(None, t(None), None, Some(&m));
    assert!(close(u.unwrap(), 1.4), "{u:?}");
    let plan = cost::Plan {
        in_per_m: Some(2.0),
        out_per_m: Some(8.0),
        ..Default::default()
    };
    let with_rate = cost::Market {
        cache_read: Some(0.5e-6),
        ..m
    };
    // plan rates, market's cache fraction (0.5): 0.1M × $2 + 0.9M × $1 + 0.1M × $8 = 1.9
    let (u, src) = cost::price_run(None, t(Some(100_000)), Some(&plan), Some(&with_rate));
    assert!(close(u.unwrap(), 1.9) && src == "estimated:plan", "{u:?}");
}

/// T618: agent aliases find one plan (case, "Grok CLI", "DeepSeek").
#[test]
fn plan_for_aliases() {
    let ps = cost::plans(
        "| Agent | Plan | Price | Period |\n|---|---|---|---|\n\
         | Codex | Pro | $200 | monthly |\n| Grok CLI | x | $1 in / $2 out per 1M | metered |\n\
         | DeepSeek-OR | y | $3 in / $4 out per 1M | metered |\n",
    );
    let name = |a: &str| cost::plan_for(&ps, a).map(|p| p.agent.clone());
    assert_eq!(name("codex").as_deref(), Some("Codex"));
    assert_eq!(name("Grok").as_deref(), Some("Grok CLI"));
    assert_eq!(name("grok cli").as_deref(), Some("Grok CLI"));
    assert_eq!(name("DeepSeek").as_deref(), Some("DeepSeek-OR"));
    assert_eq!(name("Nobody"), None);
}

/// T618: market/prices.json's `cache_read` is read; absent, it is None.
#[test]
fn market_file_cache_read() {
    let dir = std::env::temp_dir().join(format!("aeon-cost-mkt-{}", std::process::id()));
    fs::create_dir_all(aeon::store::market_data(&dir)).unwrap();
    let f = aeon::store::market_prices(&dir);
    fs::write(&f, r#"{"date":"d","in":2e-6,"out":8e-6,"cache_read":5e-7}"#).unwrap();
    let m = cost::market(&dir).unwrap();
    assert_eq!(m.cache_read, Some(5e-7));
    assert!(close(m.cache_fraction(), 0.25));
    fs::write(&f, r#"{"date":"d","in":2e-6,"out":8e-6}"#).unwrap();
    assert_eq!(cost::market(&dir).unwrap().cache_read, None);
    let _ = fs::remove_dir_all(&dir);
}
