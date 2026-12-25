// SPDX-License-Identifier: BSD-3-Clause
//! The newest valid plan reading per provider and window, whichever of the
//! two stores holds it: the event files `records/*.jsonl` (`aeon record`,
//! `aeon scan`) or the `quota` and `quota_dispatch` tables of `records.db`
//! (`aeon run`, `aeon quota`). Every balance and pace comes through here.
//!
//! Window names. Codex names its limits by position, `primary` and
//! `secondary`, and what they measure depends on the plan. The length is not
//! stored, but a window never resets later than its own length from now, so a
//! positional reading taken more than six hours before its reset cannot be of
//! the 5h window: it is `weekly`. One taken later is weekly when its reset is
//! that of a reading already known as weekly. Anything else keeps its name.
use super::{Ledger, Replay};
use crate::names::agent_name;
use crate::{history::amount, report::hourly::parse_time};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

type Time = DateTime<Utc>;

/// A provider's clock may run ahead of or behind this machine's.
const SLACK: Duration = Duration::minutes(10);
/// Longer than any reading of a 5h window is from its reset.
const SHORT: Duration = Duration::hours(6);
/// Two readings of one window can round its reset differently, in seconds.
const SAME_RESET: i64 = 60;

fn positional(window: &str) -> bool {
    matches!(window, "primary" | "secondary")
}

fn length(window: &str) -> Option<Duration> {
    match window {
        "5h" => Some(Duration::hours(5)),
        "weekly" => Some(Duration::weeks(1)),
        _ => None,
    }
}

fn text<'a>(event: &'a Value, key: &str) -> &'a str {
    event[key].as_str().unwrap_or("")
}

fn seen(event: &Value) -> Option<Time> {
    let at = |key| parse_time(event[key].as_str()?);
    at("observed_at").or_else(|| at("ts"))
}

fn used(event: &Value) -> Option<f64> {
    amount(&event["used_pct"]).filter(|p| *p <= 100.)
}

fn utc(raw: &str) -> Option<String> {
    Some(crate::clock::exact(parse_time(raw)?))
}

/// The readings and failed probes in `records.db`, as ledger probe events.
/// A row that is no reading is left out; a missing or damaged file has none.
fn stored(root: &Path) -> Vec<Value> {
    let open = || -> rusqlite::Result<Connection> {
        let conn = Connection::open_with_flags(
            crate::store::ledger_db(root),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        // A writer holds the file for milliseconds. Without the wait an older
        // reading of the other store would stand in for one frame.
        conn.busy_timeout(std::time::Duration::from_millis(250))?;
        Ok(conn)
    };
    let Ok(conn) = open() else {
        return Vec::new();
    };
    let rows = |sql: &str, event: fn(&rusqlite::Row) -> Option<Value>| -> Vec<Value> {
        let Ok(mut query) = conn.prepare(sql) else {
            return Vec::new();
        };
        query
            .query_map([], |r| Ok(event(r)))
            .map(|found| found.map_while(Result::ok).flatten().collect())
            .unwrap_or_default()
    };
    let mut events = rows(
        "SELECT agent, window, observed_at, used_pct, resets_at, source FROM quota
         ORDER BY observed_at",
        |r| {
            let [agent, window, raw] = [0, 1, 2].map(|i| r.get::<_, String>(i).ok());
            let (agent, window, raw) = (agent?, window?, raw?);
            let at = utc(&raw)?;
            let reset: Option<String> = r.get(4).ok()?;
            let event = json!({"event": "probe", "agent": agent, "window": window,
                "used_pct": r.get::<_, f64>(3).ok()?,
                "resets_at": reset.as_deref().and_then(utc),
                "source": r.get::<_, String>(5).unwrap_or_default(),
                "ts": at, "observed_at": at,
                "reading_id": format!("{agent}:{window}:{raw}")});
            used(&event).map(|_| event)
        },
    );
    events.extend(rows(
        "SELECT agent, window, observed_at, missing_reason FROM quota_dispatch
         WHERE missing_reason IS NOT NULL ORDER BY observed_at",
        |r| {
            let at = utc(&r.get::<_, String>(2).ok()?)?;
            Some(
                json!({"event": "probe", "agent": r.get::<_, String>(0).ok()?,
                "window": r.get::<_, String>(1).ok()?,
                "failed": r.get::<_, String>(3).ok()?, "ts": at, "observed_at": at}),
            )
        },
    ));
    events
}

/// Give every probe event its provider's current name and its window's name.
pub(crate) fn name_windows(events: &mut [&mut Value]) {
    // The resets known to be weekly, by agent and the name they came under.
    let mut weekly: BTreeMap<(String, String), BTreeSet<i64>> = BTreeMap::new();
    let reset = |e: &Value| parse_time(text(e, "resets_at"));
    for e in events.iter_mut() {
        let Some(name) = e["agent"].as_str() else {
            continue;
        };
        let name = agent_name(name);
        let window = text(e, "window").to_owned();
        if let (Some(at), Some(reset)) = (seen(e), reset(e)) {
            let left = reset - at;
            if window == "weekly"
                || positional(&window) && left > SHORT && left <= Duration::weeks(1) + SLACK
            {
                let known = weekly.entry((name.clone(), window)).or_default();
                known.insert(reset.timestamp());
            }
        }
        e["agent"] = json!(name);
    }
    // The position the weekly window last had. The other one failing, as it
    // does on a plan with one window, says nothing about this one.
    let mut last: BTreeMap<String, (Time, String)> = BTreeMap::new();
    for e in events.iter_mut() {
        let window = text(e, "window").to_owned();
        let (true, Some(at), Some(reset)) = (positional(&window), seen(e), reset(e)) else {
            continue;
        };
        let agent = text(e, "agent").to_owned();
        let near = reset.timestamp() - SAME_RESET..=reset.timestamp() + SAME_RESET;
        let same = [window.as_str(), "weekly"].into_iter().any(|name| {
            let known = weekly.get(&(agent.clone(), name.to_owned()));
            known.is_some_and(|k| k.range(near.clone()).next().is_some())
        });
        if same && !e["failed"].is_string() {
            e["window"] = json!("weekly");
            if last.get(&agent).is_none_or(|(prev, _)| at >= *prev) {
                last.insert(agent, (at, window));
            }
        }
    }
    for e in events.iter_mut().filter(|e| e["failed"].is_string()) {
        let position = last.get(text(e, "agent")).map(|(_, w)| w.as_str());
        if position == Some(text(e, "window")) {
            e["window"] = json!("weekly");
        }
    }
}

/// Add what `records.db` holds to the events read from `records/*.jsonl`, and
/// when a figure that did not change was read again. A reading both stores
/// hold is kept once, as the event files have it.
pub(crate) fn merge(records: &mut Vec<Value>, root: &Path) {
    let mut stored = stored(root);
    stored.extend(crate::store::readings::between(root, records));
    let mut probes: Vec<_> = records
        .iter_mut()
        .filter(|r| r["event"] == "probe")
        .chain(&mut stored)
        .collect();
    name_windows(&mut probes);
    let key = |e: &Value| {
        used(e)?;
        let at = seen(e)?.timestamp();
        Some((
            text(e, "agent").to_owned(),
            text(e, "window").to_owned(),
            at,
        ))
    };
    let have: HashSet<_> = records
        .iter()
        .filter(|r| r["event"] == "probe")
        .filter_map(key)
        .collect();
    stored.retain(|e| key(e).is_none_or(|k| !have.contains(&k)));
    records.append(&mut stored);
}

/// [`merge`] for a replayed ledger.
pub(crate) fn merge_ledger(ledger: &mut Ledger, root: &Path) {
    let good = std::mem::take(&mut ledger.probes).into_values();
    let failed = std::mem::take(&mut ledger.failed_probes).into_values();
    let mut events: Vec<_> = good.chain(failed).flatten().collect();
    merge(&mut events, root);
    let mut replay = Replay::default();
    for event in events {
        if let Value::Object(fields) = event {
            replay.accept(fields);
        }
    }
    let merged = replay.finish();
    ledger.probes = merged.probes;
    ledger.failed_probes = merged.failed_probes;
}

pub(crate) struct Good {
    pub at: Time,
    pub used_pct: f64,
    pub reset: Option<Time>,
    pub source: String,
    /// The key of the `quota` row, for a reading that has one.
    pub id: Option<String>,
}

/// What is known of one provider's window.
#[derive(Default)]
pub(crate) struct Newest {
    pub good: Option<Good>,
    /// A probe failed after the good reading.
    pub failed: Option<Time>,
    /// The window the good reading belongs to is over.
    pub ended: Option<Time>,
}

impl Newest {
    /// Since when nothing is known of the window: its good reading is of one
    /// that is over, or there is none. A failed probe hides no good reading.
    pub fn unknown_since(&self) -> Option<Time> {
        self.ended
            .or_else(|| self.failed.filter(|_| self.good.is_none()))
    }
}

/// The newest valid reading at `now` per provider and window. The newest
/// `observed_at` wins; a reading from after `now`, over 100%, or further from
/// its reset than its window is long is not valid.
pub(crate) fn newest(ledger: &Ledger, now: Time) -> BTreeMap<(String, String), Newest> {
    let name = |agent: &str| agent_name(agent);
    let mut out: BTreeMap<_, Newest> = BTreeMap::new();
    let mut resets: BTreeMap<_, BTreeSet<Time>> = BTreeMap::new();
    for (pool, events) in &ledger.probes {
        let key = (name(&pool.agent), pool.window.clone());
        let reset = pool.resets_at.as_deref().and_then(parse_time);
        resets.entry(key.clone()).or_default().extend(reset);
        let row = out.entry(key).or_default();
        for e in events {
            let (Some(at), Some(used_pct)) = (seen(e).filter(|t| *t <= now), used(e)) else {
                continue;
            };
            // Too far ahead for this window: the row names the wrong one.
            let outside = |t: Time| length(&pool.window).is_some_and(|len| t - at > len + SLACK);
            if reset.is_some_and(outside) || row.good.as_ref().is_some_and(|g| at < g.at) {
                continue;
            }
            row.good = Some(Good {
                at,
                used_pct,
                reset,
                source: text(e, "source").to_owned(),
                id: e["reading_id"].as_str().map(str::to_owned),
            });
        }
    }
    for ((agent, window), events) in &ledger.failed_probes {
        let row = out.entry((name(agent), window.clone())).or_default();
        let newest = events.iter().filter_map(seen).filter(|t| *t <= now).max();
        row.failed = row.failed.max(newest);
    }
    for (key, row) in &mut out {
        let Some(good) = &mut row.good else {
            continue;
        };
        let len = length(&key.1);
        // A reading typed in without a reset belongs to the known window around it.
        if let (None, Some(len), Some(known)) = (good.reset, len, resets.get(key)) {
            let next = known.iter().find(|t| **t > good.at);
            good.reset = next.filter(|t| **t - good.at <= len + SLACK).copied();
        }
        row.failed = row.failed.filter(|t| *t > good.at);
        let end = good.reset.or_else(|| Some(good.at + len?));
        row.ended = end.filter(|t| *t <= now);
    }
    out
}

#[cfg(test)]
#[path = "newest_tests.rs"]
mod tests;
