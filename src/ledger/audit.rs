// SPDX-License-Identifier: BSD-3-Clause
//! `aeon ledger audit` and `aeon ledger nightly` (A1-LEDGER operations, T577).
//!
//! The audit is planning's tools/survival-audit.py ported unchanged. It compares
//! the survival rows of a new records.db with last night's copy and flags, one
//! line each:
//! - `rise`: a (commit, check date) whose alive count went up since the old copy;
//! - `drop`: a commit losing more than half its alive lines between consecutive
//!   checks (day 0 -> 7 -> 30 -> 90) in the new database;
//! - `unresolved`: a landing with a commit id but no survival row whose
//!   resolution `ledger survival` attempted and failed (survival_attempt, T604).
//!
//! A landing with no survival row that survival never reached (a budget-stopped
//! run) is not a flag: it is counted as `pending: N` before the RESULT line.
//!
//! The nightly run keeps last night's database as prev.db, then builds (survival
//! rows carried over, T573), runs survival under its time budget (T602), audits
//! and archives (T576), writing logs/ledger-survival/DAY/ and ending with
//! `RESULT: OK|FLAGS n`.
use chrono::NaiveDate;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The share of alive lines a commit may lose between consecutive checks.
pub const DROP: f64 = 0.5;

fn open_ro(db: &Path) -> Option<Connection> {
    if !db.is_file() {
        return None;
    }
    Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()
}

/// One commit's checks: (days, check date, lines alive).
type Checks<'a> = Vec<(Option<i64>, &'a str, i64)>;

type Rows = BTreeMap<(String, String), (Option<i64>, Option<i64>)>;

fn rows(db: Option<&Path>) -> Rows {
    let Some(conn) = db.and_then(open_ro) else {
        return Rows::new();
    };
    let Ok(mut st) = conn.prepare("SELECT commit_id, check_date, days, lines_alive FROM survival")
    else {
        return Rows::new();
    };
    st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?))))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Landings with a commit id and no survival row, split into (attempted and
/// failed, not yet reached). A database without survival_attempt has no attempts.
fn unresolved(db: &Path) -> Result<(Vec<(String, String)>, usize), String> {
    let conn = open_ro(db).ok_or_else(|| format!("{}: cannot open", db.display()))?;
    let has_attempts: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'survival_attempt'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| format!("{}: {e}", db.display()))?;
    let tried = if has_attempts {
        "commit_id IN (SELECT commit_id FROM survival_attempt WHERE commit_id IS NOT NULL)"
    } else {
        "0"
    };
    let mut st = conn
        .prepare(&format!(
            "SELECT run_id, commit_id, {tried} FROM landing WHERE commit_id IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM survival WHERE survival.commit_id = landing.commit_id) \
             ORDER BY run_id"
        ))
        .map_err(|e| e.to_string())?;
    let all: Vec<(String, String, bool)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let pending = all.iter().filter(|x| !x.2).count();
    Ok((
        all.into_iter()
            .filter(|x| x.2)
            .map(|x| (x.0, x.1))
            .collect(),
        pending,
    ))
}

/// Landings survival has not reached yet (no survival row, never attempted).
pub fn pending(db: &Path) -> Result<usize, String> {
    unresolved(db).map(|u| u.1)
}

fn short(c: &str) -> &str {
    c.get(..12).unwrap_or(c)
}

fn show(v: Option<i64>) -> String {
    v.map_or_else(|| "None".into(), |n| n.to_string())
}

/// The flags for `new_db` against `prev_db` (missing or unreadable prev = none).
pub fn audit(new_db: &Path, prev_db: Option<&Path>) -> Result<Vec<String>, String> {
    let (new, prev) = (rows(Some(new_db)), rows(prev_db));
    let mut flags = Vec::new();
    for (key, (_, alive)) in &new {
        if let Some((_, was)) = prev.get(key)
            && alive.unwrap_or(0) > was.unwrap_or(0)
        {
            flags.push(format!(
                "rise: {} check {} alive {} -> {}",
                short(&key.0),
                key.1,
                show(*was),
                show(*alive)
            ));
        }
    }
    let mut by_commit: BTreeMap<&str, Checks> = BTreeMap::new();
    for ((c, d), (days, alive)) in &new {
        by_commit
            .entry(c)
            .or_default()
            .push((*days, d, alive.unwrap_or(0)));
    }
    for (c, mut seq) in by_commit {
        seq.sort();
        for w in seq.windows(2) {
            let ((d0, _, a0), (d1, _, a1)) = (w[0], w[1]);
            if a0 > 0 && (a1 as f64) < a0 as f64 * (1.0 - DROP) {
                flags.push(format!(
                    "drop: {} day {} -> {} alive {a0} -> {a1}",
                    short(c),
                    show(d0),
                    show(d1)
                ));
            }
        }
    }
    for (run, c) in unresolved(new_db)?.0 {
        flags.push(format!("unresolved: {run} commit {c}"));
    }
    Ok(flags)
}

/// The audit's printed lines: the flags, `pending: N` when landings are not
/// reached yet (not a flag), then `RESULT: OK` or `RESULT: FLAGS n`.
pub fn result_lines(flags: &[String], pending: usize) -> Vec<String> {
    let mut out = flags.to_vec();
    if pending > 0 {
        out.push(format!("pending: {pending}"));
    }
    out.push(if flags.is_empty() {
        "RESULT: OK".into()
    } else {
        format!("RESULT: FLAGS {}", flags.len())
    });
    out
}

/// One nightly run's settings; `day` and `archived_at` are parameters so tests fix them.
#[derive(Debug, Clone)]
pub struct Nightly {
    pub root: PathBuf,
    pub repos: Vec<PathBuf>,
    pub budget: Option<Duration>,
    pub older_than: i64,
    pub day: NaiveDate,
    pub archived_at: String,
    pub progress: bool,
}

/// Run the nightly steps; returns the printed text. Errors name the failing step.
pub fn nightly(n: &Nightly) -> Result<String, String> {
    let root = &n.root;
    let rel = format!("logs/ledger-survival/{}", n.day);
    let log = root.join(&rel);
    fs::create_dir_all(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let (db, prev) = (crate::store::ledger_db(root), log.join("prev.db"));
    // a. last night's database; a rerun the same day keeps the first copy.
    if db.is_file() && !prev.is_file() {
        fs::copy(&db, &prev).map_err(|e| format!("prev.db: {e}"))?;
    }
    let write = |name: &str, text: &str| {
        fs::write(log.join(name), text).map_err(|e| format!("{rel}/{name}: {e}"))
    };
    let mut out = String::new();
    // b. rebuild; survival rows and landing splits are carried over (T573).
    let (s, c) = super::cost::build(root).map_err(|e| format!("build: {e}"))?;
    let line = format!(
        "records.db: {} records, {} rows, {} skips, ${:.2} total",
        s.records,
        s.rows,
        s.skips,
        c.total_usd()
    );
    write("build.log", &format!("{line}\n"))?;
    out.push_str(&format!("build: {line}\n"));
    // c. survival, incremental, under the time budget (T602).
    let opts = super::survival::Options {
        budget: n.budget,
        progress: n.progress,
    };
    let t0 = std::time::Instant::now();
    let s = super::survival::run(root, &n.repos, opts).map_err(|e| format!("survival: {e}"))?;
    let line = format!(
        "survival: {} landings, {} unresolved, {} checks added, {} pending, {} repos indexed, {} left for the next run",
        s.landings, s.unresolved, s.checks, s.pending, s.indexed, s.left
    );
    write("survival.log", &format!("{line}\n"))?;
    out.push_str(&format!(
        "{line} ({}s, {} repos)\n",
        t0.elapsed().as_secs(),
        n.repos.len()
    ));
    // d. audit against prev.db.
    let prev_db = prev.is_file().then_some(prev.as_path());
    let flags = audit(&db, prev_db).map_err(|e| format!("audit: {e}"))?;
    let waiting = pending(&db).map_err(|e| format!("audit: {e}"))?;
    let lines = result_lines(&flags, waiting);
    write("audit.txt", &(lines.join("\n") + "\n"))?;
    // e. archive closed ledger files and old log days.
    let o = super::archive::Options {
        older_than: n.older_than,
        dry_run: false,
        today: n.day,
        archived_at: n.archived_at.clone(),
    };
    let rep = super::archive::run(root, &o).map_err(|e| format!("archive: {e}"))?;
    let text = rep.text(false);
    write("archive.log", &text)?;
    out.push_str(&format!("archive: {}\n", text.lines().last().unwrap_or("")));
    for f in flags.iter().take(50) {
        out.push_str(f);
        out.push('\n');
    }
    if waiting > 0 {
        out.push_str(&format!("pending: {waiting}\n"));
    }
    out.push_str(lines.last().map_or("", String::as_str));
    out.push('\n');
    Ok(out)
}

/// `dir` itself if it holds `.git`, then every immediate subdirectory that does (sorted).
pub fn repos_under(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|it| {
            it.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.join(".git").exists())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    if dir.join(".git").exists() {
        v.insert(0, dir.to_path_buf());
    }
    v
}

const AUDIT: &str = "expected ledger audit [--root DIR] [--prev DB] [--out FILE]";
const NIGHTLY: &str = "expected ledger nightly [--root DIR] [--repo DIR]... [--repos-under DIR]... [--budget SECS] [--older-than DAYS]";

fn now() -> Result<(NaiveDate, String), String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;
    let t = chrono::DateTime::from_timestamp(secs, 0).ok_or("clock out of range")?;
    Ok((t.date_naive(), t.format("%Y-%m-%dT%H:%M:%SZ").to_string()))
}

/// Parse `ledger nightly` flags (after the subcommand): defaults root `.`,
/// budget [`super::survival::DEFAULT_BUDGET_SECS`], older-than 14, today (UTC).
pub fn parse_nightly(args: &[OsString]) -> Result<Nightly, (String, i32)> {
    let bad = || (format!("{NIGHTLY}\n"), 2);
    let mut it = args.iter().map(|a| a.to_string_lossy().into_owned());
    let mut root = crate::store::default_root();
    let (mut repos, mut budget, mut older) =
        (Vec::new(), super::survival::DEFAULT_BUDGET_SECS, 14i64);
    while let Some(flag) = it.next() {
        let v = it.next().ok_or_else(bad)?;
        match flag.as_str() {
            "--root" => root = v.into(),
            "--repo" => repos.push(PathBuf::from(v)),
            "--repos-under" => repos.extend(repos_under(Path::new(&v))),
            "--budget" => budget = v.parse().map_err(|_| bad())?,
            "--older-than" => older = v.parse().ok().filter(|d| *d >= 0).ok_or_else(bad)?,
            _ => return Err(bad()),
        }
    }
    let (day, archived_at) = now().map_err(|e| (format!("RESULT: ERROR {e}\n"), 1))?;
    Ok(Nightly {
        root,
        repos,
        budget: Some(Duration::from_secs(budget)),
        older_than: older,
        day,
        archived_at,
        progress: true,
    })
}

/// `aeon ledger audit|nightly ARGS`: (stdout text, exit code). `args[0]` is the subcommand.
/// Usage errors exit 2; a failed step prints `RESULT: ERROR ...` and exits 1.
pub fn cli(args: &[OsString]) -> (String, i32) {
    let sub = args.first().and_then(|a| a.to_str()).unwrap_or("");
    if sub == "nightly" {
        return match parse_nightly(&args[1..]) {
            Err(e) => e,
            Ok(n) => match nightly(&n) {
                Ok(text) => (text, 0),
                Err(e) => (format!("RESULT: ERROR {e}\n"), 1),
            },
        };
    }
    if sub != "audit" {
        return (format!("{AUDIT}\n{NIGHTLY}\n"), 2);
    }
    let mut it = args
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned());
    let (mut root, mut prev, mut out) = (crate::store::default_root(), None, None);
    while let Some(flag) = it.next() {
        let Some(v) = it.next() else {
            return (format!("{AUDIT}\n"), 2);
        };
        match flag.as_str() {
            "--root" => root = v.into(),
            "--prev" => prev = Some(PathBuf::from(v)),
            "--out" => out = Some(PathBuf::from(v)),
            _ => return (format!("{AUDIT}\n"), 2),
        }
    }
    let db = crate::store::ledger_db(&root);
    match audit(&db, prev.as_deref()).and_then(|f| Ok((f, pending(&db)?))) {
        Ok((flags, waiting)) => {
            let text = result_lines(&flags, waiting).join("\n") + "\n";
            if let Some(f) = out
                && let Err(e) = fs::write(&f, &text)
            {
                return (format!("RESULT: ERROR {}: {e}\n", f.display()), 1);
            }
            (text, 0)
        }
        Err(e) => (format!("RESULT: ERROR audit: {e}\n"), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(tag: &str) -> Scratch {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("audit-{tag}-{nanos}-{n}"));
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn db(path: &Path, sql: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(sql).unwrap();
    }

    const SCHEMA: &str = "
        CREATE TABLE survival (commit_id TEXT, check_date TEXT, days INTEGER, lines_alive INTEGER);
        CREATE TABLE landing (run_id TEXT, commit_id TEXT);
        CREATE TABLE survival_attempt (commit_id TEXT);
    ";

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    // --- result_lines ---

    #[test]
    fn result_lines_ok_when_no_flags_and_no_pending() {
        assert_eq!(result_lines(&[], 0), vec!["RESULT: OK"]);
    }

    #[test]
    fn result_lines_pending_without_flags() {
        assert_eq!(result_lines(&[], 3), vec!["pending: 3", "RESULT: OK"]);
    }

    #[test]
    fn result_lines_flags_counted() {
        let flags = vec!["rise: a".to_string(), "drop: b".to_string()];
        assert_eq!(
            result_lines(&flags, 0),
            vec!["rise: a", "drop: b", "RESULT: FLAGS 2"]
        );
    }

    #[test]
    fn result_lines_flags_and_pending() {
        let flags = vec!["unresolved: r commit c".to_string()];
        assert_eq!(
            result_lines(&flags, 5),
            vec!["unresolved: r commit c", "pending: 5", "RESULT: FLAGS 1"]
        );
    }

    // --- parse_nightly ---

    #[test]
    fn parse_nightly_defaults() {
        let n = parse_nightly(&[]).unwrap();
        assert_eq!(n.root, crate::store::default_root());
        assert_eq!(
            n.budget,
            Some(Duration::from_secs(
                super::super::survival::DEFAULT_BUDGET_SECS
            ))
        );
        assert_eq!(n.older_than, 14);
        assert!(n.repos.is_empty());
        assert!(n.progress);
    }

    #[test]
    fn parse_nightly_flags() {
        let args = os(&[
            "--root",
            "r",
            "--repo",
            "a",
            "--repo",
            "b",
            "--budget",
            "60",
            "--older-than",
            "7",
        ]);
        let n = parse_nightly(&args).unwrap();
        assert_eq!(n.root, PathBuf::from("r"));
        assert_eq!(n.repos, vec![PathBuf::from("a"), PathBuf::from("b")]);
        assert_eq!(n.budget, Some(Duration::from_secs(60)));
        assert_eq!(n.older_than, 7);
    }

    #[test]
    fn parse_nightly_rejects_unknown_flag() {
        let (msg, code) = parse_nightly(&os(&["--nope", "x"])).unwrap_err();
        assert_eq!(code, 2);
        assert!(msg.contains("expected ledger nightly"));
    }

    #[test]
    fn parse_nightly_rejects_missing_value() {
        let (_, code) = parse_nightly(&os(&["--root"])).unwrap_err();
        assert_eq!(code, 2);
    }

    #[test]
    fn parse_nightly_rejects_negative_older_than() {
        let (_, code) = parse_nightly(&os(&["--older-than", "-1"])).unwrap_err();
        assert_eq!(code, 2);
    }

    #[test]
    fn parse_nightly_rejects_bad_budget() {
        let (_, code) = parse_nightly(&os(&["--budget", "abc"])).unwrap_err();
        assert_eq!(code, 2);
    }

    // --- repos_under ---

    #[test]
    fn repos_under_finds_git_dirs() {
        let s = scratch("repos");
        fs::create_dir_all(s.0.join("a/.git")).unwrap();
        fs::create_dir_all(s.0.join("b/.git")).unwrap();
        fs::create_dir_all(s.0.join("c")).unwrap();
        assert_eq!(repos_under(&s.0), vec![s.0.join("a"), s.0.join("b")]);
    }

    #[test]
    fn repos_under_includes_dir_itself() {
        let s = scratch("repos-self");
        fs::create_dir_all(s.0.join(".git")).unwrap();
        fs::create_dir_all(s.0.join("sub/.git")).unwrap();
        assert_eq!(repos_under(&s.0), vec![s.0.clone(), s.0.join("sub")]);
    }

    #[test]
    fn repos_under_missing_dir_is_empty() {
        let s = scratch("repos-missing");
        assert!(repos_under(&s.0.join("nope")).is_empty());
    }

    // --- cli ---

    #[test]
    fn cli_unknown_subcommand_prints_usage() {
        let (text, code) = cli(&os(&["bogus"]));
        assert_eq!(code, 2);
        assert!(text.contains("expected ledger audit"));
        assert!(text.contains("expected ledger nightly"));
    }

    #[test]
    fn cli_empty_args_prints_usage() {
        let (text, code) = cli(&[]);
        assert_eq!(code, 2);
        assert!(text.contains("expected ledger audit"));
    }

    #[test]
    fn cli_nightly_bad_args() {
        let (text, code) = cli(&os(&["nightly", "--bogus", "x"]));
        assert_eq!(code, 2);
        assert!(text.contains("expected ledger nightly"));
    }

    #[test]
    fn cli_audit_prints_result() {
        let s = scratch("cli-audit");
        db(&crate::store::ledger_db(&s.0), SCHEMA);
        let root = s.0.to_string_lossy().into_owned();
        let args = vec![
            OsString::from("audit"),
            OsString::from("--root"),
            OsString::from(root),
        ];
        let (text, code) = cli(&args);
        assert_eq!(code, 0);
        assert_eq!(text, "RESULT: OK\n");
    }

    // --- audit / pending ---

    #[test]
    fn audit_no_flags_on_clean_db() {
        let s = scratch("audit-clean");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        assert!(audit(&dbp, None).unwrap().is_empty());
        assert_eq!(pending(&dbp).unwrap(), 0);
    }

    #[test]
    fn audit_flags_rise() {
        let s = scratch("audit-rise");
        let (newp, prevp) = (s.0.join("new.db"), s.0.join("prev.db"));
        db(&newp, SCHEMA);
        db(&prevp, SCHEMA);
        Connection::open(&newp)
            .unwrap()
            .execute(
                "INSERT INTO survival VALUES ('abcdef0123456789', '2026-01-01', 7, 10)",
                [],
            )
            .unwrap();
        Connection::open(&prevp)
            .unwrap()
            .execute(
                "INSERT INTO survival VALUES ('abcdef0123456789', '2026-01-01', 7, 5)",
                [],
            )
            .unwrap();
        assert_eq!(
            audit(&newp, Some(&prevp)).unwrap(),
            vec!["rise: abcdef012345 check 2026-01-01 alive 5 -> 10"]
        );
    }

    #[test]
    fn audit_flags_drop() {
        let s = scratch("audit-drop");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute(
            "INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 10)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO survival VALUES ('c1', '2026-01-08', 7, 4)", [])
            .unwrap();
        assert_eq!(
            audit(&dbp, None).unwrap(),
            vec!["drop: c1 day 0 -> 7 alive 10 -> 4"]
        );
    }

    #[test]
    fn audit_drop_boundary_exactly_half_is_not_flagged() {
        let s = scratch("audit-drop-half");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute(
            "INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 10)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO survival VALUES ('c1', '2026-01-08', 7, 5)", [])
            .unwrap();
        assert!(audit(&dbp, None).unwrap().is_empty());
    }

    #[test]
    fn audit_drop_across_three_checks() {
        let s = scratch("audit-drop3");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute(
            "INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO survival VALUES ('c1', '2026-01-08', 7, 60)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO survival VALUES ('c1', '2026-01-31', 30, 20)",
            [],
        )
        .unwrap();
        assert_eq!(
            audit(&dbp, None).unwrap(),
            vec!["drop: c1 day 7 -> 30 alive 60 -> 20"]
        );
    }

    #[test]
    fn audit_single_check_no_drop() {
        let s = scratch("audit-single");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        Connection::open(&dbp)
            .unwrap()
            .execute(
                "INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 10)",
                [],
            )
            .unwrap();
        assert!(audit(&dbp, None).unwrap().is_empty());
    }

    #[test]
    fn audit_zero_alive_no_drop() {
        let s = scratch("audit-zero");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute("INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 0)", [])
            .unwrap();
        conn.execute("INSERT INTO survival VALUES ('c1', '2026-01-08', 7, 0)", [])
            .unwrap();
        assert!(audit(&dbp, None).unwrap().is_empty());
    }

    #[test]
    fn audit_flags_unresolved_attempted() {
        let s = scratch("audit-unresolved");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute("INSERT INTO landing VALUES ('run1', 'deadbeef')", [])
            .unwrap();
        conn.execute("INSERT INTO survival_attempt VALUES ('deadbeef')", [])
            .unwrap();
        assert_eq!(
            audit(&dbp, None).unwrap(),
            vec!["unresolved: run1 commit deadbeef"]
        );
        assert_eq!(pending(&dbp).unwrap(), 0);
    }

    #[test]
    fn audit_pending_not_flagged() {
        let s = scratch("audit-pending");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        Connection::open(&dbp)
            .unwrap()
            .execute("INSERT INTO landing VALUES ('run1', 'deadbeef')", [])
            .unwrap();
        assert!(audit(&dbp, None).unwrap().is_empty());
        assert_eq!(pending(&dbp).unwrap(), 1);
    }

    #[test]
    fn audit_landing_without_commit_is_ignored() {
        let s = scratch("audit-nocommit");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        Connection::open(&dbp)
            .unwrap()
            .execute("INSERT INTO landing VALUES ('run1', NULL)", [])
            .unwrap();
        assert!(audit(&dbp, None).unwrap().is_empty());
        assert_eq!(pending(&dbp).unwrap(), 0);
    }

    #[test]
    fn audit_landing_with_survival_row_is_resolved() {
        let s = scratch("audit-resolved");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute("INSERT INTO landing VALUES ('run1', 'c1')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 10)",
            [],
        )
        .unwrap();
        assert!(audit(&dbp, None).unwrap().is_empty());
        assert_eq!(pending(&dbp).unwrap(), 0);
    }

    #[test]
    fn pending_without_attempt_table_counts_all() {
        let s = scratch("audit-noattempt");
        let dbp = crate::store::ledger_db(&s.0);
        db(
            &dbp,
            "CREATE TABLE survival (commit_id TEXT, check_date TEXT, days INTEGER, lines_alive INTEGER);
             CREATE TABLE landing (run_id TEXT, commit_id TEXT);",
        );
        Connection::open(&dbp)
            .unwrap()
            .execute("INSERT INTO landing VALUES ('run1', 'c1')", [])
            .unwrap();
        assert_eq!(pending(&dbp).unwrap(), 1);
        assert!(audit(&dbp, None).unwrap().is_empty());
    }

    #[test]
    fn audit_missing_db_errors() {
        let s = scratch("audit-missing");
        assert!(audit(&s.0.join("nope.db"), None).is_err());
    }

    #[test]
    fn audit_missing_prev_has_no_rise() {
        let s = scratch("audit-noprev");
        let newp = s.0.join("new.db");
        db(&newp, SCHEMA);
        Connection::open(&newp)
            .unwrap()
            .execute(
                "INSERT INTO survival VALUES ('c1', '2026-01-01', 0, 10)",
                [],
            )
            .unwrap();
        assert!(
            audit(&newp, Some(&s.0.join("missing.db")))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unresolved_ignores_null_survival_commit() {
        let s = scratch("audit-null-survival");
        let dbp = crate::store::ledger_db(&s.0);
        db(&dbp, SCHEMA);
        let conn = Connection::open(&dbp).unwrap();
        conn.execute(
            "INSERT INTO survival VALUES (NULL, '2026-01-01', 0, 10)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO landing VALUES ('run1', 'c1')", [])
            .unwrap();
        assert_eq!(pending(&dbp).unwrap(), 1);
    }

    #[test]
    fn null_attempt_does_not_hide_untried_landings() {
        let s = scratch("mixed");
        let path = crate::store::ledger_db(&s.0);
        db(&path, SCHEMA);
        db(
            &path,
            "INSERT INTO landing VALUES ('z','a'), ('x','b'), ('y','c'), ('w','d');
             INSERT INTO survival_attempt VALUES (NULL), ('a'), ('d');",
        );
        assert_eq!(pending(&path).unwrap(), 2);
        let flags = audit(&path, None).unwrap();
        assert_eq!(
            result_lines(&flags, 2),
            [
                "unresolved: w commit d",
                "unresolved: z commit a",
                "pending: 2",
                "RESULT: FLAGS 2",
            ]
        );
    }

    #[test]
    fn nightly_empty_run_preserves_first_snapshot_on_rerun() {
        let s = scratch("nightly");
        fs::create_dir(s.0.join("records")).unwrap();
        let mut n = parse_nightly(&os(&["--budget", "0", "--older-than", "0"])).unwrap();
        assert_eq!(n.budget, Some(Duration::ZERO));
        assert_eq!(n.older_than, 0);
        n.root = s.0.clone();
        n.day = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
        n.archived_at = "2024-02-29T12:00:00Z".into();
        let log = n.root.join("logs/ledger-survival/2024-02-29");
        assert!(nightly(&n).unwrap().ends_with("RESULT: OK\n"));
        assert_eq!(
            fs::read_to_string(log.join("audit.txt")).unwrap(),
            "RESULT: OK\n"
        );
        let prev = log.join("prev.db");
        assert!(!prev.exists());
        let first = fs::read(crate::store::ledger_db(&n.root)).unwrap();
        nightly(&n).unwrap();
        assert_eq!(fs::read(&prev).unwrap(), first);
        db(
            &crate::store::ledger_db(&n.root),
            "CREATE TABLE marker (id INTEGER)",
        );
        nightly(&n).unwrap();
        assert_eq!(fs::read(prev).unwrap(), first);
    }

    #[test]
    fn nightly_expands_only_immediate_worktrees_and_rejects_overflow() {
        let s = scratch("worktrees");
        fs::create_dir_all(s.0.join("child/nested/.git")).unwrap();
        fs::write(s.0.join("child/.git"), "gitdir: metadata").unwrap();
        let mut args = os(&["--repo", "first", "--repos-under"]);
        args.push(s.0.clone().into_os_string());
        assert_eq!(
            parse_nightly(&args).unwrap().repos,
            [PathBuf::from("first"), s.0.join("child")]
        );
        for (flag, value) in [
            ("--budget", "18446744073709551616"),
            ("--older-than", "9223372036854775808"),
        ] {
            assert_eq!(
                cli(&os(&["nightly", flag, value])),
                (format!("{NIGHTLY}\n"), 2)
            );
        }
    }

    #[test]
    fn cli_writes_comparison_and_reports_output_errors() {
        let s = scratch("comparison");
        let new = crate::store::ledger_db(&s.0);
        let prev = s.0.join("prev.db");
        let out = s.0.join("report");
        for path in [&new, &prev] {
            db(path, SCHEMA);
        }
        db(
            &prev,
            "INSERT INTO survival VALUES ('abc','2026-01-01',0,NULL)",
        );
        db(
            &new,
            "INSERT INTO survival VALUES ('abc','2026-01-01',0,9), ('abc','2026-01-08',7,4)",
        );
        let mut args = os(&[
            "audit",
            "--root",
            s.0.to_str().unwrap(),
            "--prev",
            prev.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ]);
        let expected = "rise: abc check 2026-01-01 alive None -> 9\ndrop: abc day 0 -> 7 alive 9 -> 4\nRESULT: FLAGS 2\n";
        assert_eq!(cli(&args), (expected.into(), 0));
        assert_eq!(fs::read_to_string(out).unwrap(), expected);
        args.pop();
        assert_eq!(cli(&args), (format!("{AUDIT}\n"), 2));
        args.push(s.0.clone().into_os_string());
        let (message, code) = cli(&args);
        assert_eq!(code, 1);
        assert!(message.starts_with(&format!("RESULT: ERROR {}:", s.0.display())));
    }
}
