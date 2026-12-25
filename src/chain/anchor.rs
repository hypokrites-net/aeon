// SPDX-License-Identifier: BSD-3-Clause
//! Outside notes: the number and hash of the chain's head, kept in files
//! that lie where the person chose, so that an end that was cut off and a
//! chain that was made anew show.
//!
//! A note is one line of JSON, see [`Note`]. Aeon only ever adds lines to
//! such a file; it opens no connection and starts no program for it. The
//! places and what is remembered of each stand in `anchors.json` in the
//! state dir, which is changed only under the chain's lock.
//!
//! A writer claims a place while it has the lock, and a thread adds the line
//! when the lock is free again: so many writers add one line, and a place
//! that does not answer keeps no record waiting.

mod cli;
mod judge;

pub use cli::anchor;
#[cfg(test)]
pub(super) use cli::{add, note_now};
pub(super) use judge::Outside;

use super::lock;
use chrono::{DateTime, Duration as Span, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// The format of a line and its version.
const FORMAT: &str = "aeon-anchor/1";
/// The places, below the state dir.
const SETTINGS: &str = "anchors.json";
/// How often a place gets a line when nothing else was asked for.
const EVERY: u64 = 3600;
/// After an attempt that failed the next one waits this long, or as long as
/// the place's own time when that is shorter.
const AGAIN: u64 = 300;
/// How long a command that is there for the places waits for one.
pub(super) const ANSWER: Duration = Duration::from_secs(10);
/// How long any other command waits at its end for a line that is due.
const LEAVE: Duration = Duration::from_secs(2);
/// The end of a file that is looked at before a line is added.
const TAIL: u64 = 64 << 10;

/// What a line says. It names no path, user, computer, task or agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Note {
    pub format: String,
    /// The `id` of the ledger's `start` record.
    pub ledger: String,
    pub number: u64,
    pub hash: String,
    pub time: String,
}

impl Note {
    pub fn new(ledger: &str, number: u64, hash: &str, now: DateTime<Utc>) -> Self {
        Self {
            format: FORMAT.into(),
            ledger: ledger.into(),
            number,
            hash: hash.into(),
            time: crate::clock::seconds(now),
        }
    }

    fn line(&self) -> io::Result<String> {
        Ok(crate::canonical::to_string(self)?)
    }

    fn same(&self, ledger: &str, number: u64, hash: &str) -> bool {
        self.ledger == ledger && self.number == number && self.hash == hash
    }
}

fn parsed(time: &str) -> Option<DateTime<Utc>> {
    Some(DateTime::parse_from_rfc3339(time).ok()?.to_utc())
}

/// One line of a file of notes.
enum Line {
    Note(Note),
    /// A note in a version of the format that this Aeon does not know.
    Newer,
    /// Half a line, or something else.
    Odd,
}

fn line(bytes: &[u8]) -> Line {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Line::Odd;
    };
    match value["format"].as_str() {
        Some(FORMAT) => match serde_json::from_value::<Note>(value) {
            Ok(note)
                if note.number > 0
                    && super::check::parse_hash(&note.hash).is_some()
                    && parsed(&note.time).is_some() =>
            {
                Line::Note(note)
            }
            _ => Line::Odd,
        },
        Some(other) if other.starts_with("aeon-anchor/") => Line::Newer,
        _ => Line::Odd,
    }
}

/// The lines of a file that say something, with their numbers. The shell of
/// Windows writes what it redirects with two bytes per character: a note is
/// plain ASCII, and no JSON has a zero byte.
fn lines(mut bytes: Vec<u8>) -> Vec<(u64, Line)> {
    bytes.retain(|b| *b != 0);
    let text = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(&bytes);
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
    (1..)
        .zip(text.split(|b| *b == b'\n'))
        .filter(|(_, l)| !l.trim_ascii().is_empty())
        .map(|(n, l)| (n, line(l)))
        .collect()
}

/// A place and what is remembered of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Place {
    pub name: String,
    pub file: PathBuf,
    /// Seconds.
    pub every: u64,
    /// The settings of an account name its folder (`ledger.notes`). Only
    /// while they do is it written to, and only by that account.
    pub settings: bool,
    /// The ledger it was first used for. This stays, whatever comes.
    pub first: Option<String>,
    /// The newest line that Aeon added: which ledger, number, hash and time.
    pub ledger: Option<String>,
    pub number: u64,
    pub hash: String,
    pub time: Option<String>,
    /// Lines that Aeon added for this ledger, and how long the file was then.
    pub lines: u64,
    pub bytes: u64,
    /// The last attempt, and why it failed; it stands here as failed until
    /// it is done, so that one that never ends is known too.
    pub tried: Option<String>,
    pub failed: Option<String>,
}

impl Place {
    /// Whether this account writes to it, whose settings name these `folders`.
    fn ours(&self, folders: &[PathBuf]) -> bool {
        let named = |dir: &Path| folders.iter().any(|f| f == dir);
        !self.settings || self.file.parent().is_some_and(named)
    }

    /// Whether this head is the newest that the place was given.
    fn has(&self, note: &Note) -> bool {
        self.number == note.number
            && self.hash == note.hash
            && self.ledger.as_ref() == Some(&note.ledger)
    }

    fn due(&self, note: &Note, now: DateTime<Utc>) -> bool {
        // A time that is still to come is from a clock that was put back.
        let over = |time: &Option<String>, secs: u64| {
            time.as_deref().and_then(parsed).is_none_or(|t| {
                let gone = now - t;
                gone < Span::zero() || gone.num_seconds() >= secs as i64
            })
        };
        !self.has(note) && over(&self.time, self.every) && over(&self.tried, AGAIN.min(self.every))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    v: u32,
    places: Vec<Place>,
}

/// The places of a state dir. None is no error, a damaged file is one.
pub(super) fn load(root: &Path) -> Result<Vec<Place>, String> {
    let path = root.join(SETTINGS);
    let read = || crate::bounded::read_text(&path, crate::bounded::STATE_MAX);
    let text = match crate::files::while_held(read) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.map_err(|e| format!("{SETTINGS} cannot be read ({e})"))?,
    };
    match serde_json::from_str::<Settings>(&text) {
        Ok(all) if all.v == 1 => Ok(all.places),
        Ok(all) => Err(format!("{SETTINGS} has version {}, not 1", all.v)),
        Err(e) => Err(format!("{SETTINGS} is damaged ({e})")),
    }
}

/// Only with the chain's lock.
fn save(root: &Path, places: Vec<Place>) -> io::Result<()> {
    let text = crate::canonical::to_string_pretty(&Settings { v: 1, places })? + "\n";
    crate::files::replace(&root.join(SETTINGS), text.as_bytes())
}

/// A line to add to a place that was claimed for it.
#[derive(Clone, Debug)]
pub(super) struct Job {
    root: PathBuf,
    place: Place,
    note: Note,
}

#[cfg(test)]
impl Job {
    pub fn file(&self) -> &Path {
        &self.place.file
    }
}

/// The folders that the settings of this account name, when `root` is its own
/// ledger.
fn folders(root: &Path) -> Vec<PathBuf> {
    let settings = crate::settings::here();
    if !settings.has("ledger.notes") {
        return Vec::new();
    }
    let own = crate::store::root();
    match own.is_ok_and(|own| crate::settings::same(&own, root)) {
        true => settings.paths("ledger.notes"),
        false => Vec::new(),
    }
}

/// The places of `root`, with one more for each of these folders that has none
/// yet. Its file has the first letters of the ledger's name, as several may
/// be noted in one folder.
fn known(root: &Path, folders: &[PathBuf], ledger: &str) -> Result<Vec<Place>, String> {
    let mut places = load(root)?;
    let plain = ledger.chars().filter(char::is_ascii_alphanumeric);
    let short: String = plain.take(8).collect();
    for folder in folders {
        if places.iter().any(|p| p.file.parent() == Some(folder)) {
            continue;
        }
        let names = std::iter::once("notes".to_owned()).chain((2..).map(|n| format!("notes-{n}")));
        let mut free = names.filter(|name| !places.iter().any(|p| p.name == *name));
        places.push(Place {
            name: free.next().unwrap_or_default(),
            file: folder.join(format!("aeon-ledger-{short}.jsonl")),
            every: EVERY,
            settings: true,
            ..Default::default()
        });
    }
    Ok(places)
}

/// Claim the places that `wanted` picks. Only with the chain's lock.
fn claim(root: &Path, note: &Note, wanted: impl Fn(&Place) -> bool) -> Result<Vec<Job>, String> {
    let folders = folders(root);
    let mut places = known(root, &folders, &note.ledger)?;
    let mut jobs = Vec::new();
    for place in places.iter_mut().filter(|p| p.ours(&folders) && wanted(p)) {
        jobs.push(Job {
            root: root.to_owned(),
            place: place.clone(),
            note: note.clone(),
        });
        place.tried = Some(note.time.clone());
        place.failed = Some("it did not answer".into());
    }
    if !jobs.is_empty() {
        save(root, places).map_err(|e| format!("{SETTINGS}: {e}"))?;
    }
    Ok(jobs)
}

/// The places whose time has come, claimed. Only with the chain's lock, and
/// after the record is written: nothing here is an error of the record.
pub(super) fn due(root: &Path, note: &Note) -> Vec<Job> {
    let now = parsed(&note.time).unwrap_or_default();
    claim(root, note, |p| p.due(note, now)).unwrap_or_default()
}

/// What came of adding a line.
#[derive(Debug, PartialEq)]
pub(super) struct Added {
    /// False when the head stood there already.
    new: bool,
    /// How long the file is now.
    bytes: u64,
}

/// Add the line. The file is made here only for a folder of the settings that
/// never had one: where another one is gone, its disk is away, or somebody took
/// it, and a new one would hide that.
pub(super) fn put(job: &Job) -> io::Result<Added> {
    let (file, note) = (&job.place.file, &job.note);
    if job.place.settings && job.place.first.is_none() {
        cli::prepare(file)?;
    }
    let len = regular(file)?;
    // An account that may only add cannot read.
    let tail = tail(file, len).ok();
    let known = job.place.has(note) && len >= job.place.bytes;
    let holds = tail.as_ref().is_some_and(|tail| {
        lines(tail.clone()).iter().any(
            |(_, l)| matches!(l, Line::Note(n) if n.same(&note.ledger, note.number, &note.hash)),
        )
    });
    if known || holds {
        return Ok(Added {
            new: false,
            bytes: len,
        });
    }
    let mut text = String::new();
    // Half a line stays by itself. An empty line is passed over.
    if len > 0 && tail.is_none_or(|t| t.last() != Some(&b'\n')) {
        text.push('\n');
    }
    text.push_str(&note.line()?);
    text.push('\n');
    let mut to = File::options().append(true).open(file)?;
    to.write_all(text.as_bytes())?;
    // A full server may say so only now. Some places cannot do this at all.
    match to.sync_data() {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
            ) =>
        {
            return Err(e);
        }
        _ => {}
    }
    Ok(Added {
        new: true,
        bytes: to.metadata()?.len(),
    })
}

/// The length of a file; an error when it is something else, which could
/// keep who opens it waiting.
fn regular(file: &Path) -> io::Result<u64> {
    let meta = fs::metadata(file)?;
    match meta.is_file() {
        true => Ok(meta.len()),
        false => Err(io::Error::other("it is not a file")),
    }
}

fn tail(file: &Path, len: u64) -> io::Result<Vec<u8>> {
    let mut from = File::open(file)?;
    from.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
    let mut out = Vec::new();
    from.take(TAIL).read_to_end(&mut out)?;
    Ok(out)
}

/// Remember what came of it.
fn finish(job: &Job, result: Result<Added, String>) {
    // A state dir that was removed in the meantime is not made again.
    if !job.root.join(SETTINGS).is_file() {
        return;
    }
    let Ok(_held) = lock::take(&job.root, ANSWER) else {
        return;
    };
    let Ok(mut places) = load(&job.root) else {
        return;
    };
    let same = |p: &&mut Place| p.name == job.place.name && p.file == job.place.file;
    let Some(place) = places.iter_mut().find(same) else {
        return;
    };
    match result {
        Err(why) => place.failed = Some(why),
        Ok(added) => {
            let note = &job.note;
            place.failed = None;
            place.first.get_or_insert_with(|| note.ledger.clone());
            if place.ledger.as_ref() != Some(&note.ledger) {
                place.ledger = Some(note.ledger.clone());
                (place.lines, place.number, place.time) = (0, 0, None);
            }
            // One that waited long may end after a newer one. And a head that
            // stood there already keeps the time it was noted at.
            let alone = place.time == job.place.time;
            if (alone || place.number < note.number) && !(place.has(note) && !added.new) {
                place.number = note.number;
                place.hash = note.hash.clone();
                place.time = Some(note.time.clone());
            }
            place.lines += u64::from(added.new);
            place.bytes = added.bytes;
        }
    }
    let _ = save(&job.root, places);
}

/// The places that a thread of this process is adding a line to.
static BUSY: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
static DONE: Condvar = Condvar::new();

fn busy() -> std::sync::MutexGuard<'static, Vec<(PathBuf, String)>> {
    BUSY.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes its place out of [`BUSY`], also after a panic.
struct Working(PathBuf, String);

impl Drop for Working {
    fn drop(&mut self) {
        busy().retain(|(root, name)| (root, name) != (&self.0, &self.1));
        DONE.notify_all();
    }
}

/// Add the lines, each on a thread of its own, and wait for none of them.
pub(super) fn start(jobs: Vec<Job>, put: fn(&Job) -> io::Result<Added>) {
    for job in jobs {
        let key = (job.root.clone(), job.place.name.clone());
        {
            let mut busy = busy();
            // One that still waits for an answer is enough.
            if busy.contains(&key) {
                continue;
            }
            busy.push(key.clone());
        }
        let working = Working(key.0, key.1);
        // Where no thread can be had the closure is dropped, and `working`.
        let _ = std::thread::Builder::new()
            .name("aeon-anchor".into())
            .spawn(move || {
                let _working = working;
                finish(&job, put(&job).map_err(|e| e.to_string()));
            });
    }
}

/// Wait until no place of `root`, or of any, is being written to.
pub(super) fn wait(root: Option<&Path>, limit: Duration) -> bool {
    let of = |all: &mut Vec<(PathBuf, String)>| {
        all.iter()
            .any(|(is, _)| root.is_none_or(|root| is.as_path() == root))
    };
    let (_busy, late) = DONE
        .wait_timeout_while(busy(), limit, of)
        .unwrap_or_else(|e| e.into_inner());
    !late.timed_out()
}

/// The end of a command: give a line that is on its way a moment.
pub fn leave() {
    wait(None, LEAVE);
}
