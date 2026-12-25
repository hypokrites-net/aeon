// SPDX-License-Identifier: BSD-3-Clause
//! Whose the commits on a repository's main branch are, and their lines.
mod local;
mod parse;
use crate::names::agent_name;
use crate::quiet;
use chrono::{DateTime, NaiveDate, Utc};
pub use local::LocalGit;
use parse::history;
pub(crate) use parse::source;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};

/// How long git may take over the history of a large repository.
pub(crate) const LONG: Duration = Duration::from_secs(600);
/// How long over one question that somebody waits for.
pub(crate) const SHORT: Duration = Duration::from_secs(60);

/// What git answers in `dir`. It opens no window, asks nobody for anything,
/// writes paths as they are and is ended after `limit`.
pub(crate) fn run(dir: &Path, args: &[&str], limit: Duration) -> io::Result<Output> {
    ask(dir, args, String::new(), limit)
}

/// The same for a command that reads `input`.
pub(crate) fn ask(dir: &Path, args: &[&str], input: String, limit: Duration) -> io::Result<Output> {
    let mut git = quiet::command("git");
    git.current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["--no-pager", "-c", "core.quotepath=off"])
        .args(args)
        .stderr(Stdio::piped());
    quiet::output(&mut git, input.into_bytes(), limit, u64::MAX)
}

/// What git prints, None when it fails.
pub(crate) fn text(dir: &Path, args: &[&str], limit: Duration) -> Option<String> {
    let out = run(dir, args, limit).ok()?;
    let text = || String::from_utf8_lossy(&out.stdout).into_owned();
    out.status.success().then(text)
}

/// The branch that work lands on: the one `origin/HEAD` names, else `main`,
/// else `master`; the local one where there is one. `git` gives the output of
/// one command, None when it fails.
pub(crate) fn base_branch(git: impl Fn(&[&str]) -> Option<String>) -> Option<String> {
    const ORIGIN: &str = "refs/remotes/origin/";
    let head = git(&["symbolic-ref", "--quiet", &format!("{ORIGIN}HEAD")]);
    let head = head.as_deref().map(str::trim);
    let named = head.and_then(|h| h.strip_prefix(ORIGIN));
    let local = |name| format!("refs/heads/{name}");
    let mut all: Vec<_> = named.into_iter().map(local).collect();
    all.extend(head.map(str::to_owned));
    all.extend(["main", "master"].map(local));
    all.into_iter()
        .find(|name| git(&["rev-parse", "--verify", "--quiet", name]).is_some())
}

/// Reads repositories that the caller allowed. Give the canonical common Git
/// directory of a tree, and refuse an unsafe repository before anything is
/// asked of it. Results are bounded, offline and in [`LocalGit`]'s format.
pub trait Git {
    fn common(&self, tree: &Path) -> io::Result<PathBuf>;
    /// The commits on the branch work lands on since this Unix time.
    fn landed(&self, tree: &Path, since: u64) -> io::Result<Vec<u8>>;
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Lines {
    pub added: u128,
    pub removed: u128,
    pub tests_added: u128,
}
impl Lines {
    fn include(&mut self, other: Self) {
        self.added += other.added;
        self.removed += other.removed;
        self.tests_added += other.tests_added;
    }
}

/// The agent that counts for a commit of an e-mail address that names none.
pub type Authors = BTreeMap<String, String>;

/// The `authors` of the `git` section of history.json.
pub fn authors(config: &Value) -> Authors {
    let listed = config["authors"].as_object().into_iter().flatten();
    listed
        .filter_map(|(email, agent)| Some((email.to_lowercase(), agent_name(agent.as_str()?))))
        .collect()
}

/// Whose a commit is and whether its message says so: the agent of the last
/// `Coded-By:` trailer, else the one listed for its author, else nobody's,
/// such as the work of others in a fork.
pub fn credit(message: &str, email: &str, authors: &Authors) -> (Option<String>, bool) {
    let trailer = message.lines().rev().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        let name = agent_name(value);
        let name = name.split_whitespace().next()?;
        key.eq_ignore_ascii_case("Coded-By")
            .then(|| agent_name(name))
    });
    let tagged = trailer.is_some();
    let listed = || authors.get(&email.trim().to_lowercase()).cloned();
    (trailer.or_else(listed), tagged)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub by_agent: BTreeMap<String, Lines>,
}

impl Counts {
    /// Per day from `first` to `last` the lines that landed in `trees`, each
    /// repository read once.
    pub fn daily_by(
        git: &impl Git,
        trees: &BTreeSet<PathBuf>,
        authors: &Authors,
        first: NaiveDate,
        last: NaiveDate,
        date: impl Fn(DateTime<Utc>) -> NaiveDate,
    ) -> io::Result<BTreeMap<NaiveDate, Self>> {
        let mut days: BTreeMap<_, Self> = first
            .iter_days()
            .take_while(|d| *d <= last)
            .map(|d| (d, Self::default()))
            .collect();
        let start = first.and_time(chrono::NaiveTime::MIN).and_utc();
        let start = start.timestamp().max(0) as u64;
        let mut seen = BTreeSet::new();
        for tree in trees {
            if !seen.insert(git.common(tree)?) {
                continue;
            }
            for c in history(&git.landed(tree, start)?, authors)? {
                if let Some(time) = DateTime::from_timestamp_secs(c.time as i64)
                    && let Some(counts) = days.get_mut(&date(time))
                    && let Some(agent) = c.agent
                {
                    counts.by_agent.entry(agent).or_default().include(c.lines);
                }
            }
        }
        Ok(days)
    }
}

#[cfg(test)]
mod base_tests {
    use super::*;

    #[test]
    fn git_is_ended_after_its_limit() {
        // Not in the checkout: Linux can't read one that Windows made.
        let here = &*crate::scratch::test_dir("git-limit");
        let said = text(here, &["--version"], LONG).unwrap();
        assert!(said.starts_with("git version"), "{said}");
        let late = run(here, &["--version"], Duration::ZERO).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        let hash = ask(here, &["hash-object", "--stdin"], "a\n".into(), LONG).unwrap();
        assert!(hash.stdout.starts_with(b"78981922613b2afb"));
    }

    /// A repository with these refs, whose origin has this HEAD.
    fn base(refs: &[&str], origin: Option<&str>) -> Option<String> {
        base_branch(|args| match args {
            ["symbolic-ref", ..] => origin.map(|o| format!("{o}\n")),
            [.., name] => refs.contains(name).then(String::new),
            [] => None,
        })
    }

    #[test]
    fn origin_says_where_work_lands_else_main_else_master() {
        let (main, master) = ("refs/heads/main", "refs/heads/master");
        let (dev, far) = ("refs/heads/develop", "refs/remotes/origin/develop");
        assert_eq!(base(&[main, master], None).unwrap(), main);
        assert_eq!(base(&[master], None).unwrap(), master);
        assert_eq!(base(&[main, dev, far], Some(far)).unwrap(), dev);
        assert_eq!(base(&[main, far], Some(far)).unwrap(), far);
        // Origin names a branch that is gone.
        assert_eq!(base(&[main], Some(far)).unwrap(), main);
        assert_eq!(base(&["refs/heads/x"], None), None);
    }
}
