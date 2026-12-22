// SPDX-License-Identifier: BSD-3-Clause
//! A1-LEDGER build: fixture JSONL into records.db, compared row by row.
use aeon::ledger::db;
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-ledger-db-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(aeon::store::ledger_dir(&dir)).unwrap();
    for f in ["a.jsonl", "b.jsonl"] {
        fs::copy(
            format!("tests/fixtures/ledger-db/{f}"),
            aeon::store::ledger_dir(&dir).join(f),
        )
        .unwrap();
    }
    dir
}

fn rows(root: &Path) -> Vec<String> {
    db::dump(&Connection::open(aeon::store::ledger_db(root)).unwrap()).unwrap()
}

#[test]
fn every_record_is_a_row_or_a_skip() {
    let r = root("map");
    let s = db::build(&r).unwrap();
    assert_eq!(
        s,
        db::Summary {
            records: 13,
            rows: 9,
            skips: 4
        }
    );
    let got = rows(&r);
    let want = [
        "dispatch|Text(\"r1\")|Text(\"T1\")|Text(\"Codex\")|Text(\"m1\")|Text(\"O1\")|Text(\"codex/T1\")|Null|Text(\"2026-12-12T00:13:00Z\")|Null|Text(\"go\")",
        "dispatch|Text(\"r2\")|Text(\"T2\")|Text(\"Grok\")|Text(\"g\")|Null|Null|Null|Text(\"2026-12-13T19:00:00Z\")|Null|Null",
        "run|Text(\"r1\")|Text(\"2026-12-12T00:13:00Z\")|Text(\"2026-12-12T00:18:01Z\")|Integer(0)|Real(301.0)|Integer(1000)|Integer(200)|Text(\"session\")|Null|Null|Integer(1)|Null|Null|Null|Null|Null|Null",
        "run|Text(\"r2\")|Text(\"2026-12-13T19:00:00Z\")|Null|Null|Null|Null|Null|Null|Null|Null|Null|Null|Null|Null|Null|Null|Null",
        "output|Text(\"r1\")|Null|Text(\"landed\")|Integer(3)|Integer(40)|Integer(2)|Null|Null",
        "output|Text(\"r2\")|Null|Text(\"rejected\")|Null|Null|Null|Null|Null",
        "review|Text(\"r1\")|Integer(0)|Text(\"2026-12-12T01:00:00Z\")|Text(\"partial\")|Text(\"changed\")|Text(\"c1\")|Null|Null|Text(\"[\\\"a\\\"]\")",
        "review|Text(\"r1\")|Integer(1)|Text(\"2026-12-12T02:00:00Z\")|Text(\"pass\")|Text(\"changed\")|Text(\"c2\")|Null|Integer(1)|Text(\"[\\\"b\\\",\\\"c\\\"]\")",
        "orchestration|Text(\"c1\")|Text(\"T9\")|Text(\"plan\")|Text(\"2026-12-13T18:41:58Z\")|Text(\"2026-12-13T18:54:38Z\")|Integer(5000)|Integer(700)|Null|Text(\"[\\\"T1\\\"]\")",
        "landing|Text(\"r1\")|Null|Text(\"abc123\")|Text(\"2026-12-12T03:00:00Z\")|Integer(38)|Integer(2)|Integer(10)|Integer(28)|Null",
        "skip|Text(\"a.jsonl\")|Integer(2)|Text(\"no run_id: probe\")",
        "skip|Text(\"a.jsonl\")|Integer(5)|Text(\"malformed\")",
        "skip|Text(\"b.jsonl\")|Integer(4)|Text(\"duplicate start\")",
        "skip|Text(\"b.jsonl\")|Integer(6)|Text(\"no run_id: -\")",
    ];
    assert_eq!(got, want);
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn rebuilds_are_identical_and_lose_nothing() {
    let r = root("again");
    db::build(&r).unwrap();
    let first = rows(&r);
    db::build(&r).unwrap();
    assert_eq!(rows(&r), first);
    fs::remove_file(aeon::store::ledger_db(&r)).unwrap();
    db::build(&r).unwrap();
    assert_eq!(rows(&r), first);
    let conn = Connection::open(aeon::store::ledger_db(&r)).unwrap();
    for t in ["survival", "price"] {
        let n: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
    drop(conn);
    let _ = fs::remove_dir_all(&r);
}
