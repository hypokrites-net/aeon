// SPDX-License-Identifier: BSD-3-Clause
//! Landing split and survival. `ledger survival` fills each
//! landing row's repo and test/code line split from git, then records how
//! many of the commit's lines are still alive (git blame -M -C -C, so moved
//! and copied lines count) at landing and 7, 30 and 90 days after. It is
//! incremental: a (commit, check date) already in `survival` is not redone,
//! and a check date after today waits for a later run.
//!
//! Only source paths are counted and blamed ([`is_source`]): logs, briefs,
//! ledgers, build output, binaries and files over [`MAX_BYTES`] are recorded
//! as `skipped` lines in the landing row. Commit ids are looked up in a
//! per-repo index (`repo_index`/`repo_commit`, one `git rev-list --all` per
//! repo, refreshed only when its HEAD moved). A time budget stops the run
//! cleanly, leaving the rest for the next night.

use chrono::{Duration, NaiveDate};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Days after landing at which survival is measured.
pub const CHECKS: [i64; 4] = [0, 7, 30, 90];

/// Path rule: a test line is any line in a file under a test directory
/// (`tests`, `test`, `__tests__`, `spec`, `fixtures`) or a file named
/// `test_*`, `*_test.*`, `*_spec.*`, `*.test.*` or `*.spec.*`.
pub fn is_test(path: &str) -> bool {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    let (name, dirs) = parts.split_last().unwrap_or((&"", &[]));
    if dirs
        .iter()
        .any(|d| matches!(*d, "tests" | "test" | "__tests__" | "spec" | "fixtures"))
    {
        return true;
    }
    let stem = name.split('.').next().unwrap_or("");
    name.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || name.contains(".test.")
        || name.contains(".spec.")
}

/// Files larger than this (bytes, at the commit or check) are not counted or blamed.
pub const MAX_BYTES: u64 = 1 << 20;

/// Path rule: false for logs/, brief/, ledger/, target/, node_modules/
/// (any level) and *.log, *.jsonl, *.db files; those are never blamed.
pub fn is_source(path: &str) -> bool {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    let (name, dirs) = parts.split_last().unwrap_or((&"", &[]));
    if dirs
        .iter()
        .any(|d| matches!(*d, "logs" | "brief" | "ledger" | "target" | "node_modules"))
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    !(lower.ends_with(".log") || lower.ends_with(".jsonl") || lower.ends_with(".db"))
}

/// Sizes of every blob in the tree at `rev` (one `git ls-tree -r -l`).
fn sizes(repo: &Path, rev: &str) -> Result<HashMap<String, u64>, String> {
    let out = git(repo, &["ls-tree", "-r", "-l", "-z", rev])?;
    Ok(parse_sizes(&out))
}

fn parse_sizes(out: &str) -> HashMap<String, u64> {
    out.split('\0')
        .filter_map(|e| {
            let (meta, path) = e.split_once('\t')?;
            let size = meta.split_whitespace().nth(3)?.parse().ok()?;
            Some((path.to_owned(), size))
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub struct Split {
    pub test_added: i64,
    pub code_added: i64,
    pub test_removed: i64,
    pub code_removed: i64,
    /// Lines added + removed in non-source, binary or oversized files.
    pub skipped: i64,
}

#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub struct Alive {
    pub test: i64,
    pub code: i64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub landings: usize,
    pub unresolved: usize,
    pub checks: usize,
    pub pending: usize,
    /// Repos whose commit index was (re)built this run.
    pub indexed: usize,
    /// Landings not reached before the time budget ran out.
    pub left: usize,
}

/// Run options: a time budget (None = no limit) and progress on stderr.
#[derive(Debug, Default, Clone, Copy)]
pub struct Options {
    pub budget: Option<std::time::Duration>,
    pub progress: bool,
}

/// The default `--budget` in seconds.
pub const DEFAULT_BUDGET_SECS: u64 = 1200;

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = crate::git::run(repo, args, crate::git::LONG).map_err(|e| format!("git: {e}"))?;
    // git grep returns 1 for an empty result. Other failures must not be
    // cached as a snapshot with zero surviving lines.
    if !out.status.success() && !(args.first() == Some(&"grep") && out.status.code() == Some(1)) {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The full id of `commit` in `repo`, if it is a commit there.
pub fn resolve(repo: &Path, commit: &str) -> Option<String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{commit}^{{commit}}"),
        ],
    )
    .ok()
    .map(|s| s.trim().to_owned())
    .filter(|s| !s.is_empty())
}

/// Lines added and removed by `commit` (against its first parent), split
/// into test and code by [`is_test`] on the new path; renames keep their lines.
pub fn split(repo: &Path, commit: &str) -> Result<Split, String> {
    let out = git(
        repo,
        &[
            "show",
            "--numstat",
            "-z",
            "-M",
            "--format=",
            "--first-parent",
            commit,
        ],
    )?;
    let mut s = Split::default();
    let mut big: Option<HashMap<String, u64>> = None;
    let mut fields = out
        .split('\0')
        .filter(|f| !f.is_empty())
        .map(|f| f.trim_start_matches('\n'));
    while let Some(head) = fields.next() {
        let mut cols = head.splitn(3, '\t');
        let (Some(a), Some(r), Some(path)) = (cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let path = if path.is_empty() {
            // A rename: old path, then new path.
            fields.next();
            fields.next().unwrap_or("")
        } else {
            path
        };
        if a == "-" || r == "-" || !is_source(path) {
            // Binary (numstat '-') or not a source path.
            s.skipped += a.parse::<i64>().unwrap_or(0) + r.parse::<i64>().unwrap_or(0);
            continue;
        }
        let (a, r): (i64, i64) = (a.parse().unwrap_or(0), r.parse().unwrap_or(0));
        if big.is_none() {
            big = Some(sizes(repo, commit)?);
        }
        let size = big.as_ref().and_then(|m| m.get(path)).copied().unwrap_or(0);
        if size > MAX_BYTES {
            s.skipped += a + r;
            continue;
        }
        if is_test(path) {
            s.test_added += a;
            s.test_removed += r;
        } else {
            s.code_added += a;
            s.code_removed += r;
        }
    }
    Ok(s)
}

type Attribution = HashMap<String, Alive>;

#[derive(Default)]
struct BlameCache {
    snapshots: HashMap<(PathBuf, String), Attribution>,
}

impl BlameCache {
    /// Lines of the tree at `rev` that git blame (-M -C -C) attributes to
    /// `commit`.
    fn count(
        &mut self,
        repo: &Path,
        commit: &str,
        rev: &str,
        mut command: impl FnMut(&Path, &[&str]) -> Result<String, String>,
    ) -> Result<Alive, String> {
        let key = (repo.to_owned(), rev.to_owned());
        if let Some(counts) = self.snapshots.get(&key) {
            return Ok(counts.get(commit).copied().unwrap_or_default());
        }
        // At landing, unchanged paths can only be attributed to ancestors.
        // Disable rename detection so every destination is included.
        let changed = if rev == commit {
            Some(
                command(
                    repo,
                    &[
                        "diff-tree",
                        "--root",
                        "-m",
                        "--no-commit-id",
                        "--no-renames",
                        "--name-only",
                        "-r",
                        "-z",
                        rev,
                    ],
                )?
                .split_terminator('\0')
                .map(String::from)
                .collect::<std::collections::HashSet<_>>(),
            )
        } else {
            None
        };
        let mut counts = Attribution::new();
        let prefix = format!("{rev}:");
        let files = parse_sizes(&command(repo, &["ls-tree", "-r", "-l", "-z", rev])?);
        let text = command(repo, &["grep", "-I", "-z", "--name-only", "-e", "", rev])?;
        for file in text
            .split_terminator('\0')
            .filter_map(|f| f.strip_prefix(&prefix))
        {
            if !is_source(file)
                || files.get(file).is_none_or(|size| *size > MAX_BYTES)
                || changed.as_ref().is_some_and(|paths| !paths.contains(file))
            {
                continue;
            }
            let blame = command(
                repo,
                &["blame", "-M", "-C", "-C", "--incremental", rev, "--", file],
            )?;
            let test = is_test(file);
            // Incremental headers give the origin and number of lines per group.
            for line in blame.lines() {
                let mut fields = line.split_ascii_whitespace();
                let Some(id) = fields.next() else { continue };
                if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let Some(n) = fields.nth(2).and_then(|s| s.parse::<i64>().ok()) else {
                    continue;
                };
                let a = counts.entry(id.to_owned()).or_default();
                if test {
                    a.test += n;
                } else {
                    a.code += n;
                }
            }
        }
        let result = counts.get(commit).copied().unwrap_or_default();
        // Only full snapshots can answer queries for other landings.
        if changed.is_none() {
            self.snapshots.insert(key, counts);
        }
        Ok(result)
    }
}

/// The commit date (UTC) of `commit`.
pub fn commit_date(repo: &Path, commit: &str) -> Result<NaiveDate, String> {
    let secs: i64 = git(repo, &["show", "-s", "--format=%ct", commit])?
        .trim()
        .parse()
        .map_err(|e| format!("{commit}: date {e}"))?;
    day(secs)
}

fn day(secs: i64) -> Result<NaiveDate, String> {
    i32::try_from(secs.div_euclid(86_400) + 719_163)
        .ok()
        .and_then(NaiveDate::from_num_days_from_ce_opt)
        .ok_or_else(|| format!("date out of range: {secs}"))
}

/// The newest commit on HEAD committed on or before `date`, if any.
fn head_at(repo: &Path, date: NaiveDate) -> Result<Option<String>, String> {
    let before = format!("--before={date}T23:59:59Z");
    let out = git(repo, &["rev-list", "-1", "--first-parent", &before, "HEAD"])?;
    Ok(Some(out.trim().to_owned()).filter(|s| !s.is_empty()))
}

pub fn ensure_columns(conn: &Connection) -> rusqlite::Result<()> {
    let have: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('survival')")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for col in ["days", "test_alive", "code_alive"] {
        if !have.iter().any(|h| h == col) {
            conn.execute_batch(&format!("ALTER TABLE survival ADD COLUMN {col} INTEGER"))?;
        }
    }
    let landing: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('landing')")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if !landing.is_empty() && !landing.iter().any(|h| h == "skipped") {
        conn.execute_batch("ALTER TABLE landing ADD COLUMN skipped INTEGER")?;
    }
    // Fresh (uncached) input tokens of a run; records.db files built
    // before it lack the column and fall back to tokens_in until rebuilt.
    let run: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('run')")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if !run.is_empty() && !run.iter().any(|h| h == "tokens_fresh_in") {
        conn.execute_batch("ALTER TABLE run ADD COLUMN tokens_fresh_in INTEGER")?;
    }
    // Run records' finish reason, provider request id and prompt
    // class/tier/template; NULL for rows built before them.
    for col in [
        "finish_reason",
        "request_id",
        "prompt_class",
        "tier",
        "template_version",
    ] {
        if !run.is_empty() && !run.iter().any(|h| h == col) {
            conn.execute_batch(&format!("ALTER TABLE run ADD COLUMN {col} TEXT"))?;
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS repo_index (repo TEXT PRIMARY KEY, head TEXT);
         CREATE TABLE IF NOT EXISTS repo_commit (commit_id TEXT, repo TEXT, PRIMARY KEY (commit_id, repo));
         CREATE TABLE IF NOT EXISTS survival_attempt (commit_id TEXT PRIMARY KEY, run_id TEXT, tried TEXT);",
    )?;
    Ok(())
}

/// Bring the commit index of `repo` up to date: one `git rev-list --all`
/// when its HEAD differs from the stored one. True when it was rebuilt.
pub fn index_repo(conn: &Connection, repo: &Path) -> Result<bool, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let key = repo.to_string_lossy().into_owned();
    let head = git(repo, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let stored: Option<String> = conn
        .query_row(
            "SELECT head FROM repo_index WHERE repo = ?1",
            params![key],
            |r| r.get(0),
        )
        .ok();
    if stored.as_deref() == Some(head.as_str()) {
        return Ok(false);
    }
    let all = if head.is_empty() {
        String::new()
    } else {
        git(repo, &["rev-list", "--all"])?
    };
    conn.execute("DELETE FROM repo_commit WHERE repo = ?1", params![key])
        .map_err(e)?;
    {
        let mut ins = conn
            .prepare("INSERT OR IGNORE INTO repo_commit (commit_id, repo) VALUES (?1, ?2)")
            .map_err(e)?;
        for c in all.lines().map(str::trim).filter(|c| !c.is_empty()) {
            ins.execute(params![c, key]).map_err(e)?;
        }
    }
    conn.execute(
        "INSERT OR REPLACE INTO repo_index (repo, head) VALUES (?1, ?2)",
        params![key, head],
    )
    .map_err(e)?;
    Ok(true)
}

/// Fill landing splits and add the survival checks due by `today`.
/// Each landing is committed on its own, so a run stopped by the budget keeps
/// its work.
pub fn update_with(
    conn: &mut Connection,
    repos: &[PathBuf],
    today: NaiveDate,
    opts: Options,
) -> Result<Summary, String> {
    let started = Instant::now();
    let over = || opts.budget.is_some_and(|b| started.elapsed() >= b);
    update_until(conn, repos, today, opts.progress, over)
}

/// A landing without a usable repo path is looked up in the commit index of
/// `repos` (each indexed at most once per run, and only when its HEAD moved);
/// its repo is recorded so later runs skip the search. `over` says when the
/// time is up.
fn update_until(
    conn: &mut Connection,
    repos: &[PathBuf],
    today: NaiveDate,
    progress: bool,
    over: impl Fn() -> bool,
) -> Result<Summary, String> {
    let e = |e: rusqlite::Error| e.to_string();
    ensure_columns(conn).map_err(e)?;
    let landings: Vec<(String, Option<String>, String, bool)> = conn
        .prepare("SELECT run_id, repo, commit_id, test_lines IS NOT NULL FROM landing WHERE commit_id IS NOT NULL ORDER BY repo, run_id")
        .map_err(e)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    let mut sum = Summary::default();
    let mut blame = BlameCache::default();
    let (mut indexed, mut cut) = (false, false);
    let mut last_repo: Option<PathBuf> = None;
    let total = landings.len();
    for (i, (run, repo, commit, has_split)) in landings.into_iter().enumerate() {
        if over() {
            sum.left = total - i;
            break;
        }
        let direct = repo
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .and_then(|p| resolve(&p, &commit).map(|c| (p, c)));
        let found = match direct {
            Some(f) => Some(f),
            None => {
                if !indexed {
                    for r in repos {
                        cut = over();
                        if cut {
                            break;
                        }
                        if progress {
                            eprintln!("survival: index {}", r.display());
                        }
                        if index_repo(conn, r)? {
                            sum.indexed += 1;
                        }
                    }
                    indexed = true;
                }
                lookup(conn, repos, repo.as_deref(), &commit)?
            }
        };
        if found.is_none() && cut {
            // It may be in a repo that was not indexed any more.
            sum.left = total - i;
            break;
        }
        sum.landings += 1;
        let Some((path, full)) = found else {
            // Attempted and failed: the audit flags it; a landing never
            // reached has no row here and is only counted as pending.
            conn.execute(
                "INSERT OR REPLACE INTO survival_attempt (commit_id, run_id, tried) VALUES (?1, ?2, ?3)",
                params![commit, run, today.to_string()],
            )
            .map_err(e)?;
            sum.unresolved += 1;
            continue;
        };
        conn.execute(
            "DELETE FROM survival_attempt WHERE commit_id IN (?1, ?2)",
            params![commit, full],
        )
        .map_err(e)?;
        if progress && last_repo.as_ref() != Some(&path) {
            eprintln!("survival: repo {}", path.display());
            last_repo = Some(path.clone());
        }
        let tx = conn.transaction().map_err(e)?;
        if !(has_split && repo.as_deref() == Some(&*path.to_string_lossy())) {
            let sp = split(&path, &full)?;
            tx.execute(
                "UPDATE landing SET repo = ?2, commit_id = ?3, lines_added = ?4, lines_removed = ?5,
                 test_lines = ?6, code_lines = ?7, skipped = ?8 WHERE run_id = ?1",
                params![
                    run,
                    path.to_string_lossy(),
                    full,
                    sp.test_added + sp.code_added,
                    sp.test_removed + sp.code_removed,
                    sp.test_added,
                    sp.code_added,
                    sp.skipped
                ],
            )
            .map_err(e)?;
        }
        let landed = commit_date(&path, &full)?;
        let mut stopped = false;
        for days in CHECKS {
            let date = landed + Duration::days(days);
            if date > today {
                sum.pending += 1;
                continue;
            }
            let check = date.to_string();
            let done: bool = tx
                .query_row(
                    "SELECT COUNT(*) > 0 FROM survival WHERE commit_id = ?1 AND check_date = ?2",
                    params![full, check],
                    |r| r.get(0),
                )
                .map_err(e)?;
            if done {
                continue;
            }
            if over() {
                sum.pending += 1;
                stopped = true;
                continue;
            }
            let rev = if days == 0 {
                Some(full.clone())
            } else {
                head_at(&path, date)?
            };
            let a = match rev {
                Some(rev) => blame.count(&path, &full, &rev, git)?,
                None => Alive::default(),
            };
            tx.execute(
                "INSERT INTO survival (commit_id, check_date, lines_alive, days, test_alive, code_alive)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![full, check, a.test + a.code, days, a.test, a.code],
            )
            .map_err(e)?;
            sum.checks += 1;
        }
        tx.commit().map_err(e)?;
        if stopped {
            sum.left = total - i;
            break;
        }
    }
    Ok(sum)
}

/// The (repo, full id) of `commit` from the index of `repos`; with a repo
/// name hint, a repo whose path ends in it is preferred.
fn lookup(
    conn: &Connection,
    repos: &[PathBuf],
    hint: Option<&str>,
    commit: &str,
) -> Result<Option<(PathBuf, String)>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let c = commit.trim().to_ascii_lowercase();
    if c.len() < 4 || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let hits: Vec<(String, String)> = conn
        .prepare("SELECT repo, commit_id FROM repo_commit WHERE commit_id >= ?1 AND commit_id < ?2")
        .map_err(e)?
        .query_map(params![c, format!("{c}g")], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    let known: Vec<String> = repos
        .iter()
        .map(|r| r.to_string_lossy().into_owned())
        .collect();
    let hits: Vec<(String, String)> = hits
        .into_iter()
        .filter(|(r, _)| known.contains(r))
        .collect();
    let pick = hint
        .and_then(|h| {
            let h = h.trim_end_matches(['/', '\\']);
            hits.iter().find(|(r, _)| {
                Path::new(r)
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy() == h)
                    || Path::new(r).ends_with(h)
            })
        })
        .or_else(|| {
            // Repo order decides among several hits.
            known.iter().find_map(|k| hits.iter().find(|(r, _)| r == k))
        });
    Ok(pick.map(|(r, c)| (PathBuf::from(r), c.clone())))
}

/// Open ROOT/records.db and run [`update`] for today (UTC).
pub fn run(root: &Path, repos: &[PathBuf], opts: Options) -> Result<Summary, String> {
    let db = crate::store::ledger_db(root);
    if !db.is_file() {
        return Err(format!(
            "{}: missing; run aeon ledger build first",
            db.display()
        ));
    }
    let mut conn = Connection::open(&db).map_err(|e| format!("{}: {e}", db.display()))?;
    update_with(&mut conn, repos, crate::clock::today(), opts)
        .map_err(|e| format!("{}: {e}", db.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_rules_cover_names_and_directories() {
        for path in [
            "tests/a.rs",
            "src\\fixtures\\a",
            "test_api.rs",
            "api_test.rs",
            "a.spec.js",
            "a_spec.rs",
        ] {
            assert!(is_test(path), "{path}");
        }
        for path in ["", "src/testing.rs", "contest/a.rs", "test.rs", "a.test"] {
            assert!(!is_test(path), "{path}");
        }
        for path in ["", "src/main.rs", "logs.rs", "src/logs.txt"] {
            assert!(is_source(path), "{path}");
        }
        for path in [
            "logs/a",
            "src\\target\\x",
            "brief/a",
            "ledger/a",
            "node_modules/a",
            "a.LOG",
            "a.jsonl",
            "a.DB",
        ] {
            assert!(!is_source(path), "{path}");
        }
    }

    #[test]
    fn sizes_and_dates_cover_malformed_and_boundary_values() {
        let sizes = parse_sizes(
            "100644 blob abc 0\tempty\0bad\x00100644 blob abc nope\tbad\x00100644 blob abc 1048576\tsp ace\x00100644 blob abc 1048577\tlarge\0",
        );
        assert_eq!(sizes.len(), 3);
        assert_eq!(sizes["empty"], 0);
        assert_eq!(sizes["sp ace"], MAX_BYTES);
        assert_eq!(sizes["large"], MAX_BYTES + 1);
        assert!(parse_sizes("").is_empty());
        assert_eq!(day(0).unwrap().to_string(), "1970-01-01");
        assert_eq!(day(-1).unwrap().to_string(), "1969-12-31");
        assert_eq!(day(86400).unwrap().to_string(), "1970-01-02");
        assert!(day(i64::MAX).is_err());
        assert!(day(i64::MIN).is_err());
    }

    #[test]
    fn schema_upgrade_and_empty_updates() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE survival (commit_id TEXT, check_date TEXT, lines_alive INTEGER); CREATE TABLE landing (run_id TEXT, repo TEXT, commit_id TEXT, test_lines INTEGER); CREATE TABLE run (id TEXT);").unwrap();
        ensure_columns(&conn).unwrap();
        ensure_columns(&conn).unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('run')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(columns.contains(&"tokens_fresh_in".to_string()));
        assert!(columns.contains(&"finish_reason".to_string()));
        let today = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        assert_eq!(
            update_with(&mut conn, &[], today, Options::default()).unwrap(),
            Summary::default()
        );
        conn.execute(
            "INSERT INTO landing (run_id, commit_id) VALUES ('run1', 'bad')",
            [],
        )
        .unwrap();
        let result = update_with(&mut conn, &[], today, Options::default()).unwrap();
        assert_eq!(result.landings, 1);
        assert_eq!(result.unresolved, 1);
        let tried: String = conn
            .query_row(
                "SELECT tried FROM survival_attempt WHERE run_id = 'run1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tried, "2024-01-01");
        let result = update_with(
            &mut conn,
            &[],
            today,
            Options {
                budget: Some(std::time::Duration::ZERO),
                progress: false,
            },
        )
        .unwrap();
        assert_eq!(result.left, 1);
        assert_eq!(result.landings, 0);
    }

    #[test]
    fn a_landing_is_not_unresolved_when_the_time_ends_before_its_repo_is_read() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::ledger::db::SCHEMA).unwrap();
        ensure_columns(&conn).unwrap();
        conn.execute(
            "INSERT INTO landing (run_id, commit_id) VALUES ('run1', 'abcd1234')",
            [],
        )
        .unwrap();
        let today = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        // There is time for the landing, and none for the index any more.
        let asked = std::cell::Cell::new(0);
        let over = || asked.replace(asked.get() + 1) > 0;
        let sum = update_until(&mut conn, &["repo".into()], today, false, over).unwrap();
        assert_eq!((sum.landings, sum.unresolved, sum.left), (0, 0, 1));
        let tried = conn
            .prepare("SELECT 1 FROM survival_attempt")
            .unwrap()
            .exists([]);
        assert!(!tried.unwrap());
    }

    #[test]
    fn lookup_validates_prefixes_and_respects_hints() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE repo_commit (commit_id TEXT, repo TEXT); INSERT INTO repo_commit VALUES ('abcd1234', 'first'), ('abcd9876', 'second'), ('abcd5555', 'other');").unwrap();
        let repos = vec![PathBuf::from("first"), PathBuf::from("second")];
        assert_eq!(
            lookup(&conn, &repos, None, " ABCD ").unwrap(),
            Some((PathBuf::from("first"), "abcd1234".into()))
        );
        assert_eq!(
            lookup(&conn, &repos, Some("second/"), "abcd").unwrap(),
            Some((PathBuf::from("second"), "abcd9876".into()))
        );
        for bad in ["", "abc", "xyz1", "abcd%", "ffff"] {
            assert_eq!(lookup(&conn, &repos, None, bad).unwrap(), None);
        }
    }

    #[test]
    fn landing_filters_paths_and_later_checks_share_one_blame_per_file() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let repo = Path::new("repo");
        let mut cache = BlameCache::default();
        let mut calls = Vec::new();
        let mut command = |_: &Path, args: &[&str]| {
            Ok(match args[0] {
                "diff-tree" => "a.rs\0".into(),
                "ls-tree" => "100644 blob id 10\ta.rs\x00100644 blob id 20\ttests/b.rs\0".into(),
                "grep" => format!("{0}:a.rs\0{0}:tests/b.rs\0", args.last().unwrap()),
                "blame" => {
                    assert!(args.contains(&"--incremental"));
                    calls.push(args.last().unwrap().to_string());
                    format!("{a} 1 1 3\nfilename a.rs\n{b} 1 4 2\nfilename b.rs\n")
                }
                _ => panic!("unexpected git command"),
            })
        };
        assert_eq!(
            cache.count(repo, &a, &a, &mut command).unwrap(),
            Alive { code: 3, test: 0 }
        );
        assert_eq!(
            cache.count(repo, &a, "later", &mut command).unwrap(),
            Alive { code: 3, test: 3 }
        );
        assert_eq!(
            cache.count(repo, &b, "later", &mut command).unwrap(),
            Alive { code: 2, test: 2 }
        );
        assert_eq!(calls, ["a.rs", "a.rs", "tests/b.rs"]);
    }
}
