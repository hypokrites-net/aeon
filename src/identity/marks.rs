// SPDX-License-Identifier: BSD-3-Clause
//! Where the records and the events of a state dir stand: what [`Book`](super::Book)
//! has to know of them before it judges a statement.

use super::AFTER;
use crate::ledger::archive::{self, Unread};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// What the event log and the files add to the records.
#[derive(Debug, Default)]
pub(crate) struct Marks {
    /// The files of the chain were read, so that every signature can be
    /// checked.
    pub(super) read: bool,
    /// The hashes of each number: two where the chain forked.
    pub(super) hashes: HashMap<u64, Vec<String>>,
    /// The first place of each run: a number, or the one behind the number
    /// that a line without one stands after.
    pub(super) first: HashMap<String, u64>,
    /// The first line without a number of each run in the logs: file and
    /// bytes. The seals say where that is.
    pub(super) plain: HashMap<String, (&'static str, u64, u64)>,
    /// The last events of runs, where their signatures matter.
    pub(super) results: Vec<Value>,
    pub(super) workers: HashMap<String, BTreeSet<String>>,
}

impl Marks {
    pub(super) fn hash(&mut self, number: u64, hash: &str) {
        let known = self.hashes.entry(number).or_default();
        if !known.iter().any(|h| h == hash) {
            known.push(hash.to_owned());
        }
    }

    pub(super) fn first(&mut self, run: &str, number: u64) {
        match self.first.get_mut(run) {
            Some(first) => *first = number.min(*first),
            None => drop(self.first.insert(run.to_owned(), number)),
        }
    }

    /// What every file of the chain in `root` says. `results`: also how the
    /// runs ended. Only a missing file says nothing: without what stands in
    /// one that cannot be read, good signatures would be refused.
    pub fn read(root: &Path, results: bool) -> Result<Self, Unread> {
        let mut out = Self {
            read: true,
            ..Self::default()
        };
        for log in crate::chain::Log::ALL {
            let path = root.join(log.name());
            match archive::read_log(&path) {
                Ok(text) => out.add(log.name(), &text, results),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Unread(format!("{}: {e}", path.display()))),
            }
        }
        Ok(out)
    }

    fn add(&mut self, file: &'static str, text: &str, results: bool) {
        #[derive(serde::Deserialize)]
        struct Line<'a> {
            lmseq: Option<u64>,
            #[serde(borrow)]
            lmchain: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow)]
            lmprev: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow)]
            lmhash: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow)]
            lmrun: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow)]
            lmagent: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow)]
            lmmodel: Option<std::borrow::Cow<'a, str>>,
        }
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            let start = offset;
            offset += line.len() as u64;
            let Ok(read) = serde_json::from_str::<Line>(line) else {
                continue;
            };
            // A number alone is no place in the chain.
            let number = read.lmseq.filter(|_| {
                read.lmchain.as_deref() == Some(crate::chain::MARK) && read.lmprev.is_some()
            });
            let number = number.zip(read.lmhash).map(|(number, hash)| {
                self.hash(number, &hash);
                number
            });
            if let Some(run) = read.lmrun {
                let run = run.trim();
                match number {
                    Some(number) => self.first(run, number),
                    None if self.plain.contains_key(run) => {}
                    None => {
                        let end = start + line.trim_end().len() as u64;
                        self.plain.insert(run.to_owned(), (file, start, end));
                    }
                }
                for name in [read.lmagent, read.lmmodel].into_iter().flatten() {
                    self.workers
                        .entry(run.to_owned())
                        .or_default()
                        .insert(name.into_owned());
                }
                if results
                    && number.is_some()
                    && line.contains("TASK_STATE_")
                    && let Ok(event) = serde_json::from_str::<Value>(line)
                    && is_result(&event)
                {
                    self.results.push(event);
                }
            }
        }
    }
}

/// Whether an event of the log says how a run ended.
pub(crate) fn is_result(event: &Value) -> bool {
    event["type"] == crate::protocol::a2a::STATUS_TYPE
        && matches!(
            event["data"]["status"]["state"].as_str(),
            Some(
                "TASK_STATE_COMPLETED"
                    | "TASK_STATE_FAILED"
                    | "TASK_STATE_CANCELED"
                    | "TASK_STATE_REJECTED"
            )
        )
}

/// The ranges of files without numbers that records of the chain seal.
#[derive(Default)]
pub(super) struct Seals(HashMap<String, BTreeMap<u64, (u64, u64)>>);

impl Seals {
    /// Take in a record with a number.
    pub(super) fn note(&mut self, e: &Value) {
        let what = e["what"].as_str();
        if e["event"] != crate::chain::EVENT
            || !matches!(what, Some(crate::chain::START | crate::chain::OUTSIDE))
        {
            return;
        }
        let Some(number) = e["lmseq"].as_u64() else {
            return;
        };
        for range in e["files"].as_array().into_iter().flatten() {
            if let (Some(path), Some(bytes)) = (range["file"].as_str(), range["bytes"].as_u64()) {
                let from = range["from"].as_u64().unwrap_or(0);
                let ranges = self.0.entry(path.into()).or_default();
                ranges.insert(from, (bytes, number));
            }
        }
    }

    /// The number of the seal on a line. One without is newer than all.
    pub(super) fn on(&self, file: &str, start: u64, end: u64) -> u64 {
        let ranges = self.0.get(file);
        ranges
            .and_then(|ranges| ranges.range(..=start).next_back())
            .filter(|(from, (bytes, _))| end - **from <= *bytes)
            .map_or(u64::MAX, |(_, (_, number))| *number)
    }
}

/// Only a seal places a separate file's unsigned lines in the past. A new
/// file has no preceding number of its own, even years after enrolment.
pub(crate) fn rows(files: &[(String, String)]) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seals = Seals::default();
    let mut plain = Vec::new();
    for (name, contents) in files {
        let file = format!("records/{name}");
        let mut last = 0;
        let mut offset = 0;
        for line in contents.split_inclusive('\n') {
            let start = offset;
            offset += line.len() as u64;
            let Ok(mut e) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(number) = e["lmseq"].as_u64()
                && e["lmchain"] == crate::chain::MARK
                && e["lmprev"].is_string()
                && e["lmhash"].is_string()
            {
                last = last.max(number);
                seals.note(&e);
            } else if let Value::Object(map) = &mut e {
                map.remove("lmseq");
                if file == crate::chain::Log::Records.name() {
                    e[AFTER] = last.into();
                } else {
                    // A seal ends before the end of its last line.
                    let end = start + line.trim_end().len() as u64;
                    plain.push((out.len(), name, start, end));
                }
            }
            out.push(e);
        }
    }
    for (i, name, start, end) in plain {
        out[i][AFTER] = seals.on(&format!("records/{name}"), start, end).into();
    }
    out
}
