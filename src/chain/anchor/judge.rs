// SPDX-License-Identifier: BSD-3-Clause
//! Reading the files of notes and comparing them with the chain.

use super::{ANSWER, Line, Note, Place, lines, load, parsed, regular};
use crate::chain::check::{Fault, Status};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// A file of notes, as it was read.
#[derive(Debug, Default)]
struct Seen {
    /// The place, or None for a file named on the command line.
    place: Option<Place>,
    name: String,
    /// Line numbers and notes, of any ledger.
    notes: Vec<(u64, Note)>,
    newer: u64,
    odd: Vec<u64>,
    bytes: u64,
    error: Option<String>,
    // What came of comparing it.
    ours: u64,
    others: u64,
    newest: Option<Note>,
    /// What is wrong with the file, not with the chain.
    wrong: Vec<String>,
}

impl Seen {
    fn read(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes.len() as u64;
        for (n, line) in lines(bytes) {
            match line {
                Line::Note(note) => self.notes.push((n, note)),
                Line::Newer => self.newer += 1,
                Line::Odd => self.odd.push(n),
            }
        }
    }

    /// How a fault names it.
    fn label(&self) -> String {
        match self.place {
            Some(_) => format!("anchor {}", self.name),
            None => format!("--anchors {}", self.name),
        }
    }
}

/// What the places say, for one check of the chain.
#[derive(Debug, Default)]
pub(crate) struct Outside {
    seen: Vec<Seen>,
    /// Why the places are not known.
    error: Option<String>,
}

pub(super) fn whole(from: impl Read) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    from.take(crate::bounded::JSONL_MAX + 1)
        .read_to_end(&mut out)?;
    match out.len() as u64 > crate::bounded::JSONL_MAX {
        true => Err(io::Error::other("it is too large for a file of notes")),
        false => Ok(out),
    }
}

/// Do something that may never end on a thread of its own.
pub(super) fn ask<T: Send + 'static>(
    act: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Receiver<io::Result<T>> {
    let (to, from) = channel();
    let _ = std::thread::Builder::new()
        .name("aeon-anchor".into())
        .spawn(move || {
            let _ = to.send(act());
        });
    from
}

pub(super) fn answer<T>(from: &Receiver<io::Result<T>>, until: Instant) -> Result<T, String> {
    match from.recv_timeout(until.saturating_duration_since(Instant::now())) {
        Ok(done) => done.map_err(|e| e.to_string()),
        Err(_) => Err("it did not answer".into()),
    }
}

/// A place to read: what is known of it, its name, and how.
type Reader = Box<dyn FnOnce() -> io::Result<Vec<u8>> + Send>;

impl Outside {
    /// Read every place, and the files that were `given`. This comes before
    /// the chain is read, which only grows: so no note is ahead of it.
    pub fn gather(root: &Path, given: &[OsString]) -> Self {
        let mut out = Self::default();
        let places = load(root).unwrap_or_else(|e| {
            out.error = Some(e);
            Vec::new()
        });
        let place = |p: Place| {
            let file = p.file.clone();
            let read = move || regular(&file).and_then(|_| whole(File::open(&file)?));
            (p.name.clone(), Some(p), Box::new(read) as Reader)
        };
        let given = given.iter().map(|file| {
            let name = file.to_string_lossy().into_owned();
            let file = PathBuf::from(file);
            let read = move || match file.as_os_str() == "-" {
                true => whole(io::stdin()),
                false => whole(File::open(&file)?),
            };
            (name, None, Box::new(read) as Reader)
        });
        let all = places.into_iter().map(place).chain(given).collect();
        out.read(all, ANSWER);
        out
    }

    pub fn read(&mut self, all: Vec<(String, Option<Place>, Reader)>, limit: Duration) {
        let until = Instant::now() + limit;
        let asked: Vec<_> = all
            .into_iter()
            .map(|(name, place, read)| (name, place, ask(read)))
            .collect();
        for (name, place, from) in asked {
            let mut seen = Seen {
                name,
                place,
                ..Default::default()
            };
            let read = match seen.place.is_none() {
                // Who types notes, or pipes them from far, has the time.
                true => from
                    .recv()
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string())),
                false => answer(&from, until),
            };
            match read {
                Ok(bytes) => seen.read(bytes),
                Err(why) => seen.error = Some(why),
            }
            self.seen.push(seen);
        }
    }

    /// The numbers whose hash the chain has to tell.
    pub fn numbers(&self) -> BTreeMap<u64, Vec<String>> {
        let notes = self.seen.iter().flat_map(|s| &s.notes);
        notes.map(|(_, note)| (note.number, Vec::new())).collect()
    }

    /// Compare: `chain` has the hashes of [`Self::numbers`] that are there.
    pub fn judge(&mut self, status: &mut Status, chain: &BTreeMap<u64, Vec<String>>) {
        for seen in &mut self.seen {
            let first = seen.place.as_ref().and_then(|p| p.first.clone());
            // A chain whose first record went does not say which it is.
            let id = status.id.clone().or_else(|| first.clone());
            if let (Some(first), Some(id)) = (&first, &id)
                && first != id
            {
                status.faults.push(Fault {
                    kind: "replaced".into(),
                    number: Some(1),
                    file: seen.label(),
                    line: None,
                    text: format!(
                        "this place was set up for the ledger {first}, and the one here is {id}"
                    ),
                });
            }
            seen.judge(id.as_deref(), status, chain);
        }
        status
            .faults
            .sort_by_key(|f| (f.number.unwrap_or(0), f.line));
    }
}

impl Seen {
    fn judge(&mut self, id: Option<&str>, status: &mut Status, chain: &BTreeMap<u64, Vec<String>>) {
        let (ours, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.notes)
            .into_iter()
            .partition(|(_, n)| Some(n.ledger.as_str()) == id);
        (self.ours, self.others) = (ours.len() as u64, others.len() as u64);
        let head = status.head.as_ref().map_or(0, |h| h.0);
        let (mut fits, mut rewritten, mut cut) = (0, None, None);
        for (line, note) in &ours {
            match chain.get(&note.number).filter(|h| !h.is_empty()) {
                Some(hashes) if hashes.contains(&note.hash) => {
                    fits = fits.max(note.number);
                    let newest = self.newest.as_ref().map(|n| parsed(&n.time));
                    if newest <= Some(parsed(&note.time)) {
                        self.newest = Some(note.clone());
                    }
                }
                Some(_) => {
                    // Only what fits further up counts: later ones may have
                    // been noted after it was rewritten.
                    rewritten.get_or_insert((*line, note, fits));
                }
                None => {
                    cut.get_or_insert((*line, note));
                }
            }
        }
        if let Some((line, note, fits)) = rewritten {
            let since = match fits < note.number {
                true => fits + 1,
                // The note that fits is of a higher number: it says nothing.
                false => note.number,
            };
            status.faults.push(Fault {
                kind: "rewritten".into(),
                number: Some(since),
                file: self.label(),
                line: Some(line),
                text: format!(
                    "since number {since}, or later: at {} number {} had the hash {}, and here it \
                     has another",
                    note.time, note.number, note.hash
                ),
            });
        }
        self.wrong = self.lost(&ours, id);
        if let Some((line, note)) = cut.filter(|_| !status.unread.is_empty()) {
            // In a file that could not be read the number may well be.
            self.wrong.push(format!(
                "line {line} noted number {} at {}, which is not in the files that could be read",
                note.number, note.time
            ));
        } else if let Some((line, note)) = cut {
            let ends = match note.number > head {
                true => format!("the chain ends at number {head}"),
                false => "it is not there".to_owned(),
            };
            status.faults.push(Fault {
                kind: "cut off".into(),
                number: Some(note.number.min(head + 1)),
                file: self.label(),
                line: Some(line),
                text: format!(
                    "number {} was noted at {}, and {ends}",
                    note.number, note.time
                ),
            });
        }
        let none = self.ours == 0 && self.others > 0 && self.error.is_none();
        if none && (head > 0 || self.place.is_none()) && self.wrong.is_empty() {
            self.wrong.push(format!(
                "holds no note of this ledger, only {} of others: was the ledger replaced by \
                 another?",
                self.others
            ));
        }
    }

    /// What the place had and has no longer.
    fn lost(&self, ours: &[(u64, Note)], id: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let Some(place) = &self.place else { return out };
        if self.error.is_some() || place.ledger.is_none() || place.ledger.as_deref() != id {
            return out;
        }
        let newest = ours
            .iter()
            .any(|(_, n)| n.number == place.number && n.hash == place.hash);
        if !newest {
            let last = ours.iter().map(|(_, n)| n.number).max();
            out.push(format!(
                "went backwards: number {} was noted there at {}, its last is {}",
                place.number,
                place.time.as_deref().unwrap_or("an unknown time"),
                last.map_or("gone".into(), |n| format!("number {n}"))
            ));
        }
        if self.ours < place.lines {
            out.push(format!(
                "lost lines: {} of the {} that Aeon added are not there",
                place.lines - self.ours,
                place.lines
            ));
        } else if self.bytes < place.bytes {
            out.push(format!(
                "was shortened: it had {} bytes and has {}",
                place.bytes, self.bytes
            ));
        }
        out
    }
}

/// How long ago, in one unit.
pub(super) fn age(time: &str, now: DateTime<Utc>) -> String {
    let secs = parsed(time).map_or(0, |t| (now - t).num_seconds().max(0));
    match secs {
        0..=59 => "less than a minute".into(),
        60..=5_999 => format!("{} min", secs / 60),
        6_000..=172_799 => format!("{} h", secs / 3600),
        _ => format!("{} days", secs / 86_400),
    }
}

impl Outside {
    fn newest(&self) -> Option<(&Seen, &Note)> {
        let notes = self
            .seen
            .iter()
            .filter_map(|s| Some((s, s.newest.as_ref()?)));
        notes.max_by_key(|(_, n)| parsed(&n.time))
    }

    /// Whether something about the places wants a look, though the chain may
    /// be whole; and whether a file that was asked for could not be read.
    pub fn look(&self) -> bool {
        self.error.is_some() || self.seen.iter().any(|s| !s.wrong.is_empty())
    }

    pub fn unread(&self) -> bool {
        self.seen
            .iter()
            .any(|s| s.place.is_none() && s.error.is_some())
    }

    /// How old the newest note is, or what does not show without one.
    fn summary(&self, head: Option<u64>, now: DateTime<Utc>) -> String {
        if let Some((seen, note)) = self.newest() {
            let after = head.unwrap_or(0).saturating_sub(note.number);
            let since = match after {
                0 => "nothing was recorded since".to_owned(),
                1 => "the record since could be cut off unseen".to_owned(),
                n => format!("the {n} records since could be cut off unseen"),
            };
            return format!(
                "newest outside note that fits: {} old, number {} in {}; {since}",
                age(&note.time, now),
                note.number,
                seen.label()
            );
        }
        match self.seen.is_empty() && self.error.is_none() {
            true => "no outside note: an end that was cut off, or a chain made anew, does not \
                     show when chain.json and records.db were changed too (aeon ledger anchor \
                     add NAME FILE keeps notes elsewhere)"
                .into(),
            false => "no outside note that fits this chain was read".into(),
        }
    }

    /// The lines for `ledger verify`.
    pub fn say(&self, head: Option<u64>, now: DateTime<Utc>) -> Vec<String> {
        let mut out = vec![self.summary(head, now)];
        out.extend(self.error.clone());
        for seen in &self.seen {
            let label = seen.label();
            if let Some(why) = &seen.error {
                let last = seen
                    .place
                    .as_ref()
                    .and_then(|p| Some((p.number, p.time.as_ref()?)));
                let last = last.map_or(String::new(), |(n, t)| {
                    format!("; number {n} was noted there at {t}")
                });
                out.push(format!("warning: {label} was not read: {why}{last}"));
                continue;
            }
            out.extend(seen.wrong.iter().map(|w| format!("{label} {w}")));
            if let Some(first) = seen.odd.first() {
                out.push(format!(
                    "{label} line {first} is half a line or no note ({} such lines)",
                    seen.odd.len()
                ));
            }
            if seen.newer > 0 {
                out.push(format!(
                    "{label} has {} notes of a newer form: check them with a newer Aeon",
                    seen.newer
                ));
            }
            if seen.others > 0 {
                out.push(format!(
                    "{label}: {} notes of other ledgers passed over",
                    seen.others
                ));
            }
            if let Some(p) = &seen.place
                && let (Some(why), Some(tried)) = (&p.failed, &p.tried)
            {
                out.push(format!(
                    "{label}: the last attempt, at {tried}, failed: {why}"
                ));
            }
        }
        out
    }

    pub fn json(&self, head: Option<u64>, now: DateTime<Utc>) -> Value {
        let note = |n: &Note| json!({"number": n.number, "hash": n.hash, "time": n.time});
        let place = |s: &Seen| {
            json!({
                "name": s.name,
                "given": s.place.is_none(),
                "notes": s.ours,
                "others": s.others,
                "newer_form": s.newer,
                "no_note": s.odd,
                "newest": s.newest.as_ref().map(note),
                "wrong": s.wrong,
                "error": s.error,
                "failed": s.place.as_ref().and_then(|p| p.failed.clone()),
            })
        };
        json!({
            "text": self.summary(head, now),
            "newest": self.newest().map(|(s, n)| {
                let mut out = note(n);
                out["name"] = json!(s.name);
                out["age_s"] = json!(parsed(&n.time).map(|t| (now - t).num_seconds().max(0)));
                out
            }),
            "places": self.seen.iter().map(place).collect::<Vec<_>>(),
            "error": self.error,
        })
    }
}
