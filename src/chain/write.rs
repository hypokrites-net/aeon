// SPDX-License-Identifier: BSD-3-Clause
//! The one way into the ledger. A record is written also when something is
//! wrong with the chain: then with a record before it that names the fault,
//! and when even that cannot be done, as a line that says why it is outside.

use super::anchor::{self, Job};
use super::check::Range;
use super::follow::{ARCHIVE, Grown, Note, Watch};
use super::{
    BREAK, DOMAIN, EVENT, HALF, JOIN, Log, MARK, OUTSIDE, START, ZERO, lock, sealed, strip,
};
use crate::ledger::source;
use serde_json::{Map, Value, json};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// A writer holds the lock for a few milliseconds, longer only when it seals
/// a large folder.
const WAIT: Duration = Duration::from_secs(30);
/// Faults a break record names; more are only counted.
const NAMED: usize = 10;
/// Why nothing is written to an encrypted ledger whose key is not known.
const UNKNOWN_KEY: &str = "the ledger is encrypted and nothing here says with which key: \
     the record was not written, as it would stand there in the clear";
/// What is said of a record that names a key and can't take its place.
const NOT_NAMED: &str = "the record that names a records' key was not written";
/// Why the chain takes no record while it names fewer keys than were in use.
const OLDER_KEY: &str = "the records name an older key than the last writer locked with: \
     a record that named the newer one is gone";

/// Why the last record of this process is outside the chain, once.
static SAID: Mutex<Option<String>> = Mutex::new(None);

/// Something to tell the user when the command is done.
pub fn said() -> Option<String> {
    SAID.lock().unwrap_or_else(|e| e.into_inner()).take()
}

enum Stop {
    /// The chain cannot take it: write it without.
    Chain(String),
    /// The record itself cannot be written.
    Write(io::Error),
}

/// Signs a record whose place in the chain is known. It runs under the lock:
/// it asks nobody and has a time limit of its own.
pub(crate) type Sign<'a> = &'a dyn Fn(&str) -> Result<String, String>;

/// Write one record to `log` of the state dir `root`.
pub(crate) fn append(root: &Path, log: Log, event: Map<String, Value>) -> io::Result<()> {
    append_within(root, log, event, WAIT, None)
}

/// [`append`] with a signature of the record in its place. When there is
/// none in time, the record says so.
pub(crate) fn append_signed(
    root: &Path,
    log: Log,
    event: Map<String, Value>,
    sign: Sign,
) -> io::Result<()> {
    append_within(root, log, event, WAIT, Some(sign))
}

/// Begin the chain of `root`, unless it is there: a statement names the chain
/// it is made for.
pub(crate) fn begin(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root).map_err(|e| crate::files::at(root, e))?;
    let _held = lock::take(root, WAIT).map_err(io::Error::other)?;
    let said = |stop| match stop {
        Stop::Chain(why) => io::Error::other(why),
        Stop::Write(e) => e,
    };
    let mut writer = ready(root, Log::Events, false).map_err(said)?;
    if !writer.lost && writer.watch.checker.unnamed().is_empty() {
        writer.watch.save()?;
    }
    writer.lost = false;
    Ok(())
}

/// Seal what waits for the next record. Nothing is written when nothing waits
/// or there is no chain. An error says why it is not known or not done.
pub(crate) fn seal(root: &Path) -> Result<(), String> {
    let status = super::status(root);
    match status.unread.first() {
        Some(why) if status.head.is_none() && Note::load(root).is_some() => Err(why.clone()),
        _ if status.unsealed() > 0 => begin(root).map_err(|e| e.to_string()),
        _ => Ok(()),
    }
}

pub(super) fn append_within(
    root: &Path,
    log: Log,
    mut event: Map<String, Value>,
    wait: Duration,
    sign: Option<Sign>,
) -> io::Result<()> {
    strip(&mut event);
    crate::tools::stamp(root, &mut event);
    // What was signed already names the host it was signed on.
    if !event.contains_key("sig") {
        crate::host::due(root);
    }
    fs::create_dir_all(root).map_err(|e| crate::files::at(root, e))?;
    let done = match lock::take(root, wait) {
        Ok(_held) => chained(root, log, &event, sign),
        Err(why) => Err(Stop::Chain(why)),
    };
    let why = match done {
        // The lock is free again: a place that is slow holds up nobody.
        Ok(jobs) => {
            anchor::start(jobs, anchor::put);
            return Ok(());
        }
        Err(Stop::Write(e)) => return Err(e),
        Err(Stop::Chain(why)) => why,
    };
    // A record that names a key counts in its place in the chain, or is not
    // written: left outside, anybody could put it into the chain later.
    if sealed::is_keys(&event) {
        return Err(io::Error::other(format!("{NOT_NAMED}: {why}")));
    }
    crate::host::stamp(root, &mut event);
    event.insert("lmchain".into(), format!("none: {why}").into());
    // What an encrypted ledger can't lock, it does not take.
    let (log, event) = match super::follow::noted_key(root) {
        Some(set) => (Log::Sealed, sealed::lock(&set, log, event)),
        None if source::has_log(root, Log::Sealed) => (log, Err(UNKNOWN_KEY.into())),
        None => (log, Ok(event)),
    };
    let event = event.map_err(|e| io::Error::other(format!("{e}; and {why}")))?;
    let line = crate::canonical::to_string(&event).map_err(io::Error::other)?;
    source::add(root, log, &line)?;
    *SAID.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(format!("recorded, but outside the ledger's chain: {why}"));
    Ok(())
}

/// A writer that stands behind the last record, with what others left sealed.
/// `names`: it is there to write a record that names a records' key.
fn ready(root: &Path, log: Log, names: bool) -> Result<Writer<'_>, Stop> {
    // The reason stands in the record: it names no folder of the user.
    let here = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
    let stop = |e: io::Error| Stop::Chain(e.to_string().replace(&here, ""));
    // Made now, a file shows whether others see it too. Of an encrypted
    // ledger that is the file of its locked records: which other files there
    // are would tell what was recorded.
    // Read once: on some systems opening a file is what a record costs most.
    let noted = super::follow::noted_key(root).map(|set| set.number);
    let locked = noted.is_some() || source::has_log(root, Log::Sealed);
    let log = match locked {
        true => Log::Sealed,
        false => log,
    };
    for log in [log, Log::Events] {
        source::made(root, log).map_err(stop)?;
    }
    let mut writer = match Watch::resume(root) {
        Some(watch) => Writer {
            root,
            watch,
            lost: false,
        },
        None => Writer {
            root,
            watch: Watch::full(
                root,
                true,
                super::index::witness(root).into_iter().collect(),
            )
            .map_err(stop)?,
            lost: false,
        },
    };
    // The numbers it holds are not known: none may be given a second time.
    let unread = &writer.watch.checker.status.unread;
    if let Some(why) = unread.iter().find(|u| !u.starts_with(ARCHIVE)) {
        return Err(Stop::Chain(why.clone()));
    }
    // The last writer locked with a newer key than the records name now: the
    // record that named it was cut off, or is not here yet. Nothing is locked
    // with an older key then; only a record that names one anew gets by.
    let counted = writer.watch.checker.status.keys.last();
    let counted = counted.map_or(0, |set| set.number);
    if noted.unwrap_or(0) > counted && !names {
        return Err(Stop::Chain(OLDER_KEY.into()));
    }
    match writer.watch.checker.next().0 == 0 {
        true => writer.start(),
        false => writer.repair(),
    }
    .map_err(stop)?;
    Ok(writer)
}

fn chained(
    root: &Path,
    log: Log,
    event: &Map<String, Value>,
    sign: Option<Sign>,
) -> Result<Vec<Job>, Stop> {
    let mut writer = ready(root, log, sealed::is_keys(event))?;
    writer.put(log, event.clone(), sign).map_err(Stop::Write)?;
    // An Aeon from before the chain has no lock: its line may stand between.
    if !writer.lost
        && writer.repair().is_ok()
        && !writer.lost
        && writer.watch.checker.unnamed().is_empty()
        && writer.watch.checker.unjoined().is_empty()
    {
        let _ = writer.watch.save();
    }
    let checker = &writer.watch.checker;
    Ok(match &checker.status.id {
        Some(id) if !writer.lost => {
            let hash = super::hex(&checker.head.1);
            let note = anchor::Note::new(id, checker.head.0, &hash, crate::clock::now());
            anchor::due(root, &note)
        }
        _ => Vec::new(),
    })
}

struct Writer<'a> {
    root: &'a Path,
    watch: Watch,
    /// What was written could not be read back as it should.
    lost: bool,
}

impl Writer<'_> {
    fn own(&mut self, what: &str, mut fields: Value) -> io::Result<()> {
        fields["event"] = json!(EVENT);
        fields["what"] = json!(what);
        // What stands in the clear in an encrypted ledger tells the second.
        fields["ts"] = json!(match self.watch.checker.status.keys.none() {
            true => crate::clock::stamp(),
            false => crate::clock::seconds(crate::clock::now()),
        });
        fields["aeon"] = json!(env!("CARGO_PKG_VERSION"));
        // Two systems may write the same one in the same millisecond: they
        // are two records, not one that was copied.
        fields["nonce"] = json!(super::name());
        if let Value::Object(map) = fields {
            self.put_as(Log::Records, map, None, true)?;
        }
        // The next number is not known then.
        match self.lost {
            true => Err(io::Error::other("the records changed while they were read")),
            false => Ok(()),
        }
    }

    /// The first record: every file as it is now.
    fn start(&mut self) -> io::Result<()> {
        let texts = std::mem::take(&mut self.watch.texts);
        let files: Vec<Range> = texts
            .iter()
            .filter(|(_, text)| !text.is_empty())
            .map(|(name, text)| Range {
                file: name.clone(),
                from: 0,
                bytes: text.len() as u64,
                lines: text
                    .split(|b| *b == b'\n')
                    .filter(|l| !l.is_empty())
                    .count() as u64,
                sha256: super::sha256(text),
            })
            .collect();
        drop(texts);
        let unread = self.watch.checker.status.unread.clone();
        let id = super::name();
        self.own(START, json!({"id": id, "files": files, "unread": unread}))
    }

    /// Name what is wrong and seal what others wrote, once: a line that comes
    /// in the meantime is kept in the note, and the next writer seals it.
    fn repair(&mut self) -> io::Result<()> {
        // What was added shows only that something is wrong, not always what.
        if self.watch.followed && !self.watch.checker.unnamed().is_empty() {
            let others = super::index::witness(self.root).into_iter().collect();
            let again = Watch::full(self.root, true, others)?;
            if again.checker.status.unread.is_empty() {
                self.watch = again;
            }
        }
        let checker = &self.watch.checker;
        let faults: Vec<_> = checker.unnamed().into_iter().cloned().collect();
        let joins = checker.unjoined();
        let part = self.watch.part_on_disk();
        let open = checker.open(&part).map_err(io::Error::other)?;
        if !faults.is_empty() {
            let more =
                faults.len().saturating_sub(NAMED) as u64 + self.watch.checker.status.more_faults;
            let id = self.watch.checker.status.id.clone();
            let named = &faults[..faults.len().min(NAMED)];
            self.own(BREAK, json!({"faults": named, "more": more, "id": id}))?;
        }
        if !joins.is_empty() {
            self.own(JOIN, json!({"joins": joins}))?;
        }
        for (what, half) in [(OUTSIDE, false), (HALF, true)] {
            let files: Vec<_> = open
                .iter()
                .filter(|(_, is)| *is == half)
                .map(|(range, _)| range)
                .collect();
            if !files.is_empty() {
                self.own(what, json!({"files": files}))?;
            }
        }
        Ok(())
    }

    /// Write one record behind the last one.
    fn put(&mut self, log: Log, event: Map<String, Value>, sign: Option<Sign>) -> io::Result<()> {
        self.put_as(log, event, sign, false)
    }

    /// [`Self::put`]. `own`: the chain's own record, which says nothing of
    /// what was recorded and is read without a key.
    fn put_as(
        &mut self,
        log: Log,
        mut event: Map<String, Value>,
        sign: Option<Sign>,
        own: bool,
    ) -> io::Result<()> {
        let (number, prev) = self.watch.checker.next();
        crate::host::stamp(self.root, &mut event);
        event.insert("lmchain".into(), MARK.into());
        event.insert("lmseq".into(), (number + 1).into());
        event.insert("lmprev".into(), prev.unwrap_or_else(|| ZERO.into()).into());
        // In an encrypted ledger the hash and the signature are of the locked
        // line: locked first. A record that names a key is read without one,
        // and stands in the clear when it is whole in itself.
        let names = match own || !sealed::is_keys(&event) {
            true => None,
            false => sealed::named_in(&event).ok(),
        };
        let clear = own || names.is_some();
        // The first key of a ledger: whether its record counts decides where
        // it is written. When that can't be told now, it is not written.
        let first = match names {
            Some(named) if self.watch.checker.status.keys.none() => {
                let counts = self.watch.counts(number + 1, named);
                counts.map_err(|why| io::Error::other(format!("{NOT_NAMED}: {why}")))?
            }
            _ => false,
        };
        let (log, mut event) = match self.watch.checker.status.keys.last() {
            Some(_) if clear => (Log::Sealed, event),
            Some(set) => {
                let locked = sealed::lock(set, log, event).map_err(io::Error::other)?;
                (Log::Sealed, locked)
            }
            // Its keys do not count, or were taken away: nothing more is
            // written there in the clear.
            None if !clear && source::has_log(self.root, Log::Sealed) => {
                return Err(io::Error::other(UNKNOWN_KEY));
            }
            // The first key: with its record the file of the locked records
            // is there, and who can't ask the chain sees by it that nothing
            // more is written in the clear.
            None if first => (Log::Sealed, event),
            None => (log, event),
        };
        let mut text = crate::canonical::to_string(&event).map_err(io::Error::other)?;
        if let Some(sign) = sign {
            let made = sign(&text).unwrap_or_else(|why| format!("none: {why}"));
            event.insert("lmsig".into(), made.into());
            text = crate::canonical::to_string(&event).map_err(io::Error::other)?;
        }
        let hash = super::sha256(&[DOMAIN, text.as_bytes()].concat());
        event.insert("lmhash".into(), hash.clone().into());
        let line = crate::canonical::to_string(&event).map_err(io::Error::other)?;
        // A power failure must not lose a record and keep one after it.
        let before = self.watch.checker.file_of(self.watch.checker.head_at);
        if !before.is_empty() && before != log.name() {
            let _ = source::flush(self.root, before);
        }
        source::add(self.root, log, &line)?;
        let grown = self.watch.grow(true, true);
        self.lost |= !matches!(grown, Ok(Grown::On));
        Ok(())
    }
}
