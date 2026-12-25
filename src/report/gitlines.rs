// SPDX-License-Identifier: BSD-3-Clause
//! The hourly report's git figures: commits and lines per agent over a
//! window on every branch, and per day the lines with a `Coded-By:` trailer
//! that landed. Merges do not count, a commit counts once however many
//! repositories have it, and only source files ([`counted_path`]) of at most
//! [`MAX_BYTES`] do. Whose a commit is says [`crate::git::credit`].
//!
//! Local git only, never fetched. The landings in records.db would not do:
//! they know nothing of work that has not landed.

use chrono::{DateTime, Duration, NaiveDate};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use super::records::Time;
use crate::clock::end_of_day;
use crate::git::{Authors, credit};
use crate::ledger::survival::MAX_BYTES;

/// What git prints, or None when it fails.
fn git(repo: &Path, args: &[&str]) -> Option<String> {
    crate::git::text(repo, args, crate::git::LONG)
}

/// The `git` section of ROOT/history.json; null without one.
pub fn config(root: &Path) -> Value {
    crate::bounded::read_text(&root.join("history.json"), crate::bounded::STATE_MAX)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map_or(Value::Null, |mut config| config["git"].take())
}

/// The repositories whose lines count: the `trees` of [`config`] that are
/// there. No environment variable or source checkout is searched.
pub fn line_repos(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = config(root)["trees"]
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

/// The new side of a path that git shows as a rename, with forward slashes.
pub fn new_path(path: &str) -> String {
    let mut p = path.replace('\\', "/");
    if !p.contains("=>") {
        return p;
    }
    // `a/{old => new}/b` is `a/new/b`.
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

/// Whether a file counts: what `aeon history` counts, without data files.
pub fn counted_path(path: &str) -> bool {
    let path = new_path(path);
    let data = |end| path.to_lowercase().ends_with(end);
    crate::git::source(&path) && !data(".jsonl") && !data(".db")
}

/// Sizes in bytes of `sha:path` (else `sha^:path`, a deletion) for each
/// (sha, path), by one `git cat-file --batch-check`; None when unknown.
fn blob_sizes(repo: &Path, files: &[(String, String)]) -> Vec<Option<u64>> {
    if files.is_empty() {
        return Vec::new();
    }
    let mut input = String::new();
    for (sha, path) in files {
        input += &format!("{sha}:{path}\n{sha}^:{path}\n");
    }
    let args = ["cat-file", "--batch-check"];
    let out = crate::git::ask(repo, &args, input, crate::git::LONG);
    let out = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let out = out.unwrap_or_default();
    let sizes: Vec<Option<u64>> = out
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            (f.len() == 3 && f[1] == "blob")
                .then(|| f[2].parse().ok())
                .flatten()
        })
        .collect();
    let size = |i: usize| sizes.get(i).copied().flatten();
    (0..files.len())
        .map(|i| size(2 * i).or(size(2 * i + 1)))
        .collect()
}

/// One commit and its counted lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub repo: String,
    pub at: i64,
    /// None: nobody's.
    pub agent: Option<String>,
    /// Its message names the agent.
    pub tagged: bool,
    pub added: u64,
    pub removed: u64,
}

impl Commit {
    /// The agent its message names and the lines, when there are any.
    fn coded(&self) -> Option<(&str, u64)> {
        let lines = self.added + self.removed;
        let agent = self.agent.as_deref()?;
        (self.tagged && lines > 0).then_some((agent, lines))
    }
}

/// Which commits [`commits`] reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scope {
    Everywhere,
    /// On the branch that work lands on.
    Landed,
}

/// The commits of `repos` committed from `since` to `until`, both included.
pub fn commits(
    repos: &[PathBuf],
    scope: Scope,
    authors: &Authors,
    since: Time,
    until: Time,
) -> Vec<Commit> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for repo in repos {
        let refs = match scope {
            Scope::Everywhere => Some("--all".into()),
            Scope::Landed => crate::git::base_branch(|args| git(repo, args)),
        };
        let log = refs.and_then(|refs| {
            let (since, until) = (since.timestamp(), until.timestamp());
            git(
                repo,
                &[
                    "log",
                    &refs,
                    "--no-merges",
                    &format!("--since=@{since}"),
                    &format!("--until=@{until}"),
                    "--numstat",
                    "--format=%x00%H %ct %ae%n%B%x01",
                    "--",
                ],
            )
        });
        let name = repo.file_name().unwrap_or_default().to_string_lossy();
        let (found, files) = parse(&log.unwrap_or_default(), &name, authors, &mut seen);
        let first = out.len();
        out.extend(found);
        let paths: Vec<_> = files.iter().map(|f| f.blob.clone()).collect();
        for (file, size) in files.iter().zip(blob_sizes(repo, &paths)) {
            if size.is_none_or(|bytes| bytes <= MAX_BYTES) {
                let commit = &mut out[first + file.commit];
                commit.added += file.added;
                commit.removed += file.removed;
            }
        }
    }
    out
}

/// A changed file that counts by its name: the commit it is of, by its place.
struct File {
    commit: usize,
    blob: (String, String),
    added: u64,
    removed: u64,
}

/// The commits of a log that are not in `seen`, still without lines.
fn parse(
    log: &str,
    repo: &str,
    authors: &Authors,
    seen: &mut HashSet<String>,
) -> (Vec<Commit>, Vec<File>) {
    let (mut commits, mut files) = (Vec::new(), Vec::new());
    for chunk in log.split('\0').skip(1) {
        let (head, stat) = chunk.split_once('\x01').unwrap_or((chunk, ""));
        let (first, body) = head.split_once('\n').unwrap_or((head, ""));
        let mut words = first.splitn(3, ' ');
        let (Some(sha), Some(Ok(at))) = (words.next(), words.next().map(str::parse)) else {
            continue;
        };
        if !seen.insert(sha.to_owned()) {
            continue;
        }
        let (agent, tagged) = credit(body, words.next().unwrap_or(""), authors);
        for line in stat.lines() {
            // A binary file has `-` for its lines.
            let mut row = line.splitn(3, '\t');
            let mut lines = || row.next()?.parse().ok();
            if let (Some(added), Some(removed)) = (lines(), lines())
                && let Some(path) = row.next().filter(|p| counted_path(p))
            {
                files.push(File {
                    commit: commits.len(),
                    blob: (sha.to_owned(), new_path(path)),
                    added,
                    removed,
                });
            }
        }
        commits.push(Commit {
            repo: repo.to_owned(),
            at,
            agent,
            tagged,
            added: 0,
            removed: 0,
        });
    }
    (commits, files)
}

/// What was committed from `since` to `until`: commits, by_repo, added,
/// removed, git_agents {agent: [commits, added, removed]}, coded_lines
/// {agent: lines added and removed with a trailer} and, for the commits of
/// nobody, which are in no other figure but the number of commits, untagged.
pub fn window(commits: &[Commit], since: Time, until: Time) -> Value {
    let mut by_repo: BTreeMap<&str, u64> = BTreeMap::new();
    let mut by_agent: BTreeMap<&str, [u64; 3]> = BTreeMap::new();
    let mut coded: BTreeMap<&str, u64> = BTreeMap::new();
    let mut untagged = [0; 3];
    for c in commits {
        if !(since.timestamp()..=until.timestamp()).contains(&c.at) {
            continue;
        }
        *by_repo.entry(&c.repo).or_default() += 1;
        let row = match &c.agent {
            Some(agent) => by_agent.entry(agent).or_default(),
            None => &mut untagged,
        };
        for (sum, n) in row.iter_mut().zip([1, c.added, c.removed]) {
            *sum += n;
        }
        if let Some((agent, lines)) = c.coded() {
            *coded.entry(agent).or_default() += lines;
        }
    }
    let sum = |i: usize| by_agent.values().map(|row| row[i]).sum::<u64>();
    json!({"commits": by_repo.values().sum::<u64>(), "by_repo": by_repo, "added": sum(1),
           "removed": sum(2), "git_agents": by_agent, "coded_lines": coded, "untagged": untagged})
}

/// Per day and agent the lines added and removed with a trailer, of
/// the `days` days to `last`, that landed.
pub fn landed_by_day(
    repos: &[PathBuf],
    last: NaiveDate,
    days: i64,
) -> BTreeMap<(NaiveDate, String), u64> {
    let since = end_of_day(last - Duration::days(days));
    let landed = commits(
        repos,
        Scope::Landed,
        &Authors::new(),
        since,
        end_of_day(last),
    );
    let mut out = BTreeMap::new();
    for c in &landed {
        if let (Some((agent, lines)), Some(at)) = (c.coded(), DateTime::from_timestamp(c.at, 0)) {
            let day = at.date_naive();
            *out.entry((day, agent.to_owned())).or_default() += lines;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A log of three commits: one with a trailer, one of a listed author and
    /// one of somebody else.
    fn log() -> String {
        let commit = |id: &str, at: i64, email: &str, message: &str, files: &str| {
            format!("\0{id} {at} {email}\n{message}\n\x01\n{files}\n")
        };
        commit(
            "a",
            100,
            "far@example.org",
            "one\n\nCoded-By: codex",
            "3\t1\tsrc/{old => new}/x.rs\n-\t-\tlogo.png\n9\t9\tCargo.lock",
        ) + &commit("b", 200, "Me@example.com", "two", "5\t0\ty.rs")
            + &commit("c", 300, "far@example.org", "three", "7\t0\tz.rs")
    }

    #[test]
    fn a_log_gives_whose_commits_and_which_files() {
        let authors = Authors::from([("me@example.com".into(), "Claude".into())]);
        let mut seen = HashSet::from(["c".to_owned()]);
        let (commits, files) = parse(&log(), "repo", &authors, &mut seen);
        let whose: Vec<_> = commits
            .iter()
            .map(|c| (c.at, c.agent.as_deref(), c.tagged))
            .collect();
        assert_eq!(
            whose,
            [(100, Some("Codex"), true), (200, Some("Claude"), false)]
        );
        let files: Vec<_> = files
            .iter()
            .map(|f| (f.commit, f.blob.1.as_str(), f.added, f.removed))
            .collect();
        assert_eq!(files, [(0, "src/new/x.rs", 3, 1), (1, "y.rs", 5, 0)]);
        // Without a list only a trailer says whose a commit is.
        let (commits, _) = parse(&log(), "repo", &Authors::new(), &mut HashSet::new());
        let whose: Vec<_> = commits.iter().map(|c| c.agent.as_deref()).collect();
        assert_eq!(whose, [Some("Codex"), None, None]);
    }

    #[test]
    fn a_window_has_its_commits_and_leaves_nobodys_lines_out() {
        let time = |t| DateTime::from_timestamp(t, 0).unwrap();
        let commit = |at, agent: Option<&str>, tagged, added| Commit {
            repo: "repo".into(),
            at,
            agent: agent.map(str::to_owned),
            tagged,
            added,
            removed: 1,
        };
        let commits = [
            commit(99, Some("Codex"), true, 50),
            commit(100, Some("Codex"), true, 3),
            commit(150, Some("Claude"), false, 5),
            commit(200, None, false, 7),
            commit(201, Some("Codex"), true, 50),
        ];
        let w = window(&commits, time(100), time(200));
        assert_eq!(w["commits"], 3);
        assert_eq!(w["by_repo"], json!({"repo": 3}));
        assert_eq!((&w["added"], &w["removed"]), (&json!(8), &json!(2)));
        let agents = json!({"Claude": [1, 5, 1], "Codex": [1, 3, 1]});
        assert_eq!(w["git_agents"], agents);
        assert_eq!(w["coded_lines"], json!({"Codex": 4}));
        assert_eq!(w["untagged"], json!([1, 7, 1]));
        assert_eq!(window(&[], time(0), time(9))["git_agents"], json!({}));
    }

    #[test]
    fn history_json_names_the_repositories_and_the_authors() {
        let root = crate::scratch::test_dir("gitlines");
        assert!(line_repos(&root).is_empty() && config(&root).is_null());
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        let trees = [root.join("repo"), root.join("repo"), root.join("gone")];
        let git = json!({"trees": trees, "authors": {"Me@Example.com": "grok cli"}});
        let text = json!({ "git": git }).to_string();
        std::fs::write(root.join("history.json"), text).unwrap();
        assert_eq!(line_repos(&root), [root.join("repo")]);
        let authors = crate::git::authors(&config(&root));
        assert_eq!(authors["me@example.com"], "Grok");
    }
}
