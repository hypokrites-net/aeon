// SPDX-License-Identifier: BSD-3-Clause
//! The runs that landed, failed, were lost or are left out, and how many of
//! each there were on one day. A day is one of UTC.

use super::run::{LOST, Run};
use super::{VERSION, read_only};
use crate::report::hourly::parse_time;
use crate::strike::Strikes;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;

type Time = DateTime<Utc>;

/// What a run counts as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Landed,
    /// Decided so; or, while nobody decided anything, ended with an error.
    Failed,
    /// Closed as lost: how it ended is not known.
    Lost,
    /// Ended, but not the model's fault or struck: in none of the others.
    LeftOut,
}

impl Outcome {
    /// Its word in the first line of the screen.
    pub fn word(self) -> &'static str {
        match self {
            Self::Landed => "landed",
            Self::Failed => "failed",
            Self::Lost => "lost",
            Self::LeftOut => "left out",
        }
    }
}

/// What the tables or the events say of the end of one run.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Fact {
    pub id: String,
    pub task: Option<String>,
    pub agent: Option<String>,
    pub end: Option<Time>,
    pub seconds: Option<f64>,
    pub exit: Option<i64>,
    pub landed: bool,
    pub landed_at: Option<Time>,
    pub commit: Option<String>,
    pub added: Option<i64>,
    pub removed: Option<i64>,
    /// What was decided about it, and when.
    pub decided: Option<String>,
    pub decided_at: Option<Time>,
    /// The word for how it ended, where there is one, such as [`LOST`].
    pub how: Option<String>,
}

impl Fact {
    /// What it counts as while `strikes` say which runs are left out, if
    /// anything. The first line, its windows and the list of what ended all
    /// ask this, so that they never differ.
    pub fn outcome(&self, strikes: &Strikes) -> Option<Outcome> {
        if strikes.has(&self.id) {
            return Some(Outcome::LeftOut);
        }
        if self.landed {
            return Some(Outcome::Landed);
        }
        if let Some(word) = &self.decided {
            return matches!(word.as_str(), "failed" | "dropped").then_some(Outcome::Failed);
        }
        let told = strikes.feedback.runs.get(&self.id).unwrap_or(&Value::Null);
        let failed = match (self.how.as_deref(), told["cause"].as_str()) {
            (Some(LOST), _) | (_, Some(LOST)) => return Some(Outcome::Lost),
            // A person or the connection ended it.
            (Some("canceled" | "interrupted"), _) | (_, Some("stopped" | "interrupted")) => false,
            _ if told["pass"].is_boolean() => told["pass"] == false,
            (_, None | Some("ok" | "no change" | "unknown")) => self.exit.is_some_and(|n| n != 0),
            _ => true,
        };
        failed.then_some(Outcome::Failed)
    }

    /// When it became that.
    fn time(&self, what: Outcome) -> Option<Time> {
        match what {
            Outcome::Landed => self.landed_at,
            Outcome::Failed => self.decided_at.or(self.end),
            Outcome::Lost | Outcome::LeftOut => self.end,
        }
    }
}

/// Those of every run, whoever leaves it out.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Facts {
    /// By their IDs.
    pub runs: Vec<Fact>,
    /// Something reported a landing, or a run, ever.
    pub landings: bool,
    pub any: bool,
}

/// A run, by its place in [`Facts::runs`], and when it became what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct At {
    pub run: usize,
    pub time: Option<Time>,
}

/// The runs of each outcome, the newest first. None where nothing ever
/// reported one.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Split {
    landed: Option<Vec<At>>,
    failed: Option<Vec<At>>,
    lost: Vec<At>,
    left_out: Vec<At>,
}

/// How many there were on one day; None when nothing ever reported a
/// landing, or a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Day {
    pub landed: Option<usize>,
    pub failed: Option<usize>,
    /// These two are shown only when there are any.
    pub lost: usize,
    pub left_out: usize,
}

impl Day {
    /// The counts in their order, each with what it counts.
    pub fn words(self) -> Vec<(Outcome, String)> {
        let n = |v: Option<usize>| v.map_or("not reported".into(), |n| n.to_string());
        let some = |n: usize| (n > 0).then(|| n.to_string());
        let all = [
            (Outcome::Landed, Some(n(self.landed))),
            (Outcome::Failed, Some(n(self.failed))),
            (Outcome::Lost, some(self.lost)),
            (Outcome::LeftOut, some(self.left_out)),
        ];
        let all = all.into_iter();
        all.filter_map(|(what, n)| Some((what, format!("{} {}", what.word(), n?))))
            .collect()
    }
}

/// Those from one date to another.
pub(crate) fn between(list: &[At], from: NaiveDate, to: NaiveDate) -> &[At] {
    let date = |at: &At| at.time.map(|t| t.date_naive());
    // One without a time stands at the end.
    let first = list.partition_point(|at| date(at) > Some(to));
    let last = list.partition_point(|at| date(at).is_some_and(|d| d >= from));
    &list[first.min(last)..last]
}

impl Split {
    pub fn of(&self, what: Outcome) -> Option<&[At]> {
        match what {
            Outcome::Landed => self.landed.as_deref(),
            Outcome::Failed => self.failed.as_deref(),
            Outcome::Lost => Some(&self.lost),
            Outcome::LeftOut => Some(&self.left_out),
        }
    }

    pub fn day(&self, now: Time) -> Day {
        let today = now.date_naive();
        let count = |what| Some(between(self.of(what)?, today, today).len());
        Day {
            landed: count(Outcome::Landed),
            failed: count(Outcome::Failed),
            lost: count(Outcome::Lost).unwrap_or(0),
            left_out: count(Outcome::LeftOut).unwrap_or(0),
        }
    }
}

impl Facts {
    /// What each run counts as while `strikes` say which are left out.
    pub fn split(&self, strikes: &Strikes) -> Split {
        let mut lists: [Vec<At>; 4] = Default::default();
        for (run, f) in self.runs.iter().enumerate() {
            if let Some(what) = f.outcome(strikes) {
                let time = f.time(what);
                lists[what as usize].push(At { run, time });
            }
        }
        for list in &mut lists {
            list.sort_by_key(|at| Reverse(at.time));
        }
        let [landed, failed, lost, left_out] = lists;
        Split {
            landed: self.landings.then_some(landed),
            failed: self.any.then_some(failed),
            lost,
            left_out,
        }
    }
}

/// The runs of ROOT's tables, or None when they cannot be read or were not
/// brought up to date yet.
pub(crate) fn facts(root: &Path) -> Option<Facts> {
    let read = || -> rusqlite::Result<Option<Facts>> {
        let conn = read_only(&crate::store::ledger_db(root))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != VERSION
            || conn.query_row("SELECT COUNT(*) FROM own_cursor", [], |r| {
                r.get::<_, i64>(0)
            })? == 0
        {
            return Ok(None);
        }
        let any = |table: &str| {
            conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |r| {
                r.get::<_, bool>(0)
            })
        };
        let mut st = conn.prepare(
            "SELECT i.run_id, d.task, d.agent, r.end, r.duration_s, r.exit,
                    l.run_id IS NOT NULL, l.ts, l.commit_id, l.lines_added, l.lines_removed,
                    CASE WHEN o.status NOT LIKE 'exit=%' THEN o.status END, o.decided,
                    r.finish_reason
             FROM (SELECT run_id FROM run UNION SELECT run_id FROM output
                   UNION SELECT run_id FROM landing) i
             LEFT JOIN run r USING (run_id) LEFT JOIN output o USING (run_id)
             LEFT JOIN landing l USING (run_id) LEFT JOIN dispatch d USING (run_id)",
        )?;
        let runs = st.query_map([], |r| {
            let time = |i: usize| -> rusqlite::Result<Option<Time>> {
                let text: Option<String> = r.get(i)?;
                Ok(text.as_deref().and_then(parse_time))
            };
            Ok(Fact {
                id: r.get(0)?,
                task: r.get(1)?,
                agent: r.get(2)?,
                end: time(3)?,
                seconds: r.get(4)?,
                exit: r.get(5)?,
                landed: r.get(6)?,
                landed_at: time(7)?,
                commit: r.get(8)?,
                added: r.get(9)?,
                removed: r.get(10)?,
                decided: r.get(11)?,
                decided_at: time(12)?,
                how: r.get(13)?,
            })
        })?;
        let mut runs = runs.collect::<rusqlite::Result<Vec<_>>>()?;
        runs.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Some(Facts {
            runs,
            landings: any("landing")?,
            any: any("run")?,
        }))
    };
    read().ok().flatten()
}

/// The same from events alone.
pub(crate) fn facts_of(runs: &BTreeMap<String, Run>) -> Facts {
    let fact = |(id, r): (&String, &Run)| {
        let end = r.end();
        let landing = r.landing();
        let decided = r.outcome();
        Fact {
            id: id.clone(),
            task: r.task.clone(),
            agent: r.agent.clone(),
            end: end.and_then(|a| parse_time(a.end.as_deref()?)),
            seconds: r.seconds(),
            exit: end.and_then(|a| a.exit),
            landed: landing.is_some(),
            landed_at: landing.as_ref().and_then(|s| parse_time(s.when())),
            added: landing.as_ref().and_then(|s| s.added),
            removed: landing.as_ref().and_then(|s| s.removed),
            commit: landing.and_then(|s| s.commit),
            decided: decided.map(|(word, _)| word.to_owned()),
            decided_at: decided.and_then(|(_, at)| parse_time(at)),
            how: end.and_then(|a| a.state.clone()),
        }
    };
    Facts {
        landings: runs.values().any(|r| r.landing().is_some()),
        any: runs.values().any(|r| !r.attempts.is_empty()),
        runs: runs.iter().map(fact).collect(),
    }
}
