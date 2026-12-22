// SPDX-License-Identifier: BSD-3-Clause
//! Refresh with all active, allowed worktree roots. A missing tree ends its
//! baseline. Polling also catches edits with no observed write event.
mod local;
mod parse;
use crate::Lifetime;
pub use local::LocalGit;
use parse::{Commit, history, live, status};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    Status,
    Diff,
    EmptyTree,
    Branch,
    Main(u64),
}

/// Return canonical common Git directory for an allowed canonical tree.
/// Reject unsafe repositories before querying. Supply bounded, offline,
/// read-only results in LocalGit's porcelain v2 / -z formats.
pub trait Git {
    fn common(&self, tree: &Path) -> io::Result<PathBuf>;
    fn read(&self, tree: &Path, query: Query) -> io::Result<Vec<u8>>;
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

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Dirt {
    pub lines: Lines,
    pub untracked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Includes default Claude credit and the last trailer on conflict.
    pub by_agent: BTreeMap<String, Lines>,
    /// Subsets of by_agent, never additional work.
    pub defaulted: BTreeSet<String>,
    pub defaulted_lines: Lines,
    pub conflicting: BTreeSet<String>,
}

impl Counts {
    /// Scan each allowed common directory once, with the same attribution
    /// and planning exclusions as the live accounting frame.
    pub fn daily(
        git: &impl Git,
        trees: &BTreeSet<PathBuf>,
        planning: Option<&Path>,
        first: chrono::NaiveDate,
        last: chrono::NaiveDate,
    ) -> io::Result<BTreeMap<chrono::NaiveDate, Self>> {
        Self::daily_by(git, trees, planning, first, last, |t| t.date_naive())
    }

    pub(crate) fn daily_by(
        git: &impl Git,
        trees: &BTreeSet<PathBuf>,
        planning: Option<&Path>,
        first: chrono::NaiveDate,
        last: chrono::NaiveDate,
        date: impl Fn(chrono::DateTime<chrono::Utc>) -> chrono::NaiveDate,
    ) -> io::Result<BTreeMap<chrono::NaiveDate, Self>> {
        let mut days: BTreeMap<_, Self> = first
            .iter_days()
            .take_while(|d| *d <= last)
            .map(|d| (d, Self::default()))
            .collect();
        let start = first
            .and_time(chrono::NaiveTime::MIN)
            .and_utc()
            .timestamp()
            .max(0) as u64;
        let mut seen = BTreeSet::new();
        for tree in trees {
            let common = git.common(tree)?;
            if seen.insert(common.clone()) {
                for c in history(
                    &git.read(tree, Query::Main(start))?,
                    Some(common.as_path()) == planning,
                )? {
                    if let Some(time) = chrono::DateTime::from_timestamp_secs(c.time as i64)
                        && let Some(counts) = days.get_mut(&date(time))
                    {
                        counts.record(&c);
                    }
                }
            }
        }
        Ok(days)
    }

    /// T185 includes exactly these four rows. Preserve other trailer names
    /// in by_agent for inspection without folding them into Claude.
    pub fn brief_rows(&self) -> [(&'static str, Lines); 4] {
        ["Claude", "Codex", "Grok", "Gemini-AG"]
            .map(|name| (name, self.by_agent.get(name).copied().unwrap_or_default()))
    }

    fn record(&mut self, c: &Commit) {
        self.by_agent
            .entry(c.agent.clone())
            .or_default()
            .include(c.lines);
        if c.defaulted {
            self.defaulted.insert(c.id.clone());
            self.defaulted_lines.include(c.lines);
        }
        if c.conflict {
            self.conflicting.insert(c.id.clone());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writer {
    Unknown,
    Single(Lifetime),
    Shared,
}

#[derive(Clone, Debug)]
pub struct Work {
    pub common: PathBuf,
    pub branch: String,
    pub head: Option<String>,
    pub initial: Dirt,
    pub current: Dirt,
    pub writer: Writer,
    pub committed: Counts,
}

#[derive(Clone, Default, Debug)]
pub struct Landed {
    pub day: Counts,
    pub week: Counts,
}

/// Unix seconds at local midnight, seven days ago, yesterday and today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub week: u64,
    pub day: u64,
    pub stop: u64,
}

#[derive(Default, Debug)]
pub struct Frame {
    pub trees: BTreeMap<PathBuf, Work>,
    pub landed: BTreeMap<PathBuf, Landed>,
    /// Coverage gaps must not be interpreted as zero work.
    pub skipped: BTreeSet<PathBuf>,
}

#[derive(Default)]
pub struct Accounting {
    trees: BTreeMap<PathBuf, (Duration, Work)>,
    failed: BTreeMap<PathBuf, Duration>,
    mains: BTreeMap<PathBuf, (Duration, Window, Option<Landed>)>,
}

fn fresh(now: Duration, then: Duration) -> bool {
    fresh_for(now, then, Duration::from_secs(5))
}

/// A zero `limit` never counts as fresh: the age of a read is never below zero.
fn fresh_for(now: Duration, then: Duration, limit: Duration) -> bool {
    now.checked_sub(then).is_some_and(|age| age < limit)
}

impl Accounting {
    /// Keys are distinct canonical worktree roots. Writers are process-tree
    /// lifetimes, so two writers from the same agent still share the snapshot.
    /// Planning is identified by canonical common Git directory.
    pub fn refresh(
        &mut self,
        git: &dyn Git,
        active: &BTreeMap<PathBuf, BTreeSet<Lifetime>>,
        planning: Option<&Path>,
        now: Duration,
        window: Window,
    ) -> Frame {
        self.refresh_with_cache(git, active, planning, now, window, Duration::from_secs(5))
    }

    /// `main_cache` is how long a per-repository Main read stays fresh.
    /// A zero window never counts as fresh.
    pub fn refresh_with_cache(
        &mut self,
        git: &dyn Git,
        active: &BTreeMap<PathBuf, BTreeSet<Lifetime>>,
        planning: Option<&Path>,
        now: Duration,
        window: Window,
        main_cache: Duration,
    ) -> Frame {
        self.trees.retain(|p, _| active.contains_key(p));
        self.failed
            .retain(|p, then| active.contains_key(p) && fresh(now, *then));
        let mut frame = Frame::default();
        let mut repos = BTreeSet::new();
        for (tree, writers) in active {
            if self.failed.contains_key(tree) {
                frame.skipped.insert(tree.clone());
                continue;
            }
            let previous = self.trees.get(tree);
            if !previous.is_some_and(|(then, _)| fresh(now, *then)) {
                let Ok(work) = scan(git, tree, planning, previous.map(|(_, w)| w)) else {
                    self.failed.insert(tree.clone(), now);
                    frame.skipped.insert(tree.clone());
                    continue;
                };
                self.trees.insert(tree.clone(), (now, work));
            }
            let mut work = self.trees[tree].1.clone();
            work.writer = match writers.len() {
                0 => Writer::Unknown,
                1 => Writer::Single(*writers.first().unwrap()),
                _ => Writer::Shared,
            };
            let repo = &work.common;
            repos.insert(repo.clone());
            if !frame.landed.contains_key(repo) {
                if !self
                    .mains
                    .get(repo)
                    .is_some_and(|(then, w, _)| fresh_for(now, *then, main_cache) && *w == window)
                {
                    let result = git
                        .read(tree, Query::Main(window.week))
                        .and_then(|raw| history(&raw, Some(repo.as_path()) == planning));
                    let landed = result.ok().map(|commits| {
                        let mut landed = Landed::default();
                        for c in commits {
                            if (window.week..window.stop).contains(&c.time) {
                                landed.week.record(&c);
                                if c.time >= window.day {
                                    landed.day.record(&c);
                                }
                            }
                        }
                        landed
                    });
                    self.mains.insert(repo.clone(), (now, window, landed));
                }
                if let Some((_, _, Some(landed))) = self.mains.get(repo) {
                    frame.landed.insert(repo.clone(), landed.clone());
                } else {
                    frame.skipped.insert(tree.clone());
                }
            }
            frame.trees.insert(tree.clone(), work);
        }
        self.mains.retain(|repo, _| repos.contains(repo));
        frame
    }
}

fn scan(
    git: &dyn Git,
    tree: &Path,
    planning: Option<&Path>,
    previous: Option<&Work>,
) -> io::Result<Work> {
    let common = git.common(tree)?;
    let planning = Some(common.as_path()) == planning;
    let read = |q| git.read(tree, q);
    let (branch, head, untracked) = status(&read(Query::Status)?)?;
    let diff = if head.is_some() {
        Query::Diff
    } else {
        Query::EmptyTree
    };
    let current = Dirt {
        lines: live(&read(diff)?, planning)?,
        untracked,
    };
    let mut committed = Counts::default();
    if head.is_some() && branch != "main" {
        for c in history(&read(Query::Branch)?, planning)? {
            committed.record(&c);
        }
    }
    if status(&read(Query::Status)?)? != (branch.clone(), head.clone(), untracked) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let initial = previous
        .filter(|w| w.common == common && w.head == head && w.branch == branch)
        .map_or(current, |w| w.initial);
    Ok(Work {
        common,
        branch,
        head,
        initial,
        current,
        writer: Writer::Unknown,
        committed,
    })
}

#[cfg(test)]
mod fresh_tests {
    use super::*;

    #[test]
    fn fresh_for_age_zero_with_five_second_limit_is_fresh() {
        let now = Duration::from_secs(10);
        let then = Duration::from_secs(10);
        assert!(fresh_for(now, then, Duration::from_secs(5)));
    }

    #[test]
    fn fresh_for_age_just_under_limit_is_fresh() {
        let now = Duration::from_millis(14_999);
        let then = Duration::from_millis(10_000);
        assert!(fresh_for(now, then, Duration::from_secs(5)));
    }

    #[test]
    fn fresh_for_age_equal_limit_is_not_fresh() {
        let now = Duration::from_millis(15_000);
        let then = Duration::from_millis(10_000);
        assert!(!fresh_for(now, then, Duration::from_secs(5)));
    }

    #[test]
    fn fresh_for_negative_age_is_not_fresh() {
        let now = Duration::from_secs(10);
        let then = Duration::from_secs(11);
        assert!(!fresh_for(now, then, Duration::from_secs(5)));
    }

    #[test]
    fn fresh_for_zero_limit_is_not_fresh() {
        let now = Duration::from_secs(10);
        let then = Duration::from_secs(10);
        assert!(!fresh_for(now, then, Duration::from_secs(0)));
    }

    #[test]
    fn fresh_uses_five_second_limit() {
        let now = Duration::from_secs(10);
        assert!(fresh(now, Duration::from_secs(6)));
        assert!(!fresh(now, Duration::from_secs(4)));
    }
}
