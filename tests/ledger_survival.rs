// SPDX-License-Identifier: BSD-3-Clause
//! A1-LEDGER landing split and survival on temporary git repos (git only).
use aeon::ledger::{db, survival};
use chrono::NaiveDate;
use rusqlite::{Connection, params};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git(repo: &Path, date: &str, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn write(repo: &Path, path: &str, lines: &[&str]) {
    let p = repo.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut text = lines.join("\n");
    text.push('\n');
    fs::write(p, text).unwrap();
}

fn commit(repo: &Path, date: &str) -> String {
    git(repo, date, &["add", "-A"]);
    git(repo, date, &["commit", "-q", "-m", date]);
    git(repo, date, &["rev-parse", "HEAD"])
}

const X: [&str; 3] = [
    "let moved_first_value = compute_moved_first_value(alpha, beta);",
    "let moved_second_value = compute_moved_second_value(gamma, delta);",
    "let moved_third_value = compute_moved_third_value(epsilon, zeta);",
];
const Y: [&str; 3] = [
    "let kept_first_value = compute_kept_first_value(theta, iota, kappa);",
    "let kept_second_value = compute_kept_second_value(lambda, mu, nu);",
    "let dropped_value = compute_dropped_value(omicron, pi, rho, sigma);",
];

/// Landing L on 2020-01-02 adds 6 code lines (blocks X, Y) and 2 test lines.
/// 01-05: X moves to src/b.rs, one Y line is dropped (day 7: 5 code, 2 test).
/// 01-20: Y's two lines are copied to src/c.rs, the test file is deleted
/// (day 30: 3 + 2 + 2 = 7 code, 0 test). 03-01: src/b.rs is deleted
/// (day 90: 4 code). Hand counts.
fn fixture(name: &str) -> (PathBuf, String) {
    let repo = std::env::temp_dir().join(format!("aeon-survival-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    git(&repo, "2020-01-01T12:00:00Z", &["init", "-q", "-b", "main"]);
    write(&repo, "src/a.rs", &["fn base() {}", "fn other() {}"]);
    commit(&repo, "2020-01-01T12:00:00Z");
    let mut a = vec!["fn base() {}", "fn other() {}"];
    a.extend(X);
    a.extend(Y);
    write(&repo, "src/a.rs", &a);
    write(
        &repo,
        "tests/a.rs",
        &[
            "#[test] fn landed_test_one() { assert!(true); }",
            "#[test] fn landed_test_two() { assert!(true); }",
        ],
    );
    let landed = commit(&repo, "2020-01-02T12:00:00Z");
    write(
        &repo,
        "src/a.rs",
        &["fn base() {}", "fn other() {}", Y[0], Y[1]],
    );
    write(&repo, "src/b.rs", &X);
    commit(&repo, "2020-01-05T12:00:00Z");
    write(&repo, "src/c.rs", &["// copy", Y[0], Y[1]]);
    fs::remove_file(repo.join("tests/a.rs")).unwrap();
    commit(&repo, "2020-01-20T12:00:00Z");
    fs::remove_file(repo.join("src/b.rs")).unwrap();
    commit(&repo, "2020-03-01T12:00:00Z");
    (repo, landed)
}

fn ledger(rows: &[(&str, Option<&str>, &str)]) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(db::SCHEMA).unwrap();
    for (run, repo, commit) in rows {
        conn.execute(
            "INSERT INTO landing (run_id, repo, commit_id) VALUES (?1, ?2, ?3)",
            params![run, repo, commit],
        )
        .unwrap();
    }
    conn
}

fn survival_rows(conn: &Connection) -> Vec<(String, i64, i64, i64, i64)> {
    conn.prepare(
        "SELECT check_date, days, lines_alive, test_alive, code_alive FROM survival ORDER BY days",
    )
    .unwrap()
    .query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

#[test]
fn split_counts_test_and_code_lines() {
    let (repo, landed) = fixture("split");
    assert_eq!(
        survival::split(&repo, &landed).unwrap(),
        survival::Split {
            test_added: 2,
            code_added: 6,
            test_removed: 0,
            code_removed: 0,
            skipped: 0
        }
    );
    let moved = git(
        &repo,
        "2020-01-05T12:00:00Z",
        &["rev-list", "-1", "--before=2020-01-06", "HEAD"],
    );
    assert_eq!(
        survival::split(&repo, &moved).unwrap(),
        survival::Split {
            test_added: 0,
            code_added: 3,
            test_removed: 0,
            code_removed: 4,
            skipped: 0
        }
    );
    // A rename counts its changed lines under the new path only.
    fs::remove_file(repo.join("src/a.rs")).unwrap();
    write(
        &repo,
        "tests/a.rs",
        &["fn base() {}", "fn renamed() {}", Y[0], Y[1]],
    );
    let renamed = commit(&repo, "2020-05-01T12:00:00Z");
    assert_eq!(
        survival::split(&repo, &renamed).unwrap(),
        survival::Split {
            test_added: 1,
            code_added: 0,
            test_removed: 1,
            code_removed: 0,
            skipped: 0
        }
    );
}

#[test]
fn survival_matches_hand_counts_with_moved_and_copied_lines() {
    let (repo, landed) = fixture("hand");
    let short = &landed[..7];
    let mut conn = ledger(&[("r1", None, short), ("r2", None, "deadbeef")]);
    let s = survival::update(&mut conn, std::slice::from_ref(&repo), date("2020-12-31")).unwrap();
    assert_eq!(
        s,
        survival::Summary {
            landings: 2,
            unresolved: 1,
            checks: 4,
            pending: 0,
            indexed: 1,
            left: 0
        }
    );
    assert_eq!(
        survival_rows(&conn),
        vec![
            ("2020-01-02".into(), 0, 8, 2, 6),
            ("2020-01-09".into(), 7, 7, 2, 5),
            ("2020-02-01".into(), 30, 7, 0, 7),
            ("2020-04-01".into(), 90, 4, 0, 4),
        ]
    );
    let row: (String, String, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT repo, commit_id, lines_added, lines_removed, test_lines, code_lines FROM landing WHERE run_id = 'r1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (repo.to_string_lossy().into_owned(), landed, 8, 0, 2, 6)
    );
}

#[test]
fn survival_is_incremental_and_waits_for_due_dates() {
    let (repo, landed) = fixture("incr");
    let mut conn = ledger(&[("r1", Some(repo.to_str().unwrap()), &landed)]);
    let s = survival::update(&mut conn, &[], date("2020-01-15")).unwrap();
    assert_eq!(
        s,
        survival::Summary {
            landings: 1,
            unresolved: 0,
            checks: 2,
            pending: 2,
            ..Default::default()
        }
    );
    let s = survival::update(&mut conn, &[], date("2020-01-15")).unwrap();
    assert_eq!(s.checks, 0);
    // A stored check is never redone: a changed value stays.
    conn.execute("UPDATE survival SET lines_alive = 99 WHERE days = 7", [])
        .unwrap();
    let s = survival::update(&mut conn, &[], date("2020-12-31")).unwrap();
    assert_eq!(
        s,
        survival::Summary {
            landings: 1,
            unresolved: 0,
            checks: 2,
            pending: 0,
            ..Default::default()
        }
    );
    let rows = survival_rows(&conn);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1].2, 99);
}

#[test]
fn test_path_rules() {
    for p in [
        "tests/a.rs",
        "src/test/x.py",
        "web/__tests__/a.js",
        "spec/a.rb",
        "tests2/../fixtures/a.json",
        "test_a.py",
        "src/a_test.go",
        "lib/a_spec.rb",
        "src/a.test.ts",
        "src/a.spec.js",
    ] {
        assert!(survival::is_test(p), "{p}");
    }
    for p in [
        "src/a.rs",
        "src/testing.rs",
        "contest/a.rs",
        "src/latest.rs",
        "attest_x.rs",
    ] {
        assert!(!survival::is_test(p), "{p}");
    }
}

/// `ledger build` (and so `ledger cost`) keeps the git-derived survival rows
/// and landing splits of the old records.db: the next survival run adds nothing.
#[test]
fn rebuild_carries_survival_over() {
    let (repo, landed) = fixture("carry");
    let root =
        std::env::temp_dir().join(format!("aeon-survival-carry-root-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(aeon::store::ledger_dir(&root)).unwrap();
    let short = &landed[..10];
    fs::write(
        aeon::store::ledger_dir(&root).join("a.jsonl"),
        format!(
            "{{\"event\":\"outcome\",\"run_id\":\"r1\",\"result\":\"landed\",\"repo\":{},\"commit\":\"{short}\"}}\n",
            serde_json::to_string(repo.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    db::build(&root).unwrap();
    let mut conn = Connection::open(aeon::store::ledger_db(&root)).unwrap();
    let s = survival::update(&mut conn, &[], date("2020-12-31")).unwrap();
    assert_eq!(s.checks, 4);
    let before = survival_rows(&conn);
    drop(conn);
    aeon::ledger::cost::build(&root).unwrap();
    let mut conn = Connection::open(aeon::store::ledger_db(&root)).unwrap();
    assert_eq!(survival_rows(&conn), before);
    let split: (String, i64, i64) = conn
        .query_row(
            "SELECT commit_id, test_lines, code_lines FROM landing",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(split, (landed.clone(), 2, 6));
    let s = survival::update(&mut conn, &[], date("2020-12-31")).unwrap();
    assert_eq!(s.checks, 0);
    // Without an old records.db nothing is carried.
    drop(conn);
    fs::remove_file(aeon::store::ledger_db(&root)).unwrap();
    db::build(&root).unwrap();
    let conn = Connection::open(aeon::store::ledger_db(&root)).unwrap();
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM survival", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

/// A commit touching logs/, a jsonl ledger, a .db file, a binary and a
/// source file over 1 MB counts and blames only its source lines; the rest
/// is `skipped` in the landing row.
#[test]
fn non_source_paths_are_skipped_not_blamed() {
    let repo = std::env::temp_dir().join(format!("aeon-survival-skip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    let d = "2020-01-01T12:00:00Z";
    git(&repo, d, &["init", "-q", "-b", "main"]);
    write(&repo, "README", &["r"]);
    commit(&repo, d);
    let d = "2020-01-02T12:00:00Z";
    write(&repo, "src/a.rs", &["fn a() {}", "fn b() {}"]);
    write(&repo, "tests/t.rs", &["#[test] fn t() {}"]);
    write(&repo, "logs/2020-01-02/run.txt", &["l1", "l2", "l3"]);
    write(&repo, "ledger/a.jsonl", &["{}", "{}"]);
    write(&repo, "notes.log", &["x"]);
    write(&repo, "deep/node_modules/m.js", &["m"]);
    fs::write(repo.join("data.bin"), [0u8, 1, 2, 0, 255]).unwrap();
    let big: Vec<String> = (0..40_000)
        .map(|i| format!("line {i} padding padding"))
        .collect();
    let big: Vec<&str> = big.iter().map(String::as_str).collect();
    write(&repo, "src/huge.rs", &big);
    let landed = commit(&repo, d);
    assert_eq!(
        survival::split(&repo, &landed).unwrap(),
        survival::Split {
            test_added: 1,
            code_added: 2,
            test_removed: 0,
            code_removed: 0,
            skipped: 3 + 2 + 1 + 1 + 40_000
        }
    );
    let a = survival::alive(&repo, &landed, &landed).unwrap();
    assert_eq!(a, survival::Alive { test: 1, code: 2 });
    let mut conn = ledger(&[("r1", Some(repo.to_str().unwrap()), &landed)]);
    survival::update(&mut conn, &[], date("2020-01-02")).unwrap();
    let row: (i64, i64, i64) = conn
        .query_row(
            "SELECT test_lines, code_lines, skipped FROM landing",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (1, 2, 40_007));
    for p in [
        "logs/x.rs",
        "a/brief/b.md",
        "ledger/x",
        "target/a.rs",
        "x.LOG",
        "a.db",
        "b.jsonl",
    ] {
        assert!(!survival::is_source(p), "{p}");
    }
    for p in ["src/a.rs", "logsx/a.rs", "catalog.rs", "a.dbx"] {
        assert!(survival::is_source(p), "{p}");
    }
}

fn simple_repo(name: &str, date_s: &str) -> (PathBuf, String) {
    let repo = std::env::temp_dir().join(format!("aeon-survival-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    git(&repo, date_s, &["init", "-q", "-b", "main"]);
    write(&repo, "src/a.rs", &[&format!("fn {name}() {{}}")]);
    let c = commit(&repo, date_s);
    (repo, c)
}

/// Landings with no repo are found through the commit index; each repo is
/// indexed once per run and again only when its HEAD moved; the repo found
/// is recorded so the next run looks nowhere else.
#[test]
fn index_resolves_once_per_repo() {
    let (one, _) = simple_repo("idx-one", "2020-01-01T12:00:00Z");
    let (two, c2) = simple_repo("idx-two", "2020-01-02T12:00:00Z");
    write(&two, "src/b.rs", &["fn b() {}"]);
    let c2b = commit(&two, "2020-01-03T12:00:00Z");
    let mut conn = ledger(&[
        ("r1", None, &c2[..8]),
        ("r2", Some("idx-two-x"), &c2b[..9]),
        ("r3", None, "abcdef12"),
    ]);
    let repos = vec![one.clone(), two.clone()];
    let s = survival::update(&mut conn, &repos, date("2020-01-01")).unwrap();
    assert_eq!((s.indexed, s.unresolved, s.landings), (2, 1, 3));
    let got: Vec<(String, String)> = conn
        .prepare("SELECT repo, commit_id FROM landing WHERE run_id IN ('r1','r2') ORDER BY run_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let t = two.to_string_lossy().into_owned();
    assert_eq!(got, vec![(t.clone(), c2.clone()), (t.clone(), c2b.clone())]);
    // Unchanged HEADs: nothing is re-indexed.
    let s = survival::update(&mut conn, &repos, date("2020-01-01")).unwrap();
    assert_eq!(s.indexed, 0);
    // A new commit in one repo re-indexes that repo only.
    write(&one, "src/c.rs", &["fn c() {}"]);
    let c1 = commit(&one, "2020-01-04T12:00:00Z");
    conn.execute(
        "INSERT INTO landing (run_id, commit_id) VALUES ('r4', ?1)",
        params![&c1[..10]],
    )
    .unwrap();
    let s = survival::update(&mut conn, &repos, date("2020-01-01")).unwrap();
    assert_eq!(s.indexed, 1);
    let r4: String = conn
        .query_row("SELECT repo FROM landing WHERE run_id = 'r4'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(r4, one.to_string_lossy());
}

/// A spent budget stops cleanly: the rest stays pending for the next run,
/// which finishes it.
#[test]
fn budget_leaves_pending_checks() {
    let (repo, landed) = fixture("budget");
    let mut conn = ledger(&[("r1", Some(repo.to_str().unwrap()), &landed)]);
    let opts = survival::Options {
        budget: Some(std::time::Duration::ZERO),
        progress: false,
    };
    let s = survival::update_with(&mut conn, &[], date("2020-12-31"), opts).unwrap();
    assert_eq!((s.checks, s.left), (0, 1));
    assert!(survival_rows(&conn).is_empty());
    let s = survival::update_with(
        &mut conn,
        &[],
        date("2020-12-31"),
        survival::Options::default(),
    )
    .unwrap();
    assert_eq!((s.checks, s.left), (4, 0));
}
