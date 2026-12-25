// SPDX-License-Identifier: BSD-3-Clause
//! `ledger audit` and
//! `ledger nightly` on temp dirs and temp git repos only.
use aeon::ledger::audit::{self, Nightly};
use aeon::store::ledger_db;
use chrono::NaiveDate;
use rusqlite::Connection;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn tmp(name: &str) -> aeon::scratch::Scratch {
    aeon::scratch::test_dir(&format!("audit-{name}"))
}

/// A state dir at `root` with this records.db.
fn make(root: &Path, landings: &[(&str, &str)], survival: &[(&str, &str, i64, i64)]) -> PathBuf {
    fs::create_dir_all(root).unwrap();
    let path = ledger_db(root);
    let _ = fs::remove_file(&path);
    let con = Connection::open(path).unwrap();
    con.execute_batch(
        "CREATE TABLE landing (run_id TEXT, commit_id TEXT);
         CREATE TABLE survival (commit_id TEXT, check_date TEXT, lines_alive INTEGER, days INTEGER);",
    )
    .unwrap();
    for (r, c) in landings {
        con.execute("INSERT INTO landing VALUES (?1, ?2)", [r, c])
            .unwrap();
    }
    for (c, d, a, n) in survival {
        con.execute(
            "INSERT INTO survival VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![c, d, a, n],
        )
        .unwrap();
    }
    root.to_path_buf()
}

#[test]
fn clean() {
    let d = tmp("clean");
    let rows = [("a", "2026-12-01", 100, 0), ("a", "2026-12-08", 90, 7)];
    let new = make(&d.join("n"), &[("r1", "a")], &rows);
    let prev = make(&d.join("p"), &[("r1", "a")], &rows);
    assert_eq!(
        audit::audit(&new, Some(&ledger_db(&prev))).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn rise_flagged() {
    let d = tmp("rise");
    let prev = make(&d.join("p"), &[("r1", "a")], &[("a", "2026-12-01", 100, 0)]);
    let new = make(&d.join("n"), &[("r1", "a")], &[("a", "2026-12-01", 101, 0)]);
    assert_eq!(
        audit::audit(&new, Some(&ledger_db(&prev))).unwrap(),
        ["rise: a check 2026-12-01 alive 100 -> 101"]
    );
    // An equal count is not a rise.
    let same = make(&d.join("s"), &[("r1", "a")], &[("a", "2026-12-01", 100, 0)]);
    assert!(
        audit::audit(&same, Some(&ledger_db(&prev)))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn drop_over_half_flagged() {
    let d = tmp("drop");
    let new = make(
        &d.join("n"),
        &[("r1", "a")],
        &[("a", "2026-12-01", 100, 0), ("a", "2026-12-08", 49, 7)],
    );
    assert_eq!(
        audit::audit(&new, None).unwrap(),
        ["drop: a day 0 -> 7 alive 100 -> 49"]
    );
    let exactly_half = make(
        &d.join("m"),
        &[("r1", "a")],
        &[("a", "2026-12-01", 100, 0), ("a", "2026-12-08", 50, 7)],
    );
    assert!(audit::audit(&exactly_half, None).unwrap().is_empty());
    // Consecutive by days, not by check date: 0 -> 7 -> 30 (dated first), the 30 check drops.
    let seq = make(
        &d.join("q"),
        &[("r1", "a")],
        &[
            ("a", "2026-11-01", 10, 30),
            ("a", "2026-12-01", 30, 0),
            ("a", "2026-12-08", 30, 7),
        ],
    );
    assert_eq!(
        audit::audit(&seq, None).unwrap(),
        ["drop: a day 7 -> 30 alive 30 -> 10"]
    );
}

/// Record that `ledger survival` tried `commit` and could not resolve it.
fn attempt(root: &Path, commit: &str) {
    let con = Connection::open(ledger_db(root)).unwrap();
    con.execute_batch(
        "CREATE TABLE IF NOT EXISTS survival_attempt (commit_id TEXT PRIMARY KEY, run_id TEXT, tried TEXT)",
    )
    .unwrap();
    con.execute(
        "INSERT INTO survival_attempt VALUES (?1, 'r', '2026-12-01')",
        [commit],
    )
    .unwrap();
}

#[test]
fn unresolved_flagged() {
    let d = tmp("unres");
    let new = make(
        &d.join("n"),
        &[("r1", "a"), ("r2", "zz")],
        &[("a", "2026-12-01", 5, 0)],
    );
    // Never attempted: pending, not a flag.
    assert!(audit::audit(&new, None).unwrap().is_empty());
    assert_eq!(audit::pending(&new).unwrap(), 1);
    attempt(&new, "zz");
    assert_eq!(
        audit::audit(&new, None).unwrap(),
        ["unresolved: r2 commit zz"]
    );
    assert_eq!(audit::pending(&new).unwrap(), 0);
}

#[test]
fn missing_prev_ok_and_cli_result_line() {
    let d = tmp("missing");
    make(&d, &[], &[]);
    assert!(
        audit::audit(&d, Some(&d.join("none.db")))
            .unwrap()
            .is_empty()
    );
    let out = d.join("audit.txt");
    let args: Vec<OsString> = ["audit", "--root", d.to_str().unwrap(), "--prev"]
        .iter()
        .map(OsString::from)
        .chain([d.join("none.db").into(), "--out".into(), out.clone().into()])
        .collect();
    assert_eq!(audit::cli(&args).unwrap(), ("RESULT: OK\n".into(), 0));
    assert_eq!(fs::read_to_string(out).unwrap(), "RESULT: OK\n");
    // Flags are counted on the RESULT line.
    make(&d, &[("r2", "zz")], &[]);
    let args: Vec<OsString> = vec!["audit".into(), "--root".into(), d.clone().into()];
    assert_eq!(
        audit::cli(&args).unwrap(),
        ("pending: 1\nRESULT: OK\n".into(), 0)
    );
    attempt(&d, "zz");
    assert_eq!(
        audit::cli(&args).unwrap(),
        ("unresolved: r2 commit zz\nRESULT: FLAGS 1\n".into(), 0)
    );
}

#[test]
fn nightly_has_twenty_minutes_when_nothing_is_said() {
    let n = audit::parse_nightly(&[]).unwrap();
    assert_eq!(n.budget, Some(Duration::from_secs(1200)));
    assert_eq!((n.root, n.older_than), (aeon::store::default_root(), 14));
    let n = audit::parse_nightly(&["--budget".into(), "5".into()]).unwrap();
    assert_eq!(n.budget, Some(Duration::from_secs(5)));
    assert!(audit::parse_nightly(&["--budget".into(), "x".into()]).is_err());
}

fn git(repo: &Path, args: &[&str]) {
    let date = "2020-01-02T12:00:00Z";
    let ok = Command::new("git")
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
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

fn head(repo: &Path) -> String {
    let o = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}

fn survival_count(root: &Path) -> i64 {
    Connection::open(ledger_db(root))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM survival", [], |r| r.get(0))
        .unwrap()
}

/// Nightly: prev.db kept, rows carried over by build (the second night adds
/// no checks), the audit written, closed ledger files archived, RESULT printed.
#[test]
fn nightly_builds_carries_audits_and_archives() {
    let base = tmp("nightly");
    let (repos, root) = (base.join("repos"), base.join("root"));
    let repo = repos.join("one");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(repos.join("not-a-repo")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("src/a.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "a"]);
    let c = head(&repo);
    assert_eq!(audit::repos_under(&repos), std::slice::from_ref(&repo));
    fs::create_dir_all(aeon::store::ledger_dir(&root)).unwrap();
    // No repo in the record: found through --repos-under's index.
    let rec = format!(
        "{{\"event\":\"outcome\",\"agent\":\"Codex\",\"run_id\":\"r1\",\"result\":\"landed\",\"commit\":\"{c}\"}}\n"
    );
    fs::write(
        aeon::store::ledger_dir(&root).join("2020-01-02.jsonl"),
        &rec,
    )
    .unwrap();
    fs::write(aeon::store::ledger_dir(&root).join("2020-01-03.jsonl"), "").unwrap();
    let night = |day: &str| Nightly {
        root: root.clone(),
        repos: audit::repos_under(&repos),
        budget: None,
        older_than: 14,
        day: NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap(),
        archived_at: format!("{day}T03:30:00Z"),
        progress: false,
    };
    let out = audit::nightly(&night("2026-12-16")).unwrap();
    assert!(out.ends_with("RESULT: OK\n"), "{out}");
    assert!(out.contains("4 checks added"), "{out}");
    let log = root.join("logs/ledger-survival/2026-12-16");
    assert!(!log.join("prev.db").exists());
    for f in ["build.log", "survival.log", "audit.txt", "archive.log"] {
        assert!(log.join(f).is_file(), "{f}");
    }
    assert_eq!(
        fs::read_to_string(log.join("audit.txt")).unwrap(),
        "RESULT: OK\n"
    );
    assert!(
        !aeon::store::ledger_dir(&root)
            .join("2020-01-02.jsonl")
            .exists()
    );
    assert!(
        aeon::store::ledger_dir(&root)
            .join("archive/MANIFEST.json")
            .is_file()
    );
    assert_eq!(survival_count(&root), 4);

    let out = audit::nightly(&night("2026-12-17")).unwrap();
    assert!(out.contains(" 0 checks added"), "{out}");
    assert!(out.ends_with("RESULT: OK\n"), "{out}");
    assert!(
        root.join("logs/ledger-survival/2026-12-17/prev.db")
            .is_file()
    );
    assert_eq!(survival_count(&root), 4);
}

/// A rise against prev.db is flagged by the nightly run.
#[test]
fn nightly_flags_against_prev() {
    let root = tmp("nightly-flag");
    fs::create_dir_all(aeon::store::ledger_dir(&root)).unwrap();
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    let log = root.join(format!("logs/ledger-survival/{day}"));
    fs::create_dir_all(&log).unwrap();
    let before = make(&root.join("before"), &[], &[("a", "2026-12-01", 1, 0)]);
    fs::copy(ledger_db(&before), log.join("prev.db")).unwrap();
    // Seed an old records.db whose carried row has more lines than prev.db.
    aeon::ledger::db::build(&root).unwrap();
    let conn = Connection::open(ledger_db(&root)).unwrap();
    aeon::ledger::survival::ensure_columns(&conn).unwrap();
    conn.execute(
        "INSERT INTO survival (commit_id, check_date, lines_alive, days) VALUES ('a', '2026-12-01', 3, 0)",
        [],
    )
    .unwrap();
    drop(conn);
    let n = Nightly {
        root: root.clone(),
        repos: vec![],
        budget: None,
        older_than: 14,
        day,
        archived_at: "2026-12-17T03:30:00Z".into(),
        progress: false,
    };
    let out = audit::nightly(&n).unwrap();
    assert!(
        out.contains("rise: a check 2026-12-01 alive 1 -> 3\n"),
        "{out}"
    );
    assert!(out.ends_with("RESULT: FLAGS 1\n"), "{out}");
}

/// A budget-stopped run leaves landings pending (RESULT OK, `pending: N`);
/// a full run flags only the commit that truly cannot be found.
#[test]
fn nightly_budget_stop_is_pending_not_unresolved() {
    let base = tmp("pending");
    let (repos, root) = (base.join("repos"), base.join("root"));
    let repo = repos.join("one");
    fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("src/a.rs"), "fn a() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "a"]);
    let c = head(&repo);
    let gone = "0123456789abcdef0123456789abcdef01234567";
    fs::create_dir_all(aeon::store::ledger_dir(&root)).unwrap();
    let rec = format!(
        "{{\"event\":\"outcome\",\"agent\":\"Codex\",\"run_id\":\"r1\",\"result\":\"landed\",\"commit\":\"{c}\"}}\n\
         {{\"event\":\"outcome\",\"agent\":\"Codex\",\"run_id\":\"r2\",\"result\":\"landed\",\"commit\":\"{gone}\"}}\n"
    );
    fs::write(
        aeon::store::ledger_dir(&root).join("2020-01-02.jsonl"),
        &rec,
    )
    .unwrap();
    let night = |day: &str, budget: Option<Duration>| Nightly {
        root: root.clone(),
        repos: vec![repo.clone()],
        budget,
        older_than: 14,
        day: NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap(),
        archived_at: format!("{day}T03:30:00Z"),
        progress: false,
    };
    let out = audit::nightly(&night("2026-12-16", Some(Duration::ZERO))).unwrap();
    assert!(out.contains("2 left for the next run"), "{out}");
    assert!(!out.contains("unresolved:"), "{out}");
    assert!(out.ends_with("pending: 2\nRESULT: OK\n"), "{out}");
    assert_eq!(
        fs::read_to_string(root.join("logs/ledger-survival/2026-12-16/audit.txt")).unwrap(),
        "pending: 2\nRESULT: OK\n"
    );

    let out = audit::nightly(&night("2026-12-17", None)).unwrap();
    assert!(
        out.contains(&format!("unresolved: r2 commit {gone}\n")),
        "{out}"
    );
    assert!(!out.contains("pending: "), "{out}");
    assert!(out.ends_with("RESULT: FLAGS 1\n"), "{out}");
    // The attempt is carried through the next build: still flagged, not pending.
    let out = audit::nightly(&night("2026-12-18", Some(Duration::ZERO))).unwrap();
    assert!(
        out.ends_with(&format!("unresolved: r2 commit {gone}\nRESULT: FLAGS 1\n")),
        "{out}"
    );
}
