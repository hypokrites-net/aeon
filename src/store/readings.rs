// SPDX-License-Identifier: BSD-3-Clause
//! When each figure of a plan was read last. A provider is asked often and
//! mostly says the same: a reading with the figure and the reset of the last
//! one is no new record, and only its time is kept, in [`FILE`] in the state
//! dir. Whoever looks for the newest reading gets it with that time
//! ([`again`]). When the figure changes, the new record says in [`HELD`] how
//! long the one before was still read, so that the ledger alone tells it too.

use crate::chain::Log;
use crate::ledger::source;
use crate::names::agent_name;
use crate::report::hourly::parse_time;
use crate::tools::{ACCOUNT, OS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const FILE: &str = "last-read.json";
/// The member of a reading with the figure that it replaces.
const HELD: &str = "held";
/// Two readings of one window can round its reset differently, in seconds.
const ROUNDED: i64 = 60;
/// A provider's clock may run ahead of this one.
const AHEAD: chrono::Duration = chrono::Duration::minutes(10);

/// The last reading of one window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Seen {
    used_pct: f64,
    resets_at: Option<String>,
    source: String,
    /// When it was recorded, and when it was read last.
    since: String,
    at: String,
    /// Asking failed since: the next answer is news, whatever it says.
    #[serde(default)]
    failed: bool,
}

/// By agent and window.
type All = BTreeMap<String, BTreeMap<String, Seen>>;

pub(crate) fn file(root: &Path) -> PathBuf {
    root.join(FILE)
}

fn load(root: &Path) -> All {
    let text = crate::bounded::read_text(&file(root), crate::bounded::STATE_MAX);
    text.ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The same figure, however it was written down and read back.
fn same(used: (f64, f64), resets: (Option<&str>, Option<&str>)) -> bool {
    let seconds = |t: Option<&str>| Some(parse_time(t?)?.timestamp());
    let resets = match (seconds(resets.0), seconds(resets.1)) {
        (Some(a), Some(b)) => a.abs_diff(b) <= ROUNDED as u64,
        (a, b) => a == b,
    };
    (used.0 - used.1).abs() < 1e-9 && resets
}

fn text<'a>(event: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    event.get(key)?.as_str()
}

/// The last reading of the window that a new one is of. Nobody else changes
/// it until this is dropped.
pub(super) struct Last {
    root: PathBuf,
    _one: crate::HeldLock,
    all: All,
    agent: String,
    window: String,
    /// What is kept once the reading is written.
    new: Option<Seen>,
}

impl Last {
    /// None where it can't be kept: then every reading is written.
    pub fn open(root: &Path, event: &Map<String, Value>) -> Option<Self> {
        let agent = agent_name(text(event, "agent")?);
        let window = text(event, "window")?.to_owned();
        let _one = crate::files::change(&file(root)).ok()?;
        Some(Self {
            root: root.to_owned(),
            _one,
            all: load(root),
            agent,
            window,
            new: None,
        })
    }

    fn seen(&self) -> Option<&Seen> {
        self.all.get(&self.agent)?.get(&self.window)
    }

    fn keep(&mut self, seen: Seen) -> std::io::Result<()> {
        let windows = self.all.entry(self.agent.clone()).or_default();
        windows.insert(self.window.clone(), seen);
        let text = crate::canonical::to_string(&self.all).map_err(std::io::Error::other)?;
        crate::files::replace(&file(&self.root), (text + "\n").as_bytes())
    }

    /// Whether the reading says what the last one said: then its time is
    /// kept, and it is no record. Else it gets the word on the one before.
    pub fn repeats(&mut self, event: &mut Map<String, Value>) -> bool {
        let last = self.seen().cloned();
        if event.contains_key("failed") {
            self.new = last.map(|last| Seen {
                failed: true,
                ..last
            });
            return false;
        }
        let at = text(event, "observed_at").or_else(|| text(event, "ts"));
        let used = event.get("used_pct").and_then(Value::as_f64);
        let (Some(at), Some(used_pct)) = (at.map(str::to_owned), used) else {
            return false;
        };
        let new = Seen {
            used_pct,
            resets_at: text(event, "resets_at").map(str::to_owned),
            source: text(event, "source").unwrap_or_default().into(),
            since: at.clone(),
            at,
            failed: false,
        };
        let Some(last) = last else {
            self.new = Some(new);
            return false;
        };
        let [was, is] = [&last.at, &new.at].map(|t| parse_time(t));
        // One from a time that is still to come was no reading.
        let past = |t: &Option<crate::clock::Time>| *t <= Some(crate::clock::now() + AHEAD);
        if is < was && past(&was) {
            // From before: it is written down, and the last one stays that.
            return false;
        }
        let used = (last.used_pct, new.used_pct);
        let resets = (last.resets_at.as_deref(), new.resets_at.as_deref());
        // A run's own reading stays with the run. Without records there is
        // none that this one could repeat.
        if same(used, resets)
            && !last.failed
            && !event.contains_key("run_id")
            && source::has_log(&self.root, Log::Records)
        {
            // As the record has them.
            let again = Seen {
                since: last.since.clone(),
                resets_at: last.resets_at.clone(),
                ..new.clone()
            };
            if self.keep(again).is_ok() {
                return true;
            }
        }
        if last.at != last.since {
            let held = json!({"used_pct": last.used_pct, "resets_at": last.resets_at,
                "source": last.source, "until": last.at});
            event.insert(HELD.into(), held);
        }
        self.new = Some(new);
        false
    }

    /// The reading stands in the ledger.
    pub fn written(mut self) {
        if let Some(new) = self.new.take() {
            // Not kept, the next reading is one record more.
            let _ = self.keep(new);
        }
    }
}

fn reading(agent: &str, window: &str, of: &Value, at: &Value) -> Value {
    json!({"event": "probe", "agent": agent, "window": window, "used_pct": of["used_pct"],
        "resets_at": of["resets_at"], "source": of["source"], "ts": at, "observed_at": at})
}

/// The last readings that were read again since they were recorded, with
/// that time.
pub(crate) fn again(root: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    for (agent, windows) in load(root) {
        for (window, seen) in windows.iter().filter(|(_, s)| s.at != s.since) {
            out.push(reading(&agent, window, &json!(seen), &json!(seen.at)));
        }
    }
    out
}

/// The readings that `records` do not hold and tell of all the same: how long
/// a figure stood before the next one, and those of [`again`] whose figure is
/// the newest among them. The record with the figure says whose account it is.
pub(crate) fn between(root: &Path, records: &[Value]) -> Vec<Value> {
    let word = |r: &Value, key: &str| r[key].as_str().unwrap_or_default().to_owned();
    let time = |r: &Value| {
        let at = r["observed_at"].as_str().or_else(|| r["ts"].as_str());
        at.and_then(parse_time)
    };
    // `new`, with the accounts of `record` if that has its figure.
    let marked = |mut new: Value, record: Option<&Value>| {
        let has = |r: &&Value| {
            let used = r["used_pct"].as_f64().zip(new["used_pct"].as_f64());
            let resets = (r["resets_at"].as_str(), new["resets_at"].as_str());
            used.is_some_and(|used| same(used, resets))
        };
        let record = record.filter(has);
        for key in [OS, ACCOUNT] {
            if let Some(mark) = record.and_then(|r| r.get(key)) {
                new[key] = mark.clone();
            }
        }
        (new, record.is_some())
    };
    let mut out = Vec::new();
    // The newest record of each window so far.
    let mut last: BTreeMap<(String, String), &Value> = BTreeMap::new();
    let probes = records.iter().filter(|r| r["event"] == "probe");
    for r in probes.filter(|r| r["used_pct"].is_number()) {
        let window = (agent_name(&word(r, "agent")), word(r, "window"));
        let was = last.get(&window).copied();
        if r[HELD].is_object() {
            let new = reading(&window.0, &window.1, &r[HELD], &r[HELD]["until"]);
            out.push(marked(new, was).0);
        }
        // One that came late is not the newest.
        if was.is_none_or(|was| time(was) <= time(r)) {
            last.insert(window, r);
        }
    }
    for new in again(root) {
        let window = (word(&new, "agent"), word(&new, "window"));
        let (new, known) = marked(new, last.get(&window).copied());
        out.extend(known.then_some(new));
    }
    out
}

#[cfg(test)]
#[path = "readings_tests.rs"]
mod tests;
