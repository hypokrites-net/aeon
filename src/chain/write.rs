// SPDX-License-Identifier: BSD-3-Clause
//! The one way into the ledger. A record is written also when something is
//! wrong with the chain: then with a record before it that names the fault,
//! and when even that cannot be done, as a line that says why it is outside.

use super::anchor::{self, Job};
use super::check::Range;
use super::follow::{ARCHIVE, Grown, Note, Watch};
use super::{BREAK, DOMAIN, EVENT, HALF, JOIN, Log, MARK, OUTSIDE, START, ZERO, lock, strip};
use serde_json::{Map, Value, json};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// A writer holds the lock for a few milliseconds, longer only when it seals
/// a large folder.
const WAIT: Duration = Duration::from_secs(30);
/// Faults a break record names; more are only counted.
const NAMED: usize = 10;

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
    let mut writer = ready(root, Log::Events).map_err(said)?;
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
    let path = root.join(log.name());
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
    crate::host::stamp(root, &mut event);
    event.insert("lmchain".into(), format!("none: {why}").into());
    let line = crate::canonical::to_string(&event).map_err(io::Error::other)?;
    write(&path, &line)?;
    *SAID.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(format!("recorded, but outside the ledger's chain: {why}"));
    Ok(())
}

/// A writer that stands behind the last record, with what others left sealed.
fn ready(root: &Path, log: Log) -> Result<Writer<'_>, Stop> {
    // The reason stands in the record: it names no folder of the user.
    let here = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
    let stop = |e: io::Error| Stop::Chain(e.to_string().replace(&here, ""));
    // Made now, a file shows whether others see it too.
    for log in [log, Log::Events] {
        lock::open(&root.join(log.name())).map_err(stop)?;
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
    let mut writer = ready(root, log)?;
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
        fields["ts"] = json!(crate::clock::stamp());
        fields["aeon"] = json!(env!("CARGO_PKG_VERSION"));
        // Two systems may write the same one in the same millisecond: they
        // are two records, not one that was copied.
        fields["nonce"] = json!(super::name());
        if let Value::Object(map) = fields {
            self.put(Log::Records, map, None)?;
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
    fn put(
        &mut self,
        log: Log,
        mut event: Map<String, Value>,
        sign: Option<Sign>,
    ) -> io::Result<()> {
        let (number, prev) = self.watch.checker.next();
        crate::host::stamp(self.root, &mut event);
        event.insert("lmchain".into(), MARK.into());
        event.insert("lmseq".into(), (number + 1).into());
        event.insert("lmprev".into(), prev.unwrap_or_else(|| ZERO.into()).into());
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
            let file = File::options().write(true).open(self.root.join(before));
            let _ = file.and_then(|f| f.sync_data());
        }
        write(&self.root.join(log.name()), &line)?;
        let grown = self.watch.grow(true, true);
        self.lost |= !matches!(grown, Ok(Grown::On));
        Ok(())
    }
}

/// Add one line, in one write. Half a line at the end stays by itself.
fn write(path: &Path, line: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| crate::files::at(dir, e))?;
    }
    let add = || -> io::Result<()> {
        let mut file = File::options()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;
        let mut text = String::with_capacity(line.len() + 2);
        if file.metadata()?.len() > 0 {
            let mut last = [0];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                text.push('\n');
            }
        }
        text.push_str(line);
        text.push('\n');
        file.write_all(text.as_bytes())
    };
    add().map_err(|e| crate::files::at(path, e))
}
