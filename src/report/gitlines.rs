// SPDX-License-Identifier: BSD-3-Clause
//! The hourly report's git figures (A1-REPORTS, T601), ported from planning
//! tools/brief.py: commits and lines added/removed per agent over a window
//! (`last_window`: `commits_by_agent` + `lines_changed`, every ref, no merges,
//! Coded-By trailer, untagged = Claude), the Coded-By-only lines that feed
//! value (`coded_lines`), and the 14 days of Coded-By lines on main per
//! Pacific day (`daily_coded`) that give value's σ.
//!
//! T616 (brief.py T598): an untagged commit whose author email is not ours
//! ([`our_author`]: pcxmac-dev, noreply@anthropic.com, the agents'
//! @example.com placeholder) is upstream work in a fork and counts for nobody;
//! only source paths count (survival's T602 rules, [`counted_path`]: never
//! logs/, brief/, ledger/, target/, *.log, *.jsonl, *.db, nor a file over
//! 1 MB at the commit, [`crate::ledger::survival::MAX_BYTES`]).
//!
//! Local git only, never fetched; the invocation is src/ledger/survival.rs's
//! (no console window, no prompt, no pager). The records.db landing rows carry
//! landed commits only, while brief.py counts every ref and untagged commits,
//! so these figures read git itself.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::hourly::{agent_name, end_of_day};

type Time = DateTime<Utc>;

/// brief.py AGENT_NAMES: always listed, zero or not.
pub const AGENT_NAMES: &[&str] = &[
    "Claude",
    "Codex",
    "Grok",
    "Gemini-AG",
    "DeepSeek-OR",
    "GLM-OR",
    "Flint-OR",
    "Ember-OR",
];
const SKIP_DIRS: &[&str] = &[
    "vendor",
    "vendored",
    "third_party",
    "third-party",
    "thirdparty",
    "node_modules",
    "external",
    "extern",
];
const SKIP_FILES: &[&str] = &[
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Cargo.lock",
    "poetry.lock",
    "uv.lock",
    "Pipfile.lock",
    "composer.lock",
    "Gemfile.lock",
    "go.sum",
    "flake.lock",
    "bun.lockb",
];
const SOURCE_SKIP: &[&str] = &["logs/", "ledger/", "brief/", "target/"];

/// survival.rs's git invocation: stdout, or None when git fails.
fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["--no-pager", "-c", "core.quotepath=off"])
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The repos whose landed lines are counted: the git trees recorded in the
/// state dir's history.json (`{"git": {"trees": [...]}}`), sorted, each a
/// repo. No environment variable or source checkout is searched.
pub fn line_repos(root: &Path) -> Vec<PathBuf> {
    let Ok(text) = crate::bounded::read_text(&root.join("history.json"), crate::bounded::STATE_MAX)
    else {
        return Vec::new();
    };
    let Ok(config) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = config["git"]["trees"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(PathBuf::from))
        .filter(|d| d.join(".git").exists())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// brief.py OUR_AUTHOR_RE (`pcxmac|noreply@anthropic\.com|@example\.com`, no case).
pub fn our_author(email: &str) -> bool {
    let e = email.to_lowercase();
    e.contains("pcxmac") || e.contains("noreply@anthropic.com") || e.contains("@example.com")
}

/// brief.py `coded_by` with the author: the last `Coded-By:` trailer's agent;
/// else None when the author is known and not ours; else `untagged`.
pub fn attributed(body: &str, author: Option<&str>, untagged: Option<&str>) -> Option<String> {
    match coded_by(body, None) {
        Some(a) => Some(a),
        None if author.is_some_and(|e| !our_author(e)) => None,
        None => untagged.map(str::to_string),
    }
}

/// brief.py `coded_by`: the last `Coded-By:` trailer's agent, else `untagged`.
pub fn coded_by(body: &str, untagged: Option<&str>) -> Option<String> {
    let last = body
        .split('\n')
        .rev()
        .filter_map(|l| {
            let head = l.get(..9)?;
            if !head.eq_ignore_ascii_case("coded-by:") {
                return None;
            }
            l[9..].split_whitespace().next()
        })
        .next();
    match last {
        Some(a) => Some(agent_name(a)),
        None => untagged.map(str::to_string),
    }
}

/// brief.py `new_path`: a rename counts its new side.
pub fn new_path(path: &str) -> String {
    let mut p = path.replace('\\', "/");
    if !p.contains("=>") {
        return p;
    }
    // re.sub(r'\{[^{}]*=> ([^{}]*)\}', r'\1', p)
    let mut out = String::new();
    let mut rest = p.as_str();
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let close = after.find(['{', '}']);
        match close {
            Some(c) if after.as_bytes()[c] == b'}' && after[..c].contains("=> ") => {
                let inner = &after[..c];
                let at = inner.rfind("=> ").unwrap();
                out.push_str(&rest[..open]);
                out.push_str(&inner[at + 3..]);
                rest = &after[c + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    p = out.rsplit(" => ").next().unwrap_or("").replace("//", "/");
    p
}

/// brief.py `counted_path` (T598, survival's T602 rules): a source path,
/// never logs/, brief/, ledger/, target/, vendored dirs, lock files, *.log,
/// *.jsonl or *.db, in any repo.
pub fn counted_path(path: &str) -> bool {
    let p = new_path(path);
    if SOURCE_SKIP.iter().any(|s| p.starts_with(s)) {
        return false;
    }
    let low = p.to_lowercase();
    let parts: Vec<&str> = low.split('/').collect();
    let (last, dirs) = parts.split_last().unwrap();
    if dirs.iter().any(|d| SKIP_DIRS.contains(d))
        || SKIP_FILES.iter().any(|f| f.to_lowercase() == *last)
    {
        return false;
    }
    ![".lock", ".log", ".jsonl", ".db"]
        .iter()
        .any(|x| last.ends_with(x))
}

/// The head line's format: sha, optional ` %ct`, then 0x02 and the author email.
const AUTHOR: &str = "%x02%ae";

/// Splits a numstat head line `sha[ stamp]\x02email` into (sha, stamp, email).
fn head_fields(line: &str) -> (&str, &str, Option<&str>) {
    let (id, email) = match line.split_once('\x02') {
        Some((a, b)) => (a, Some(b.trim())),
        None => (line, None),
    };
    let id = id.trim();
    let (sha, stamp) = id.split_once(' ').unwrap_or((id, ""));
    (sha, stamp, email)
}

/// Sizes in bytes of `sha:path` (else `sha^:path`, a deletion) for each
/// (sha, path), by one `git cat-file --batch-check`; None when unknown.
fn blob_sizes(repo: &Path, files: &[(String, String)]) -> Vec<Option<u64>> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    if files.is_empty() {
        return Vec::new();
    }
    let mut input = String::new();
    for (sha, path) in files {
        input += &format!("{sha}:{path}\n{sha}^:{path}\n");
    }
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let child = cmd
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["--no-pager", "cat-file", "--batch-check"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return vec![None; files.len()];
    };
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let mut out = String::new();
    let _ = child.stdout.take().unwrap().read_to_string(&mut out);
    let _ = writer.join();
    let _ = child.wait();
    let sizes: Vec<Option<u64>> = out
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            (f.len() == 3 && f[1] == "blob")
                .then(|| f[2].parse().ok())
                .flatten()
        })
        .collect();
    (0..files.len())
        .map(|i| {
            let a = sizes.get(2 * i).copied().flatten();
            let b = sizes.get(2 * i + 1).copied().flatten();
            if a.is_some() { a } else { b }
        })
        .collect()
}

fn digits(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
}

/// One counted file of one commit: (stamp, agent, added, removed).
type FileRow = (String, Option<String>, u64, u64);

/// brief.py `numstat_files` over `git log --format=%x00%H[ %ct]%x02%ae%n%B%x01
/// --numstat`, without files over 1 MB at the commit (sizes read from `repo`).
fn numstat_files(
    repo: &Path,
    out: &str,
    seen: &mut HashSet<String>,
    tagged_only: bool,
) -> Vec<FileRow> {
    let mut rows = Vec::new();
    let mut files = Vec::new();
    for chunk in out.split('\0').skip(1) {
        let (head, stat) = chunk.split_once('\x01').unwrap_or((chunk, ""));
        let (first, body) = head.split_once('\n').unwrap_or((head, ""));
        let (sha, stamp, email) = head_fields(first);
        if sha.is_empty() || !seen.insert(sha.to_string()) {
            continue;
        }
        let agent = attributed(body, email, if tagged_only { None } else { Some("Claude") });
        for line in stat.lines() {
            let f: Vec<&str> = line.splitn(3, '\t').collect();
            if f.len() != 3 || !digits(f[0], 18) || !digits(f[1], 18) {
                continue;
            }
            if counted_path(f[2]) {
                files.push((sha.to_string(), new_path(f[2])));
                rows.push((
                    stamp.to_string(),
                    agent.clone(),
                    f[0].parse().unwrap(),
                    f[1].parse().unwrap(),
                ));
            }
        }
    }
    let max = crate::ledger::survival::MAX_BYTES;
    blob_sizes(repo, &files)
        .into_iter()
        .zip(rows)
        .filter(|(size, _)| size.is_none_or(|b| b <= max))
        .map(|(_, r)| r)
        .collect()
}

/// brief.py `commits_by_agent`: {agent: commits} in [since, until), every
/// ref, no merges, each sha once; None = an upstream commit (nobody's).
pub fn commits_by_agent(
    repo: &Path,
    since: &str,
    until: &str,
    seen: &mut HashSet<String>,
) -> BTreeMap<Option<String>, u64> {
    let (s, u) = (format!("--since={since}"), format!("--until={until}"));
    let args = [
        "log",
        "--all",
        "--no-merges",
        &s,
        &u,
        &format!("--format=%x00%H{AUTHOR}%n%B%x01"),
    ];
    let mut res = BTreeMap::new();
    let Some(out) = git(repo, &args) else {
        return res;
    };
    for chunk in out.split('\0').skip(1) {
        let head = chunk.split_once('\x01').map_or(chunk, |x| x.0);
        let (first, body) = head.split_once('\n').unwrap_or((head, ""));
        let (sha, _, email) = head_fields(first);
        if sha.is_empty() || !seen.insert(sha.to_string()) {
            continue;
        }
        // brief.py counts a commit of nobody's under None: in commits and by_repo, no agent.
        let a = attributed(body, email, Some("Claude"));
        *res.entry(a).or_default() += 1;
    }
    res
}

/// brief.py `lines_changed`: {agent: [added, removed]}.
pub fn lines_changed(
    repo: &Path,
    since: &str,
    until: &str,
    seen: &mut HashSet<String>,
    tagged_only: bool,
) -> BTreeMap<String, [u64; 2]> {
    let (s, u) = (format!("--since={since}"), format!("--until={until}"));
    let args = [
        "log",
        "--all",
        "--no-merges",
        &s,
        &u,
        "--numstat",
        &format!("--format=%x00%H{AUTHOR}%n%B%x01"),
    ];
    let mut res: BTreeMap<String, [u64; 2]> = BTreeMap::new();
    let Some(out) = git(repo, &args) else {
        return res;
    };
    for (_, agent, a, d) in numstat_files(repo, &out, seen, tagged_only) {
        if let Some(agent) = agent {
            let t = res.entry(agent).or_default();
            t[0] += a;
            t[1] += d;
        }
    }
    res
}

fn iso(t: Time) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// brief.py `last_window`'s git half for since <= t < until: commits,
/// by_repo, added, removed, git_agents {agent: [commits, added, removed]}
/// and coded_lines {agent: Coded-By lines added + removed}.
pub fn window(_root: &Path, repos: &[PathBuf], since: Time, until: Time) -> Value {
    let (s, u) = (iso(since), iso(until));
    let mut by_repo: BTreeMap<String, u64> = BTreeMap::new();
    let mut by_agent: BTreeMap<String, [u64; 3]> = BTreeMap::new();
    let mut coded: BTreeMap<String, u64> = BTreeMap::new();
    let (mut cseen, mut seen, mut tseen) = (HashSet::new(), HashSet::new(), HashSet::new());
    let (mut add, mut rem) = (0, 0);
    for r in repos {
        let base = r
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for (agent, n) in commits_by_agent(r, &s, &u, &mut cseen) {
            *by_repo.entry(base.clone()).or_default() += n;
            if let Some(agent) = agent {
                by_agent.entry(agent).or_default()[0] += n;
            }
        }
        for (agent, [a, d]) in lines_changed(r, &s, &u, &mut seen, false) {
            add += a;
            rem += d;
            let row = by_agent.entry(agent).or_default();
            row[1] += a;
            row[2] += d;
        }
        for (agent, [a, d]) in lines_changed(r, &s, &u, &mut tseen, true) {
            *coded.entry(agent).or_default() += a + d;
        }
    }
    for name in AGENT_NAMES {
        by_agent.entry(name.to_string()).or_default();
    }
    json!({"commits": by_repo.values().sum::<u64>(), "by_repo": by_repo, "added": add,
           "removed": rem, "git_agents": by_agent, "coded_lines": coded})
}

/// brief.py `daily_coded`: {(Pacific day, agent): Coded-By lines added +
/// removed on main} for the `days` days ending with `date`.
pub fn daily_coded(
    date: NaiveDate,
    repos: &[PathBuf],
    days: i64,
) -> BTreeMap<(NaiveDate, String), u64> {
    let start = end_of_day(date - Duration::days(days));
    let stop = end_of_day(date);
    let (s, u) = (
        format!("--since=@{}", start.timestamp()),
        format!("--until=@{}", stop.timestamp()),
    );
    let args = [
        "log",
        "--glob=refs/heads/mai[n]",
        "--no-merges",
        &s,
        &u,
        "--numstat",
        &format!("--format=%x00%H %ct{AUTHOR}%n%B%x01"),
    ];
    let mut out = BTreeMap::new();
    let mut seen = HashSet::new();
    for repo in repos {
        let Some(text) = git(repo, &args) else {
            continue;
        };
        for (stamp, agent, a, d) in numstat_files(repo, &text, &mut seen, true) {
            let Some(agent) = agent else { continue };
            if !digits(&stamp, 12) {
                continue;
            }
            let Some(t) = DateTime::from_timestamp(stamp.parse().unwrap(), 0) else {
                continue;
            };
            *out.entry((crate::brief::pacific(t), agent)).or_default() += a + d;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, NaiveDate};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn agent_names_lists_the_known_agents() {
        for name in [
            "Claude",
            "Codex",
            "Grok",
            "Gemini-AG",
            "DeepSeek-OR",
            "GLM-OR",
            "Flint-OR",
            "Ember-OR",
        ] {
            assert!(AGENT_NAMES.contains(&name), "missing {name}");
        }
        assert_eq!(AGENT_NAMES.len(), 8);
    }

    #[test]
    fn our_author_matches_our_addresses_case_insensitively() {
        assert!(our_author("pcxmac-dev@example.com"));
        assert!(our_author("PCXMAC@EXAMPLE.COM"));
        assert!(our_author("noreply@anthropic.com"));
        assert!(our_author("Noreply@Anthropic.com"));
        assert!(our_author("someone@example.com"));
        assert!(our_author("SOMEONE@EXAMPLE.COM"));
        assert!(our_author("pcxmac"));
        assert!(!our_author("upstream@github.com"));
        assert!(!our_author(""));
    }

    #[test]
    fn coded_by_reads_the_last_trailer() {
        let got = coded_by("subject\n\nCoded-By: Codex\n", None).unwrap();
        assert!(got.eq_ignore_ascii_case("codex"), "got {got}");

        let got = coded_by("subject\n\nCoded-By: Codex\nCoded-By: Grok\n", None).unwrap();
        assert!(got.eq_ignore_ascii_case("grok"), "got {got}");

        let got = coded_by("subject\n\ncoded-by: claude\n", None).unwrap();
        assert!(got.eq_ignore_ascii_case("claude"), "got {got}");

        let got = coded_by("Coded-By: Gemini-AG", None).unwrap();
        assert!(got.eq_ignore_ascii_case("gemini-ag"), "got {got}");
    }

    #[test]
    fn coded_by_falls_back_to_untagged() {
        assert_eq!(
            coded_by("no trailer here", Some("Claude")),
            Some("Claude".to_string())
        );
        assert_eq!(coded_by("", Some("Claude")), Some("Claude".to_string()));
        assert_eq!(coded_by("no trailer here", None), None);
        // A trailer with no value is skipped, not treated as a name.
        assert_eq!(
            coded_by("Coded-By:\n", Some("Claude")),
            Some("Claude".to_string())
        );
        // A line shorter than the prefix is ignored.
        assert_eq!(
            coded_by("Coded-By\n", Some("Claude")),
            Some("Claude".to_string())
        );
    }

    #[test]
    fn attributed_prefers_the_trailer_then_checks_the_author() {
        let got = attributed(
            "Coded-By: Codex",
            Some("upstream@github.com"),
            Some("Claude"),
        )
        .unwrap();
        assert!(got.eq_ignore_ascii_case("codex"), "got {got}");

        // No trailer, upstream author: nobody's commit.
        assert_eq!(
            attributed("no trailer", Some("upstream@github.com"), Some("Claude")),
            None
        );

        // No trailer, our author: untagged.
        assert_eq!(
            attributed("no trailer", Some("pcxmac@example.com"), Some("Claude")),
            Some("Claude".to_string())
        );

        // No trailer, no author: untagged.
        assert_eq!(
            attributed("no trailer", None, Some("Claude")),
            Some("Claude".to_string())
        );

        // No trailer, no author, no untagged: None.
        assert_eq!(attributed("no trailer", None, None), None);
    }

    #[test]
    fn new_path_keeps_plain_paths_and_normalizes_separators() {
        assert_eq!(new_path("src/foo.rs"), "src/foo.rs");
        assert_eq!(new_path("src\\foo.rs"), "src/foo.rs");
        assert_eq!(new_path("a//b"), "a//b");
    }

    #[test]
    fn new_path_takes_the_new_side_of_a_rename() {
        assert_eq!(new_path("src/{old => new}/foo.rs"), "src/new/foo.rs");
        assert_eq!(new_path("old => new"), "new");
        assert_eq!(new_path("src/{a => b}/c/{d => e}/f.rs"), "src/b/c/e/f.rs");
        assert_eq!(new_path("src/{old => }/foo.rs"), "src/foo.rs");
        assert_eq!(new_path("src/{ => new}/foo.rs"), "src/new/foo.rs");
        assert_eq!(new_path("a{b => c}d{e => f}"), "acdf");
    }

    #[test]
    fn counted_path_accepts_source_and_rejects_noise() {
        assert!(counted_path("src/foo.rs"));
        assert!(counted_path("src\\foo.rs"));
        assert!(counted_path("foo.rs"));
        assert!(counted_path("src/foo.RS"));

        assert!(!counted_path("logs/foo.txt"));
        assert!(!counted_path("ledger/x.jsonl"));
        assert!(!counted_path("brief/x.md"));
        assert!(!counted_path("target/debug/x"));
        assert!(!counted_path("vendor/foo.rs"));
        assert!(!counted_path("src/vendor/foo.rs"));
        assert!(!counted_path("Cargo.lock"));
        assert!(!counted_path("src/Cargo.lock"));
        assert!(!counted_path("foo.log"));
        assert!(!counted_path("foo.jsonl"));
        assert!(!counted_path("foo.db"));
        assert!(!counted_path("foo.lock"));
        assert!(!counted_path("src/foo.LOG"));
    }

    #[test]
    fn line_repos_without_git_is_empty() {
        let dir =
            std::env::temp_dir().join(format!("gitlines-test-{}-no-such-dir", std::process::id()));
        assert!(line_repos(&dir).is_empty());
    }

    #[test]
    fn head_fields_splits_sha_stamp_and_email() {
        assert_eq!(
            head_fields("abc123\x02foo@bar.com"),
            ("abc123", "", Some("foo@bar.com"))
        );
        assert_eq!(
            head_fields("abc123 12345\x02foo@bar.com"),
            ("abc123", "12345", Some("foo@bar.com"))
        );
        assert_eq!(head_fields("abc123"), ("abc123", "", None));
        assert_eq!(head_fields("abc123 12345"), ("abc123", "12345", None));
        assert_eq!(
            head_fields("  abc123  \x02  foo@bar.com  "),
            ("abc123", "", Some("foo@bar.com"))
        );
    }

    #[test]
    fn digits_accepts_only_short_digit_strings() {
        assert!(digits("0", 1));
        assert!(digits("12345", 5));
        assert!(!digits("", 5));
        assert!(!digits("123456", 5));
        assert!(!digits("12a", 5));
        assert!(!digits("-1", 5));
        assert!(!digits(" 1", 5));
    }

    #[test]
    fn iso_formats_utc_with_an_offset() {
        let t = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        assert_eq!(iso(t), "2023-11-14T22:13:20+00:00");
    }

    #[test]
    fn window_with_no_repos_reports_zeros() {
        let since = DateTime::from_timestamp(0, 0).unwrap();
        let until = DateTime::from_timestamp(3600, 0).unwrap();
        let v = window(Path::new("."), &[], since, until);
        assert_eq!(v["commits"], json!(0));
        assert_eq!(v["added"], json!(0));
        assert_eq!(v["removed"], json!(0));
        assert_eq!(v["by_repo"], json!({}));
        assert_eq!(v["coded_lines"], json!({}));
        for name in AGENT_NAMES {
            assert_eq!(v["git_agents"][*name], json!([0, 0, 0]));
        }
    }

    #[test]
    fn daily_coded_with_no_repos_is_empty() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        assert!(daily_coded(date, &[], 14).is_empty());
    }
}
