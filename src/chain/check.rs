// SPDX-License-Identifier: BSD-3-Clause
//! Reads records and says whether they are one whole chain. [`Checker`] takes
//! the files as they come, whole or only what was added to them, and does the
//! same with both.

use super::sealed::{self, Keys, Locked, Named};
use super::{BREAK, EVENT, HALF, JOIN, KEYS, MARK, START, hash_of};
use crate::clock::{Time, seconds};
use chrono::{DateTime, TimeDelta};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// Faults and other places kept with their text; more are only counted.
const KEPT: usize = 50;
/// So long a line from outside the chain may wait for the next record.
const PATIENCE: TimeDelta = TimeDelta::minutes(1);

/// The first and every other place where the chain is wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    /// `changed`, `missing`, `inserted`, `out of order` or `cut at the end`,
    /// and from outside notes `cut off`, `rewritten` or `replaced`.
    pub kind: String,
    /// The number of the record, where one is known.
    pub number: Option<u64>,
    pub file: String,
    /// The line of the file, from 1.
    pub line: Option<u64>,
    pub text: String,
}

impl Fault {
    /// Where and how, in one line.
    pub fn say(&self) -> String {
        let number = self.number.map(|n| format!("number {n}, "));
        let line = self.line.map(|n| format!(" line {n}"));
        format!(
            "{}: {}{}{}: {}",
            self.kind,
            number.unwrap_or_default(),
            self.file,
            line.unwrap_or_default(),
            self.text
        )
    }

    fn same(&self, other: &Self) -> bool {
        (&self.kind, self.number, &self.file, self.line)
            == (&other.kind, other.number, &other.file, other.line)
    }
}

/// A break record: the writer saw these faults and went on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Break {
    pub number: u64,
    pub ts: String,
    pub faults: Vec<Fault>,
    /// Faults it only counted.
    pub more: u64,
}

/// A second record with a number, whole and behind the same record as the
/// first: two systems wrote at once and neither saw the other's lock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fork {
    pub number: u64,
    pub hash: String,
    pub file: String,
    pub line: u64,
    /// The number of the record that joined the two.
    pub joined: Option<u64>,
}

/// One of the records that a join record names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Joined {
    pub number: u64,
    pub hash: String,
}

/// A part of a file, with the hash it had when it was sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Range {
    pub file: String,
    #[serde(default)]
    pub from: u64,
    pub bytes: u64,
    pub lines: u64,
    pub sha256: String,
}

/// Some of the lines that were not written through the chain.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lines {
    pub count: u64,
    /// The file and line of the first.
    pub first: Option<(String, u64)>,
    /// Why, where the lines say it.
    pub why: Vec<String>,
}

impl Lines {
    fn add(&mut self, file: &str, line: u64, why: Option<&String>) {
        self.count = self.count.saturating_add(1);
        self.name(file, line, why);
    }

    fn name(&mut self, file: &str, line: u64, why: Option<&String>) {
        self.first.get_or_insert_with(|| (file.to_owned(), line));
        if let Some(why) = why
            && !self.why.contains(why)
            && self.why.len() < 3
        {
            self.why.push(why.clone());
        }
    }

    /// The first one's place and the reasons.
    fn place(&self) -> String {
        let (file, line) = self.first.clone().unwrap_or_default();
        let why: Vec<_> = self
            .why
            .iter()
            .map(|why| why.strip_prefix("none: ").unwrap_or(why))
            .collect();
        let who = match why.is_empty() {
            true => "an older Aeon or another program writes into this folder".to_owned(),
            false => why.join("; "),
        };
        format!("{file} line {line}: {who}")
    }
}

/// Lines from outside the chain that a record behind them holds the hash of,
/// and that still have it: a change of them would show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sealed {
    pub lines: u64,
    pub files: BTreeSet<String>,
    /// When the first and the last of them were sealed.
    pub since: Option<Time>,
    pub last: Option<Time>,
}

/// What the checker found so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Records that are in the chain.
    pub records: u64,
    /// The last number and its hash.
    pub head: Option<(u64, String)>,
    /// The chain's own name, made when it began.
    pub id: Option<String>,
    pub since: Option<String>,
    /// Files and bytes from before the chain, unchanged since it began.
    pub sealed_files: u64,
    pub sealed_bytes: u64,
    /// The first ones, in the order of the chain.
    pub faults: Vec<Fault>,
    pub more_faults: u64,
    pub breaks: Vec<Break>,
    pub forks: Vec<Fork>,
    /// All lines that were not written through the chain.
    pub outside: Lines,
    /// Those of them that are proven to be as they were.
    pub sealed: Sealed,
    /// Those that a seal speaks of that does not fit or cannot be checked, as
    /// many as it says. That is told by itself.
    pub doubtful: u64,
    /// Those that no record has sealed. Only these are an alarm.
    pub late: Lines,
    /// And those that nothing shows to be older than [`PATIENCE`]: the next
    /// record seals them.
    pub waiting: Lines,
    /// Writes that were cut off, as `FILE at byte N`.
    pub halves: Vec<String>,
    /// Records with a hash method that this Aeon does not know.
    pub unknown: u64,
    /// Files that could not be read.
    pub unread: Vec<String>,
    /// Where records.db does not say what the records say.
    pub index: Option<String>,
    /// Runs whose records name no agent: no fault of the chain.
    pub nameless: usize,
    /// Records that name no host, without the chain's own.
    pub hostless: u64,
    /// What came of checking the signatures, once anybody signs.
    pub signatures: Option<crate::identity::Audit>,
    /// The records' keys of an encrypted ledger.
    pub keys: Keys,
    /// What shows of the records where this computer has no key for them.
    pub locked: Option<Locked>,
}

impl Status {
    pub fn broken(&self) -> bool {
        !self.faults.is_empty() || !self.breaks.is_empty()
    }

    /// The first place that is wrong: found now, or named by a break record.
    pub fn first(&self) -> Option<&Fault> {
        let named = self.breaks.iter().flat_map(|b| &b.faults);
        self.faults
            .iter()
            .chain(named)
            .min_by_key(|f| f.number.unwrap_or(0))
    }

    /// One word, for a program.
    pub fn word(&self) -> &'static str {
        match () {
            _ if self.broken() => "broken",
            _ if !self.unread.is_empty() || self.unknown > 0 => "unchecked",
            _ if self.late.count > 0 => "outside",
            _ if self.open_fork().is_some() => "forked",
            _ if self.head.is_none() => "none",
            _ => "whole",
        }
    }

    /// Lines from outside the chain that no record has sealed yet.
    pub fn unsealed(&self) -> u64 {
        self.late.count + self.waiting.count
    }

    /// The first fork that no record joins yet.
    pub fn open_fork(&self) -> Option<&Fork> {
        self.forks.iter().find(|f| f.joined.is_none())
    }

    /// What a figure that rests on these records has to say; None when the
    /// chain is whole or not begun.
    pub fn warning(&self) -> Option<String> {
        if let Some(fault) = self.first() {
            let more = self.faults.len() as u64 + self.more_faults;
            let more = match more {
                0 | 1 => String::new(),
                n => format!(" ({} more)", n - 1),
            };
            return Some(format!(
                "the ledger's chain is broken: {}{more}",
                fault.say()
            ));
        }
        if let Some(file) = self.unread.first() {
            return Some(format!("the ledger's chain is not checked: {file}"));
        }
        if self.unknown > 0 {
            return Some(format!(
                "the ledger's chain is not checked: {} records use a hash method this Aeon does not know",
                self.unknown
            ));
        }
        if self.late.count > 0 {
            return Some(self.say_late());
        }
        self.open_fork().map(|f| {
            format!(
                "two records of the ledger's chain have number {}: two systems wrote at once; the next record joins them",
                f.number
            )
        })
    }

    /// The lines from outside the chain that no record has sealed in time.
    pub(super) fn say_late(&self) -> String {
        let (lines, were, are) = match self.late.count {
            1 => ("line", "was", "is"),
            _ => ("lines", "were", "are"),
        };
        format!(
            "{} {lines} {were} not written through the ledger's chain and {are} not sealed, the first in {}",
            self.late.count,
            self.late.place()
        )
    }

    /// Those that came just now.
    pub(super) fn say_waiting(&self) -> Option<String> {
        let (lines, wait, them) = match self.waiting.count {
            0 => return None,
            1 => ("line", "waits", "it"),
            _ => ("lines", "wait", "them"),
        };
        Some(format!(
            "{} new {lines} from outside the chain {wait} for the next record to seal {them}; nothing shows more than a minute of waiting, so this is no alarm. The first in {}",
            self.waiting.count,
            self.waiting.place()
        ))
    }

    /// Those that a record has sealed since: no fault, but nothing to hide.
    pub(crate) fn say_sealed(&self) -> Option<String> {
        let Sealed { lines, files, .. } = &self.sealed;
        let (older, were, are) = match lines {
            0 => return None,
            1 => ("older line", "was", "is"),
            _ => ("older lines", "were", "are"),
        };
        let files = match files.len() {
            1 => "1 file".into(),
            n => format!("{n} files"),
        };
        let when = match (self.sealed.since, self.sealed.last) {
            (Some(first), Some(last)) if seconds(first) != seconds(last) => format!(
                ", the first since {} and the last since {}",
                seconds(first),
                seconds(last)
            ),
            (Some(first), _) => format!(" since {}", seconds(first)),
            _ => String::new(),
        };
        Some(format!(
            "{lines} {older} in {files} {were} written without the chain and {are} sealed by it{when}: a change would show"
        ))
    }

    /// Those of which no seal says anything that holds.
    pub(super) fn say_doubtful(&self) -> Option<String> {
        let lines = match self.doubtful {
            0 => return None,
            1 => "1 line".into(),
            n => format!("{n} lines"),
        };
        Some(format!(
            "{lines} from outside the chain in a part whose seal does not fit or cannot be checked"
        ))
    }

    pub fn json(&self) -> Value {
        let mut doc = self.said();
        // Only an encrypted ledger says anything of keys.
        if !self.keys.sets.is_empty() || !self.keys.refused.is_empty() {
            let refused = self.keys.refused.iter();
            let refused: Vec<_> = refused
                .map(|(number, why)| json!({"number": number, "why": why}))
                .collect();
            doc["keys"] = json!({"number": self.keys.last().map(|set| set.number),
                "refused": refused});
        }
        if let Some(locked) = &self.locked {
            doc["locked"] = locked.json();
        }
        doc
    }

    fn said(&self) -> Value {
        let head = self.head.as_ref();
        // What is an alarm comes first.
        let open = match self.late.count {
            0 => &self.waiting,
            _ => &self.late,
        };
        json!({
            "state": self.word(),
            "records": self.records,
            "head": head.map(|(n, hash)| format!("{n}:{hash}")),
            "method": MARK,
            "chain": self.id,
            "since": self.since,
            "sealed": {"files": self.sealed_files, "bytes": self.sealed_bytes},
            "first": self.first(),
            "faults": self.faults,
            "more_faults": self.more_faults,
            "breaks": self.breaks,
            "forks": self.forks,
            "outside": {"lines": self.outside.count, "unsealed": self.unsealed(),
                "file": self.outside.first.as_ref().map(|f| &f.0),
                "line": self.outside.first.as_ref().map(|f| f.1),
                "why": self.outside.why,
                "sealed": self.sealed.lines, "sealed_files": self.sealed.files.len(),
                "sealed_since": self.sealed.since.map(seconds),
                "sealed_last": self.sealed.last.map(seconds),
                "waiting": self.waiting.count, "doubtful": self.doubtful,
                "unsealed_file": open.first.as_ref().map(|f| &f.0),
                "unsealed_line": open.first.as_ref().map(|f| f.1),
                "unsealed_why": open.why},
            "halves": self.halves,
            "unknown_method": self.unknown,
            "unread": self.unread,
            "index": self.index,
            "no_agent": self.nameless,
            "no_host": self.hostless,
            "signatures": self.signatures.as_ref().map(|s| s.json()),
        })
    }
}

type Hash = [u8; 32];

/// 64 lower-case hex digits.
pub(super) fn parse_hash(text: &str) -> Option<Hash> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let text = text.as_bytes();
    let mut out = [0; 32];
    if text.len() != 64 {
        return None;
    }
    for (to, two) in out.iter_mut().zip(text.chunks(2)) {
        *to = digit(two[0])? << 4 | digit(two[1])?;
    }
    Some(out)
}

/// The members read from every line.
#[derive(Deserialize)]
struct Line<'a> {
    #[serde(borrow, default)]
    lmchain: Option<Cow<'a, str>>,
    #[serde(default)]
    lmseq: Option<u64>,
    #[serde(borrow, default)]
    lmprev: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    lmhash: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    event: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    host_id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    lmhost: Option<Cow<'a, str>>,
    /// What a locked record says, its host too.
    #[serde(default)]
    lmbox: Option<serde::de::IgnoredAny>,
}

/// One of the chain's own records.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Own {
    what: String,
    id: Option<String>,
    ts: String,
    files: Vec<Range>,
    faults: Vec<Fault>,
    more: u64,
    joins: Vec<Joined>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Said {
    Right,
    Changed,
    Unknown,
}

#[derive(Clone, Debug)]
struct Record {
    number: u64,
    prev: Hash,
    hash: Hash,
    said: Said,
    own: Option<Box<Own>>,
    /// What it names, when it is a `keys` record.
    keys: Option<Box<Result<Named, String>>>,
    at: Place,
    /// It names the host it was made on, or is the chain's own.
    hosted: bool,
    /// A higher number stands before it in its file.
    late: bool,
}

/// A line of a file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Place {
    pub file: usize,
    pub from: u64,
    pub len: u64,
    pub line: u64,
}

/// A line that is no record of the chain.
#[derive(Clone, Debug)]
struct Plain {
    at: Place,
    why: Option<String>,
    /// The time that it names itself, and when it was read first.
    own: Option<Time>,
    seen: Time,
    /// The number of the last record before it in its file.
    after: u64,
    /// The end of the file, and no whole JSON: a write that was cut off.
    half: bool,
}

/// Parts of files. Those that touch are one, as a line that was added to in
/// one piece has two seals.
#[derive(Default)]
pub(super) struct Spans(BTreeMap<(usize, u64), u64>);

impl Spans {
    pub fn add(&mut self, file: usize, mut from: u64, mut end: u64) {
        if let Some((&(of, start), &stop)) = self.0.range(..=(file, from)).next_back()
            && of == file
            && stop >= from
        {
            (from, end) = (start, end.max(stop));
        }
        while let Some((&at, &stop)) = self.0.range((file, from)..=(file, end)).next() {
            end = end.max(stop);
            self.0.remove(&at);
        }
        self.0.insert((file, from), end);
    }

    pub fn hold(&self, file: usize, from: u64, end: u64) -> bool {
        let last = self.0.range(..=(file, from)).next_back();
        last.is_some_and(|(at, stop)| at.0 == file && *stop >= end)
    }
}

/// What a record says of a part of a file.
struct Seal {
    number: u64,
    what: What,
    file: usize,
    from: u64,
    end: u64,
    lines: u64,
    /// The record is right, and what stands there now has the hash it names.
    holds: bool,
    time: Option<Time>,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    /// It was there when the chain began.
    Before,
    Half,
    Outside,
}

/// The seals that were read, by what they say.
#[derive(Default)]
struct Seals {
    /// Not compared with the lines yet.
    new: Vec<Seal>,
    /// The lines were not read yet, as they had no end.
    early: Vec<(u64, Range)>,
    all: Spans,
    hold: Spans,
    before: Spans,
    half: Spans,
}

enum Item {
    Record(Record),
    Plain(Place, Option<String>, Option<Time>),
}

/// The time that a line names itself.
pub(super) fn time_in(line: &[u8]) -> Option<Time> {
    #[derive(Deserialize)]
    struct When<'a> {
        #[serde(borrow, default)]
        ts: Option<Cow<'a, str>>,
        #[serde(borrow, default)]
        time: Option<Cow<'a, str>>,
    }
    let when: When = serde_json::from_slice(line).ok()?;
    crate::report::records::parse_time(&when.ts.or(when.time)?)
}

fn item(line: &[u8], at: Place) -> Item {
    let read = || -> Option<Item> {
        let text = std::str::from_utf8(line).ok()?;
        let read: Line = serde_json::from_str(text).ok()?;
        let mark = read.lmchain?;
        let (Some(number), Some(prev), Some(stated)) = (read.lmseq, read.lmprev, read.lmhash)
        else {
            return Some(Item::Plain(at, Some(mark.into_owned()), time_in(line)));
        };
        let said = match mark.as_ref() {
            MARK => match hash_of(text, &stated)? == stated.as_ref() {
                true => Said::Right,
                false => Said::Changed,
            },
            _ => Said::Unknown,
        };
        let own = read.event.as_ref().is_some_and(|e| e == EVENT);
        let keys = read.event.is_some_and(|e| e == KEYS);
        Some(Item::Record(Record {
            number,
            prev: parse_hash(&prev)?,
            hash: parse_hash(&stated)?,
            said,
            own: own.then(|| Box::new(serde_json::from_str(text).unwrap_or_default())),
            keys: keys.then(|| Box::new(sealed::named(text))),
            at,
            hosted: own
                || keys
                || read.host_id.is_some()
                || read.lmhost.is_some()
                || read.lmbox.is_some(),
            late: false,
        }))
    };
    read().unwrap_or_else(|| Item::Plain(at, None, time_in(line)))
}

/// The lines of `bytes`, the first of which is `start`.
fn items(bytes: &[u8], start: Place) -> (Vec<Item>, u64) {
    let mut at = start;
    let mut out = Vec::new();
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        if !text.trim_ascii().is_empty() {
            at.len = text.len() as u64;
            out.push(item(text, at));
        }
        at.from += line.len() as u64;
        at.line += u64::from(line.ends_with(b"\n"));
    }
    (out, at.line - start.line)
}

/// [`items`], on several threads when there is much to read.
fn all_items(bytes: &[u8], start: Place) -> (Vec<Item>, u64) {
    const PART: usize = 1 << 20;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let threads = threads.min(bytes.len() / PART);
    if threads < 2 {
        return items(bytes, start);
    }
    let mut parts = Vec::new();
    let (mut rest, mut from) = (bytes, start.from);
    while !rest.is_empty() {
        let want = bytes.len().div_ceil(threads).min(rest.len());
        let end = rest[want..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(rest.len(), |i| want + i + 1);
        let (part, tail) = rest.split_at(end);
        parts.push((part, from));
        (rest, from) = (tail, from + end as u64);
    }
    let read: Vec<_> = std::thread::scope(|s| {
        let work: Vec<_> = parts
            .into_iter()
            .map(|(part, from)| {
                s.spawn(move || {
                    items(
                        part,
                        Place {
                            from,
                            line: 0,
                            ..start
                        },
                    )
                })
            })
            .collect();
        work.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let (mut out, mut lines) = (Vec::new(), 0);
    for (part, n) in read {
        out.extend(part.into_iter().map(|mut item| {
            let (Item::Record(Record { at, .. }) | Item::Plain(at, ..)) = &mut item;
            at.line += start.line + lines;
            item
        }));
        lines += n;
    }
    (out, lines)
}

/// How far a file was read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Read {
    pub bytes: u64,
    pub lines: u64,
    /// The last number in it.
    #[serde(default)]
    pub number: u64,
    /// When it was changed last, in nanoseconds since 1970.
    #[serde(default)]
    pub changed: u64,
    /// The hash of the last bytes that were read: they stand where they stood
    /// when the file only grew.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
}

/// A line of others that came while a record was written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Waits {
    file: String,
    from: u64,
    bytes: u64,
    line: u64,
}

/// Something else that knows what a number's hash was.
#[derive(Clone, Debug)]
pub(super) struct Witness {
    pub who: String,
    pub number: u64,
    pub hash: String,
}

/// Gives a part of a file: None when there is no such file, less than asked
/// when it is shorter, an error when it cannot be read.
pub(super) type Part<'a, 'b> = &'a dyn Fn(&str, u64, u64) -> Result<Option<Cow<'b, [u8]>>, String>;

#[derive(Default)]
pub(super) struct Checker {
    names: Vec<String>,
    pub files: BTreeMap<String, Read>,
    waiting: Vec<Record>,
    /// The lines from outside the chain that no seal speaks of.
    plain: Vec<Plain>,
    seals: Seals,
    /// The numbers of records that are not what they were.
    wrong: BTreeSet<u64>,
    /// Lines, by file and place, that the last writer saw and did not seal.
    known: BTreeSet<(usize, u64)>,
    /// Number, hash and place of the last record.
    pub head: (u64, Hash),
    pub head_at: Place,
    /// The hash before the last record, when that one was read here and is
    /// right.
    head_prev: Option<Hash>,
    witnesses: Vec<Witness>,
    /// They know another hash of a number that is there: right when it is
    /// the hash of the other record of a fork.
    doubts: Vec<(Witness, Place)>,
    /// The hashes of these numbers are wanted: two where the chain forked,
    /// none while the number is not there.
    pub asked: BTreeMap<u64, Vec<String>>,
    /// A record that is gone, with a higher number than any that is there.
    beyond: Option<Witness>,
    /// The `keys` records that were read and are not judged yet, in the
    /// order of the chain.
    named: Vec<(u64, Result<Named, String>)>,
    pub status: Status,
    /// Read from a note, not from the start.
    pub resumed: bool,
}

impl Checker {
    /// Go on after the record `number`, which was right.
    pub fn resume(
        files: BTreeMap<String, Read>,
        head: (u64, Hash),
        file: &str,
        at: Place,
        id: Option<String>,
    ) -> Self {
        let mut new = Self {
            files,
            head,
            resumed: true,
            ..Self::default()
        };
        new.head_at = Place {
            file: new.name(file),
            ..at
        };
        new.status.id = id;
        new
    }

    /// Compare with what others know, when the check is over.
    pub fn compare(&mut self, witness: Witness) {
        self.witnesses.push(witness);
    }

    fn name(&mut self, file: &str) -> usize {
        self.names
            .iter()
            .position(|n| n == file)
            .unwrap_or_else(|| {
                self.names.push(file.to_owned());
                self.names.len() - 1
            })
    }

    pub fn file_of(&self, at: Place) -> &str {
        self.names.get(at.file).map_or("", String::as_str)
    }

    /// Take what follows in `file`: whole lines, or all there is with
    /// `last`. Returns the bytes taken.
    pub fn feed(&mut self, file: &str, bytes: &[u8], last: bool) -> u64 {
        let whole = match last {
            true => bytes.len(),
            false => bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1),
        };
        let name = self.name(file);
        let read = self.files.entry(file.to_owned()).or_default();
        let start = Place {
            file: name,
            from: read.bytes,
            len: 0,
            line: read.lines + 1,
        };
        let (items, lines) = all_items(&bytes[..whole], start);
        let end = read.bytes + whole as u64;
        let seen = crate::clock::now();
        for item in items {
            match item {
                Item::Record(mut record) => {
                    record.late = record.number < read.number;
                    read.number = read.number.max(record.number);
                    self.waiting.push(record);
                }
                Item::Plain(at, why, own) => {
                    let line = &bytes[(at.from - read.bytes) as usize..][..at.len as usize];
                    self.plain.push(Plain {
                        at,
                        why,
                        own,
                        seen,
                        after: read.number,
                        // A whole line has its line end behind it.
                        half: at.from + at.len == end
                            && serde_json::from_slice::<Value>(line).is_err(),
                    })
                }
            }
        }
        read.bytes += whole as u64;
        read.lines += lines;
        whole as u64
    }

    fn fault(&mut self, kind: &str, number: Option<u64>, at: Place, text: String) {
        if kind == "changed" {
            self.wrong.extend(number);
        }
        let fault = Fault {
            kind: kind.into(),
            number,
            file: self.file_of(at).to_owned(),
            line: (at.line > 0).then_some(at.line),
            text,
        };
        self.add(fault);
    }

    fn add(&mut self, fault: Fault) {
        if self.status.faults.len() < KEPT {
            self.status.faults.push(fault);
        } else {
            self.status.more_faults += 1;
        }
    }

    /// Put the records read so far in their row. Numbers that are not there
    /// yet are waited for, unless this is the `last` time: another file may
    /// have them. Returns whether any are missing.
    pub fn settle(&mut self, last: bool, part: Part) -> bool {
        self.early(part);
        let missing = self.rows(last, part);
        self.cover();
        missing
    }

    fn rows(&mut self, last: bool, part: Part) -> bool {
        self.waiting
            .sort_by_key(|r| (r.number, r.at.file, r.at.from));
        let waiting = std::mem::take(&mut self.waiting);
        let mut rest = waiting.into_iter();
        while let Some(record) = rest.next() {
            if record.number > self.head.0 + 1 && !last {
                self.waiting.push(record);
                self.waiting.extend(rest);
                return true;
            }
            self.join(record, part);
        }
        false
    }

    fn join(&mut self, record: Record, part: Part) {
        let (head, hash) = self.head;
        let (n, at) = (record.number, record.at);
        let what = record.own.as_ref().map_or("", |own| own.what.as_str());
        let again = |f: &Fork| f.number == n && f.hash == super::hex(&record.hash);
        let again = n == head && record.hash == hash || self.status.forks.iter().any(again);
        if n == head && !again && record.said == Said::Right && self.head_prev == Some(record.prev)
        {
            self.tell(n, &record.hash);
            self.fork(n, &record.hash, at);
            self.status.hostless += u64::from(!record.hosted);
            self.named.extend(record.keys.map(|keys| (n, *keys)));
            // It holds as much as the first: it may have sealed a line that
            // the other system did not see.
            if let Some(own) = record.own {
                self.own(n, *own, part);
            }
            return;
        }
        if n <= head {
            let text = match again {
                true => "the same record stands a second time".to_owned(),
                false => format!(
                    "another record has this number, or it was moved: the number before it is {head}. \
                     Somebody put it there, or a sync brought it from another copy of the folder"
                ),
            };
            self.fault("inserted", Some(n), at, text);
            return;
        }
        // The row went on behind the other record of a fork.
        let other = super::hex(&record.prev);
        if n == head + 1
            && record.prev != hash
            && let Some(i) = self
                .status
                .forks
                .iter()
                .position(|f| f.number == head && f.hash == other)
        {
            self.status.forks.remove(i);
            self.fork(head, &hash, self.head_at);
            self.head.1 = record.prev;
            // Who knew that one was right.
            self.doubts
                .retain(|(w, _)| w.number != head || w.hash != other);
        }
        let hash = self.head.1;
        if n > head + 1 {
            let missing = match head + 1 == n - 1 {
                true => format!("number {} is not there", head + 1),
                false => format!("numbers {} to {} are not there", head + 1, n - 1),
            };
            let (kind, why) = match what {
                // They may be in a file that could not be read; that is told.
                _ if !self.status.unread.is_empty() => ("", ""),
                BREAK => ("cut at the end", ": the end was cut off before this record"),
                _ => ("missing", ""),
            };
            if !kind.is_empty() {
                self.fault(kind, Some(head + 1), at, format!("{missing}{why}"));
            }
        } else if record.prev != hash && what != BREAK {
            // The record before says a right hash of its own, or it was told.
            let told = |f: &Fault| f.number == Some(head) && f.kind == "changed";
            if !self.status.faults.iter().any(told) {
                let (number, at) = match head {
                    0 => (n, at),
                    _ => (head, self.head_at),
                };
                let text = format!("the hash it had is another one: number {n} names it");
                self.fault("changed", Some(number), at, text);
            }
        }
        if what == START && head != 0 {
            self.fault(
                "inserted",
                Some(n),
                at,
                "a second start of the chain".into(),
            );
        }
        if record.late {
            let text = "it stands after a higher number".to_owned();
            self.fault("out of order", Some(n), at, text);
        }
        match record.said {
            Said::Changed => {
                let text = "what it says does not have its hash".to_owned();
                self.fault("changed", Some(n), at, text);
            }
            Said::Unknown => self.status.unknown += 1,
            Said::Right => {}
        }
        self.head = (n, record.hash);
        self.head_at = at;
        self.head_prev = (record.said == Said::Right).then_some(record.prev);
        self.status.records += 1;
        self.status.hostless += u64::from(!record.hosted);
        self.tell(n, &record.hash);
        while let Some(i) = self.witnesses.iter().position(|w| w.number == n) {
            let w = self.witnesses.swap_remove(i);
            if w.hash != super::hex(&record.hash) {
                self.doubts.push((w, at));
            }
        }
        if let Some(keys) = record.keys {
            // One that was changed names nothing.
            let keys = match record.said {
                Said::Right => *keys,
                _ => Err("it is not as it was written".into()),
            };
            self.named.push((n, keys));
        }
        if let Some(own) = record.own {
            if record.said != Said::Right {
                self.wrong.insert(n);
            }
            self.own(n, *own, part);
        }
    }

    /// Keep the hash of a number that is asked for. A note of either record
    /// of a fork was true when it was written.
    fn tell(&mut self, number: u64, hash: &Hash) {
        if let Some(asked) = self.asked.get_mut(&number) {
            asked.push(super::hex(hash));
        }
    }

    fn fork(&mut self, number: u64, hash: &Hash, at: Place) {
        self.status.records += u64::from(at != self.head_at);
        self.status.forks.push(Fork {
            number,
            hash: super::hex(hash),
            file: self.file_of(at).to_owned(),
            line: at.line,
            joined: None,
        });
    }

    /// Take in one of the chain's own records.
    fn own(&mut self, n: u64, own: Own, part: Part) {
        let what = match own.what.as_str() {
            // Only the first start seals what was there before the chain.
            START if self.status.id.is_none() => What::Before,
            HALF => What::Half,
            _ => What::Outside,
        };
        let time = crate::report::records::parse_time(&own.ts);
        match own.what.as_str() {
            START if self.status.id.is_none() => {
                self.status.id = own.id;
                self.status.since = Some(own.ts);
            }
            BREAK => {
                self.status.id = self.status.id.take().or(own.id);
                self.status.breaks.push(Break {
                    number: n,
                    ts: own.ts,
                    faults: own.faults,
                    more: own.more,
                });
            }
            JOIN => {
                for j in own.joins {
                    let named = |f: &&mut Fork| (f.number, &f.hash) == (j.number, &j.hash);
                    match self.status.forks.iter_mut().find(named) {
                        Some(fork) => fork.joined = Some(n),
                        None => {
                            let text =
                                format!("number {n} joined a second record with it: that is gone");
                            self.fault("missing", Some(j.number), Place::default(), text);
                        }
                    }
                }
            }
            _ => {}
        }
        for range in own.files {
            let name = self.name(&range.file);
            let holds = self.fits(n, &range, part);
            let end = range.from.saturating_add(range.bytes);
            match what {
                What::Before if holds => {
                    self.status.sealed_files += 1;
                    self.status.sealed_bytes += range.bytes;
                }
                What::Half => {
                    let at = format!("{} at byte {}", range.file, range.from);
                    // Both records of a fork may name it.
                    if !self.status.halves.contains(&at) {
                        self.status.halves.push(at);
                    }
                }
                _ => {}
            }
            self.seals.new.push(Seal {
                number: n,
                what,
                file: name,
                from: range.from,
                end,
                lines: range.lines,
                holds,
                time,
            });
            if holds && !self.read_to(&range) {
                self.seals.early.push((n, range));
            }
        }
    }

    /// Whether what stands there now has the hash that number `n` names. The
    /// bytes are hashed again, every time.
    fn fits(&mut self, n: u64, range: &Range, part: Part) -> bool {
        let (kind, how) = match part(&range.file, range.from, range.bytes) {
            Err(why) => {
                if !self.status.unread.contains(&why) {
                    self.status.unread.push(why);
                }
                return false;
            }
            Ok(None) => ("missing", "the file went"),
            Ok(Some(now)) if (now.len() as u64) < range.bytes => ("changed", "it was cut"),
            Ok(Some(now)) if super::sha256(&now) != range.sha256 => ("changed", "it was changed"),
            Ok(Some(_)) => return true,
        };
        let place = Place {
            file: self.name(&range.file),
            ..Default::default()
        };
        let text = format!("{how} since number {n} sealed it");
        self.fault(kind, None, place, text);
        false
    }

    /// Whether the lines of a part were read.
    fn read_to(&self, range: &Range) -> bool {
        let read = self.files.get(&range.file).map_or(0, |read| read.bytes);
        read >= range.from.saturating_add(range.bytes)
    }

    /// Hash those parts again that were sealed before their lines were read:
    /// they may have changed in between.
    fn early(&mut self, part: Part) {
        for (n, range) in std::mem::take(&mut self.seals.early) {
            match self.read_to(&range) {
                true => drop(self.fits(n, &range, part)),
                false => self.seals.early.push((n, range)),
            }
        }
    }

    /// Compare the seals with the lines. Either can be read first: a line
    /// without an end is not taken before it has one.
    fn cover(&mut self) {
        let mut new = std::mem::take(&mut self.seals.new);
        for seal in &mut new {
            seal.holds &= !self.wrong.contains(&seal.number);
        }
        let (seals, status) = (&mut self.seals, &mut self.status);
        for seal in &new {
            let (file, from, end) = (seal.file, seal.from, seal.end);
            let again = seals.all.hold(file, from, end);
            seals.all.add(file, from, end);
            if seal.holds {
                seals.hold.add(file, from, end);
            }
            match seal.what {
                What::Before => seals.before.add(file, from, end),
                What::Half => seals.half.add(file, from, end),
                What::Outside if seal.holds => {
                    let of = &mut status.sealed;
                    of.since = of.since.or(seal.time).min(seal.time.or(of.since));
                    of.last = of.last.max(seal.time);
                }
                What::Outside if again => {}
                // How many stand there now says nothing.
                What::Outside => {
                    status.doubtful = status.doubtful.saturating_add(seal.lines);
                    status.outside.count = status.outside.count.saturating_add(seal.lines);
                    let within = |p: &&Plain| {
                        p.at.file == seal.file && (seal.from..seal.end).contains(&p.at.from)
                    };
                    let line = self.plain.iter().find(within).map_or(0, |p| p.at.line);
                    status.outside.name(&self.names[seal.file], line, None);
                }
            }
        }
        let mut longer = Vec::new();
        for p in std::mem::take(&mut self.plain) {
            let within = |of: &Spans| of.hold(p.at.file, p.at.from, p.at.from + p.at.len);
            let begins = |of: &Spans| of.hold(p.at.file, p.at.from, p.at.from + 1);
            let file = &self.names[p.at.file];
            if within(&seals.before) || within(&seals.half) {
                continue;
            }
            if within(&seals.hold) {
                status.outside.add(file, p.at.line, p.why.as_ref());
                status.sealed.lines += 1;
                if !status.sealed.files.contains(file) {
                    status.sealed.files.insert(file.clone());
                }
            } else if within(&seals.all) {
                // It was counted with its seal.
                status.outside.name(file, p.at.line, p.why.as_ref());
            } else if begins(&seals.hold) && !begins(&seals.half) {
                // A line that somebody wrote on is no new one.
                status.outside.add(file, p.at.line, p.why.as_ref());
                status.doubtful = status.doubtful.saturating_add(1);
                longer.push(p.at);
            } else {
                self.plain.push(p);
            }
        }
        for at in longer {
            let text = "it goes on behind the part of it that was sealed".to_owned();
            self.fault("changed", None, at, text);
        }
    }

    /// The parts that are in no chain and not sealed, one for each row of
    /// lines, and whether it is only half a line.
    pub fn open(&self, part: Part) -> Result<Vec<(Range, bool)>, String> {
        let mut rows: Vec<(Place, u64, bool)> = Vec::new();
        for p in &self.plain {
            match rows.last_mut() {
                Some((row, lines, false))
                    if !p.half && row.file == p.at.file && row.line + *lines == p.at.line =>
                {
                    row.len = p.at.from + p.at.len - row.from;
                    *lines += 1;
                }
                _ => rows.push((p.at, 1, p.half)),
            }
        }
        let seal = |(at, lines, half): (Place, u64, bool)| {
            let file = self.file_of(at).to_owned();
            let bytes = part(&file, at.from, at.len)?.unwrap_or_default();
            let range = Range {
                file,
                from: at.from,
                bytes: at.len,
                lines,
                sha256: super::sha256(&bytes),
            };
            Ok((range, half))
        };
        rows.into_iter().map(seal).collect()
    }

    /// The lines that the next writer has to seal.
    pub fn waits(&self) -> Vec<Waits> {
        let waits = |p: &Plain| Waits {
            file: self.file_of(p.at).to_owned(),
            from: p.at.from,
            bytes: p.at.len,
            line: p.at.line,
        };
        self.plain.iter().map(waits).collect()
    }

    /// Take over what the last writer left to be sealed.
    pub fn expect(&mut self, waits: Vec<Waits>) {
        for w in waits {
            let at = Place {
                file: self.name(&w.file),
                from: w.from,
                len: w.bytes,
                line: w.line,
            };
            match self.resumed {
                true => self.plain.push(Plain {
                    at,
                    why: None,
                    own: None,
                    seen: crate::clock::now(),
                    after: 0,
                    half: false,
                }),
                false => drop(self.known.insert((at.file, at.from))),
            }
        }
    }

    /// Lines of no chain that stand before records of it, in a chain that
    /// was read from its start: somebody put them there.
    fn put_in(&mut self) {
        for p in std::mem::take(&mut self.plain) {
            let last = self.files.get(self.file_of(p.at)).map_or(0, |r| r.number);
            let known = self.resumed || self.known.contains(&(p.at.file, p.at.from));
            if !known && p.after < last {
                let text = "this line was not written through the chain and no record names it";
                self.fault("inserted", Some(p.after + 1), p.at, text.to_owned());
            } else {
                self.plain.push(p);
            }
        }
    }

    /// End the check: nothing more comes.
    pub fn finish(&mut self, part: Part) {
        self.rows(true, part);
        for (w, at) in std::mem::take(&mut self.doubts) {
            let other = |f: &Fork| f.number == w.number && f.hash == w.hash;
            if !self.status.forks.iter().any(other) {
                let text = format!("{} knows another hash of it: {}", w.who, w.hash);
                self.fault("changed", Some(w.number), at, text);
            }
        }
        self.cover();
        self.put_in();
        self.lasts();
        self.status
            .faults
            .sort_by_key(|f| (f.number.unwrap_or(0), f.line));
    }

    /// What those who know a later number say.
    fn lasts(&mut self) {
        let head = self.head.0;
        let mut later = std::mem::take(&mut self.witnesses);
        later.sort_by_key(|w| std::cmp::Reverse(w.number));
        let Some(w) = later.first() else { return };
        let gone = match w.number > head {
            true => format!(
                "the chain ends at number {head}, but {} knows number {}: the records after \
                 {head} were cut off, or lost in a power failure or by a sync",
                w.who, w.number
            ),
            false => format!("{} knows number {}, which is not there", w.who, w.number),
        };
        let (number, kind) = match w.number > head {
            true => (head + 1, "cut at the end"),
            false => (w.number, "missing"),
        };
        if w.number > head {
            self.beyond = Some(w.clone());
        }
        if !self.status.unread.is_empty() {
            return;
        }
        // A gap that was told already.
        let told = |f: &Fault| f.number.is_some_and(|n| n <= w.number) && f.kind == "missing";
        if w.number > head || !self.status.faults.iter().any(told) {
            self.fault(kind, Some(number), self.head_at, gone);
        }
    }

    /// Say of the `keys` records that were read whether they count. `admin`
    /// gives the fingerprint of the administrator's key before a number. A
    /// record that can't be judged is not refused: the chain is not read
    /// then, and whoever asks reads it again.
    pub fn judge(&mut self, admin: sealed::Admin) {
        for (number, named) in std::mem::take(&mut self.named) {
            let chain = self.status.id.as_deref();
            if let Err(why) = self.status.keys.take(number, named, chain, admin) {
                let why = format!("the records' key that number {number} names: {why}");
                if !self.status.unread.contains(&why) {
                    self.status.unread.push(why);
                }
            }
        }
    }

    /// The number and hash that the next record stands behind. A number that
    /// was in use once is not given again.
    pub fn next(&self) -> (u64, Option<String>) {
        match &self.beyond {
            Some(w) if w.number > self.head.0 => (w.number, Some(w.hash.clone())),
            _ if self.head.0 == 0 => (0, None),
            _ => (self.head.0, Some(super::hex(&self.head.1))),
        }
    }

    /// Faults that no break record names.
    pub fn unnamed(&self) -> Vec<&Fault> {
        let named = |f: &&Fault| {
            self.status.breaks.iter().any(|b| {
                f.number.is_some_and(|n| n < b.number)
                    || f.number.is_none() && b.more > 0
                    || b.faults.iter().any(|known| known.same(f))
            })
        };
        self.status.faults.iter().filter(|f| !named(f)).collect()
    }

    /// The records of a fork that no record joins yet.
    pub fn unjoined(&self) -> Vec<Joined> {
        let open = self.status.forks.iter().filter(|f| f.joined.is_none());
        open.map(|f| Joined {
            number: f.number,
            hash: f.hash.clone(),
        })
        .collect()
    }

    /// When the open lines were read first, by file and place.
    pub fn seen(&self) -> BTreeMap<(String, u64), Time> {
        let key = |p: &Plain| (self.file_of(p.at).to_owned(), p.at.from);
        self.plain.iter().map(|p| (key(p), p.seen)).collect()
    }

    /// The same, from a reading before this one.
    pub fn seen_before(&mut self, before: &BTreeMap<(String, u64), Time>) {
        for p in &mut self.plain {
            let key = (self.names[p.at.file].clone(), p.at.from);
            p.seen = before.get(&key).copied().unwrap_or(p.seen);
        }
    }

    /// The state now, with the lines that are not sealed yet. `last`: the
    /// time that the last record names.
    pub fn now(&self, now: Time, last: impl FnOnce() -> Option<Time>) -> Status {
        let mut out = self.status.clone();
        // Before the first record there is no chain to be outside of.
        if self.head.0 == 0 {
            return out;
        }
        out.head = Some((self.head.0, super::hex(&self.head.1)));
        if self.plain.is_empty() {
            return out;
        }
        let last = last();
        for p in &self.plain {
            let file = self.file_of(p.at);
            if p.half {
                out.halves.push(format!("{file} at byte {}", p.at.from));
                continue;
            }
            out.outside.add(file, p.at.line, p.why.as_ref());
            // A line is no younger than the last change of its file. In a file
            // that is written to all the time it can be older: that shows
            // when it was read before, and in its own time. Not in one from
            // before the last record, as a line can be about the past.
            let changed = self.files.get(file).map_or(0, |read| read.changed);
            let changed = DateTime::from_timestamp_nanos(changed.cast_signed());
            let own = p.own.filter(|own| last.is_some_and(|last| *own >= last));
            let new = (now - changed).abs() < PATIENCE
                && now - p.seen < PATIENCE
                && own.is_none_or(|own| now - own < PATIENCE);
            let lines = match new {
                true => &mut out.waiting,
                false => &mut out.late,
            };
            lines.add(file, p.at.line, p.why.as_ref());
        }
        out
    }
}
