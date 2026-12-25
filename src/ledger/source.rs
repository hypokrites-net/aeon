// SPDX-License-Identifier: BSD-3-Clause
//! The one door to the ledger. What Aeon records lies in the event log, in
//! `records/` with its archive, and in records.db, which is made from them. No
//! other code opens these files: how they stand on the disk is known here
//! alone, and `tests/ledger_door.rs` fails when somebody goes around it.
//!
//! Everything is asked for by the state dir `root`. Who wants to know what was
//! recorded gets it as texts ([`records`], [`events`]) or as tables ([`db`]).
//! Only the chain ([`crate::chain`]), which makes and checks each line as it
//! stands in its file, and the live view of who writes how much take the files
//! as they are ([`raw`], [`sizes`]).
//!
//! The records of an encrypted ledger are locked, all in one file. Who has a
//! key reads them here as ever: each in the text of the file that it was
//! written for, behind what stands there in the clear ([`open`]). Who has
//! none is told that the ledger is locked. The chain alone needs no key.

mod open;
pub(super) mod pack;

use crate::bounded::JSONL_MAX;
use crate::chain::{Log, Outer};
use crate::files::{at, while_held};
use crate::seal::readers::Ring;
use crate::store::kept::Stamp;
use crate::store::{ledger_db, ledger_db_building, ledger_dir};
use flate2::bufread::GzDecoder;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Why the ledger cannot be read. Without all of it nobody can say which runs
/// count, so this stops a command; it is never taken for an empty ledger.
#[derive(Debug, Clone, PartialEq)]
pub struct Unread(pub String);

impl From<Unread> for String {
    fn from(why: Unread) -> Self {
        why.0
    }
}

impl From<Unread> for io::Error {
    fn from(why: Unread) -> Self {
        Self::other(why.0)
    }
}

/// Where something is, for a message: nobody opens it by this.
pub(crate) struct Place(PathBuf);

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

// ------------------------------------------------------- locked records

/// Read the encrypted ledger of `root` with these keys from now on: for a key
/// that was handed over. This computer's own key is found without it.
pub fn unlocked(root: &Path, ring: Ring) {
    open::unlocked(root, ring);
}

/// The records of an encrypted ledger, opened. None while `root` has none.
fn sealed(root: &Path) -> Result<Option<Arc<open::Texts>>, String> {
    open::sealed(root, &Log::Sealed.path(root))
}

/// Why the records of `root` can't be read here though they are there: the
/// ledger is encrypted, and this computer has no key that opens it.
pub(crate) fn shut(root: &Path) -> Option<String> {
    sealed(root).err()
}

/// What the machine's signature of `record` covers, when it was read out of
/// an encrypted ledger: the line as it stands there, locked.
pub(crate) fn signed(record: &Value) -> Option<String> {
    open::signed(record)
}

/// What a file says, with the records behind it that are locked for it.
fn whole(mut clear: String, locked: &str) -> String {
    if !(clear.is_empty() || locked.is_empty() || clear.ends_with('\n')) {
        clear.push('\n');
    }
    clear + locked
}

/// The file of `log` as it is read where records are locked for it: what
/// stands there in the clear, and they. None where none are.
fn with_locked(root: &Path, log: Log) -> io::Result<Option<String>> {
    let texts = sealed(root).map_err(io::Error::other)?;
    let Some(locked) = texts.as_ref().and_then(|texts| texts.get(log.name())) else {
        return Ok(None);
    };
    let clear = match read_log(&log.path(root)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        read => read?,
    };
    Ok(Some(whole(clear, locked)))
}

/// A file of the ledger as it is read: itself, or with what is locked for it.
enum Text {
    File(File),
    Whole(Cursor<Vec<u8>>),
}

impl Read for Text {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(to),
            Self::Whole(text) => text.read(to),
        }
    }
}

impl Seek for Text {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(to),
            Self::Whole(text) => text.seek(to),
        }
    }
}

// --------------------------------------------------------------- records

/// Where the records are.
pub(crate) fn place(root: &Path) -> Place {
    Place(ledger_dir(root))
}

/// Whether there is a folder for records, with or without any in it.
pub(crate) fn has_records(root: &Path) -> bool {
    ledger_dir(root).is_dir()
}

/// Whether anything of a ledger is in this folder.
pub(crate) fn begun(root: &Path) -> bool {
    let own = [
        Log::Events.path(root),
        Log::Sealed.path(root),
        ledger_dir(root),
        ledger_db(root),
    ];
    own.iter().any(|path| path.exists())
}

/// Tells the records, live, packed and locked, from themselves after a
/// change.
pub(crate) fn stamp(root: &Path) -> Stamp {
    let dir = ledger_dir(root);
    let entries = [dir.join("archive"), dir].map(fs::read_dir);
    let entries = entries.into_iter().flatten().flatten().flatten();
    let mut files: Vec<_> = entries.map(|e| e.path()).collect();
    files.sort();
    files.push(Log::Sealed.path(root));
    Stamp::of(files)
}

/// Make the folder for records, unless it is there.
pub(crate) fn make_records(root: &Path) -> Result<(), String> {
    let dir = ledger_dir(root);
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Every record: file names and texts, packed files like live ones. None
/// while there is no folder for them; a file that cannot be read is an error,
/// never a gap.
pub(crate) fn records(root: &Path) -> Result<Vec<(String, String)>, Unread> {
    match ledger_dir(root).try_exists() {
        Ok(false) => Ok(Vec::new()),
        _ => all(root).map_err(Unread),
    }
}

/// [`records`] for who cannot do without the folder: an error when there is
/// none.
pub(crate) fn all(root: &Path) -> Result<Vec<(String, String)>, String> {
    folder(&ledger_dir(root))
}

/// [`records`] without the files that cannot be read, for a view of the
/// newest readings: one bad file must not hide the others.
pub(crate) fn readable(root: &Path) -> Vec<(String, String)> {
    let dir = ledger_dir(root);
    gather(&dir, JSONL_MAX, ARCHIVE_MAX, |_| Ok(())).unwrap_or_default()
}

/// The records in a folder that somebody names: every member of
/// DIR/archive/*.jsonl.gz and every DIR/*.jsonl, by file name. A live file
/// may extend an archived copy after an interruption. Refuse divergent
/// copies instead of silently discarding records from either one.
pub(crate) fn folder(dir: &Path) -> Result<Vec<(String, String)>, String> {
    gather(dir, JSONL_MAX, ARCHIVE_MAX, Err)
}

/// A file of records that somebody names, wherever it is. Locked records are
/// read in their ledger only: a file of them is refused, so that nobody
/// takes them for no records.
pub fn file(path: &Path) -> io::Result<impl Read + use<>> {
    let mut lines = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line)? > 0 {
        if std::str::from_utf8(&line).is_ok_and(|line| Outer::read(line).is_some()) {
            return Err(io::Error::other(
                "its records are locked: they are read in their ledger, with a reader's key",
            ));
        }
        line.clear();
    }
    File::open(path)
}

/// Largest decompressed size of all members of one archive together.
const ARCHIVE_MAX: u64 = 4 * JSONL_MAX;

/// Every gzip member of an archive as (file name from the header, bytes).
/// A member that expands past [`JSONL_MAX`], or members past [`ARCHIVE_MAX`]
/// together, are refused, never truncated.
pub fn members(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    members_within(path, JSONL_MAX, ARCHIVE_MAX)
}

fn members_within(
    path: &Path,
    member_max: u64,
    total_max: u64,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let err = |e: io::Error| format!("{}: {e}", path.display());
    let mut reader = BufReader::new(File::open(path).map_err(err)?);
    let mut out = Vec::new();
    let mut total = 0u64;
    while !reader.fill_buf().map_err(err)?.is_empty() {
        let mut dec = GzDecoder::new(reader);
        let mut bytes = Vec::new();
        // Read one byte past the limit so an oversize member is seen.
        (&mut dec)
            .take(member_max + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        let name = dec
            .header()
            .and_then(|h| h.filename())
            .and_then(|n| std::str::from_utf8(n).ok())
            .map(str::to_owned)
            .ok_or_else(|| format!("{}: a member has no file name", path.display()))?;
        if bytes.len() as u64 > member_max {
            return Err(format!(
                "{}: member {name} expands past {member_max} bytes",
                path.display()
            ));
        }
        total += bytes.len() as u64;
        if total > total_max {
            return Err(format!(
                "{}: members expand past {total_max} bytes at {name}",
                path.display()
            ));
        }
        if out.iter().any(|(n, _)| n == &name) {
            return Err(format!("{}: duplicate member {name}", path.display()));
        }
        out.push((name, bytes));
        reader = dec.into_inner();
    }
    if out.is_empty() {
        return Err(format!("{}: empty archive", path.display()));
    }
    Ok(out)
}

/// `failed` says whether to go on without a file that cannot be read.
fn gather(
    dir: &Path,
    member_max: u64,
    archive_max: u64,
    failed: impl Fn(String) -> Result<(), String>,
) -> Result<Vec<(String, String)>, String> {
    let mut out = clear(dir, member_max, archive_max, &failed)?;
    // The records of an encrypted ledger lie beside the folder, locked.
    let root = dir.parent().filter(|root| ledger_dir(root) == dir);
    let locked = match root.map(sealed) {
        Some(Err(why)) => failed(why).map(|()| None)?,
        Some(Ok(locked)) => locked,
        None => None,
    };
    for (log, locked) in locked.iter().flat_map(|texts| texts.iter()) {
        if let Some(name) = log.strip_prefix("records/") {
            let text = out.entry(name.to_owned()).or_default();
            *text = whole(std::mem::take(text), locked);
        }
    }
    Ok(out.into_iter().collect())
}

/// What stands in the folder in the clear.
fn clear(
    dir: &Path,
    member_max: u64,
    archive_max: u64,
    failed: &impl Fn(String) -> Result<(), String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    // Read live first: a concurrent rollover publishes before unlinking.
    for path in list(dir, ".jsonl")? {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        match read_log(&path) {
            Ok(text) => drop(out.insert(name, text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {} // just packed
            Err(e) => failed(format!("{}: {e}", path.display()))?,
        }
    }
    let arch = dir.join("archive");
    if !arch.try_exists().map_err(|e| e.to_string())? {
        return Ok(out);
    }
    for path in list(&arch, ".jsonl.gz")? {
        let members = match members_within(&path, member_max, archive_max) {
            Ok(members) => members,
            Err(why) => {
                failed(why)?;
                continue;
            }
        };
        for (name, bytes) in members {
            let text = decode(bytes);
            match out.get(&name) {
                Some(live) if live.starts_with(&text) => {}
                Some(_) => failed(format!("{}: conflicting copies of {name}", path.display()))?,
                None => drop(out.insert(name, text)),
            }
        }
    }
    Ok(out)
}

fn list(dir: &Path, suffix: &str) -> Result<Vec<PathBuf>, String> {
    let err = |e: io::Error| format!("{}: {e}", dir.display());
    let mut v = Vec::new();
    for entry in fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        if entry.file_name().to_string_lossy().ends_with(suffix) {
            v.push(entry.path());
        }
    }
    v.sort();
    Ok(v)
}

/// A log of the ledger, whatever its size: it only grows, and what was
/// written must stay readable.
fn read_log(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(decode(bytes))
}

/// Bytes that are not UTF-8 become as many that JSON does not allow: their
/// line is no record, and every other line stays one and keeps its place.
fn decode(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| {
        let mut text = String::new();
        for part in e.as_bytes().utf8_chunks() {
            text += part.valid();
            text.extend(part.invalid().iter().map(|_| '\u{1}'));
        }
        text
    })
}

/// A file of records that is not packed: it may still grow.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Live {
    /// Its name below the state dir, as the chain gives it.
    pub name: String,
    pub len: u64,
    /// The file, or the folder of them all, is a link to another place.
    pub linked: bool,
    changed: Option<SystemTime>,
    path: PathBuf,
    /// The records of an encrypted ledger that are locked for it: they are
    /// read behind what stands in the file.
    locked: Option<Arc<open::Texts>>,
}

impl Live {
    pub fn open(&self) -> io::Result<impl Read + Seek + use<>> {
        let locked = self.locked.as_ref();
        let Some(locked) = locked.and_then(|texts| texts.get(self.name.as_str())) else {
            return File::open(&self.path).map(Text::File);
        };
        let clear = match read_log(&self.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            read => read?,
        };
        Ok(Text::Whole(Cursor::new(whole(clear, locked).into_bytes())))
    }
}

/// The files of records that are not packed, by name. None while there is no
/// folder for them.
pub(crate) fn live(root: &Path) -> io::Result<Vec<Live>> {
    let dir = ledger_dir(root);
    let entries = match fs::read_dir(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        found => found.map_err(|e| at(&dir, e))?,
    };
    let linked = !dir.symlink_metadata().is_ok_and(|m| m.is_dir());
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| at(&dir, e))?;
        let (path, name) = (entry.path(), entry.file_name());
        let name = format!("records/{}", name.to_string_lossy());
        if !name.ends_with(".jsonl") {
            continue;
        }
        // Windows directory entries can lag while a writer holds the file open.
        let link = entry.file_type().is_ok_and(|t| t.is_symlink());
        let meta = match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue, // just packed
            // It leads to a place that is closed, or nowhere.
            Err(_) if link => continue,
            found => found.map_err(|e| at(&path, e))?,
        };
        if meta.is_file() {
            out.push(Live {
                name,
                len: meta.len(),
                linked: linked || link,
                changed: meta.modified().ok(),
                path,
                locked: None,
            });
        }
    }
    locked_live(root, &mut out)?;
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Give the files of records what is locked for them, and name those that
/// are there only locked.
fn locked_live(root: &Path, out: &mut Vec<Live>) -> io::Result<()> {
    let Some(texts) = sealed(root).map_err(io::Error::other)? else {
        return Ok(());
    };
    let of_records = |(log, _): &(&&str, &String)| log.starts_with("records/");
    for (log, locked) in texts.iter().filter(of_records) {
        let at = out.iter().position(|file| file.name == *log);
        let at = at.unwrap_or_else(|| {
            out.push(Live {
                name: (*log).to_owned(),
                len: 0,
                linked: false,
                changed: None,
                path: root.join(log),
                locked: None,
            });
            out.len() - 1
        });
        let file = &mut out[at];
        // As long as it is read: a last line without an end gets one.
        let ends = file.len == 0 || ends_line(&file.path);
        file.len += locked.len() as u64 + u64::from(!ends);
        file.locked = Some(texts.clone());
    }
    Ok(())
}

/// Whether the last line of a file has its end.
fn ends_line(path: &Path) -> bool {
    let last = || -> io::Result<[u8; 1]> {
        let mut file = File::open(path)?;
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        Ok(last)
    };
    last().is_ok_and(|last| last == *b"\n")
}

// ---------------------------------------------------- the files as they are

/// A file that is not packed.
pub(crate) struct Raw(PathBuf);

impl Raw {
    pub fn open(&self) -> io::Result<File> {
        File::open(&self.0)
    }

    pub fn meta(&self) -> io::Result<Metadata> {
        fs::metadata(&self.0)
    }

    /// Where it really is, behind every link.
    pub fn really(&self) -> io::Result<PathBuf> {
        self.0.canonicalize()
    }
}

/// The files of `root` that hold records and are not packed, by the name that
/// the chain gives them.
pub(crate) fn raw(root: &Path) -> io::Result<BTreeMap<String, Raw>> {
    let mut out = BTreeMap::new();
    for log in [Log::Events, Log::Sealed] {
        let path = log.path(root);
        if path.symlink_metadata().is_ok() {
            out.insert(log.name().to_owned(), Raw(path));
        }
    }
    let dir = ledger_dir(root);
    let entries = match fs::read_dir(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        found => found.map_err(|e| at(&dir, e))?,
    };
    for entry in entries {
        let path = entry.map_err(|e| at(&dir, e))?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(".jsonl") && path.is_file() {
            out.insert(format!("records/{name}"), Raw(path.clone()));
        }
    }
    Ok(out)
}

/// Where the one of [`raw`] with this name is. The name may be one that a
/// record gives: it leads to no other file.
fn named(root: &Path, name: &str) -> io::Result<PathBuf> {
    let record = |file: &str| {
        // On Windows a colon leads to something else inside of a file.
        let whole = !(cfg!(windows) && file.contains(':'));
        let only = Path::new(file).file_name().is_some_and(|last| last == file);
        whole && only && file.ends_with(".jsonl")
    };
    let own = [Log::Events, Log::Sealed]
        .iter()
        .any(|log| log.name() == name);
    match own || name.strip_prefix("records/").is_some_and(record) {
        true => Ok(root.join(name)),
        false => Err(io::ErrorKind::NotFound.into()),
    }
}

/// The whole lines of one of [`raw`] from the byte `from` on, each with the
/// bytes that it takes in its file, for the view of who writes how much. A
/// locked line is given as the record that it is where the key is here, else
/// as it stands: what shows of it to everybody. How far the lines go.
pub(crate) fn lines_from(
    root: &Path,
    name: &str,
    from: u64,
    take: &mut dyn FnMut(&str, u64),
) -> io::Result<u64> {
    let mut file = raw_named(root, name)?;
    file.seek(SeekFrom::Start(from))?;
    let mut file = BufReader::with_capacity(1 << 18, file);
    let mut opener = open::Opener::new(root);
    let (mut to, mut line) = (from, Vec::new());
    loop {
        line.clear();
        // No record is as long; what is, is no line of the ledger.
        let most = crate::bounded::STATE_MAX;
        let n = file.by_ref().take(most).read_until(b'\n', &mut line)?;
        if n == 0 || line.last() != Some(&b'\n') {
            return Ok(to);
        }
        to += n as u64;
        let text = String::from_utf8_lossy(&line);
        match opener.line(text.trim_end()) {
            Ok(Some((_, record))) => take(&record, n as u64),
            _ => take(&text, n as u64),
        }
    }
}

/// Open one of [`raw`] by its name.
pub(crate) fn raw_named(root: &Path, name: &str) -> io::Result<File> {
    File::open(named(root, name)?)
}

/// How long each of [`raw`] is, without those that cannot be looked at.
pub(crate) fn sizes(root: &Path) -> BTreeMap<String, u64> {
    let own = Log::ALL.into_iter().chain([Log::Sealed]);
    let own = own.map(|log| log.name().to_owned());
    let dir = fs::read_dir(ledger_dir(root)).into_iter();
    let more = dir.flatten().flatten().map(|entry| entry.file_name());
    let more = more.map(|file| format!("records/{}", file.to_string_lossy()));
    let more = more.filter(|name| name.ends_with(".jsonl"));
    let known = own.chain(more).filter_map(|name| {
        let meta = fs::metadata(root.join(&name)).ok()?;
        meta.is_file().then_some((name, meta.len()))
    });
    known.collect()
}

/// Files of records that were packed into one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pack {
    pub file: String,
    len: u64,
    changed: Option<SystemTime>,
    path: PathBuf,
}

impl Pack {
    pub fn members(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        members(&self.path)
    }
}

/// The packs of `root`, by name.
pub(crate) fn packs(root: &Path) -> Vec<Pack> {
    let entries = fs::read_dir(ledger_dir(root).join("archive"));
    let entries = entries.into_iter().flatten().flatten();
    let mut paths: Vec<_> = entries.map(|e| e.path()).collect();
    paths.retain(|p| p.to_string_lossy().ends_with(".jsonl.gz"));
    paths.sort();
    let of = |path: PathBuf| {
        let meta = fs::metadata(&path).ok();
        Pack {
            file: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            len: meta.as_ref().map_or(0, Metadata::len),
            changed: meta.and_then(|m| m.modified().ok()),
            path,
        }
    };
    paths.into_iter().map(of).collect()
}

/// Open the file of `log` to write to it or to lock it. It is made when there
/// is none.
pub(crate) fn made(root: &Path, log: Log) -> io::Result<File> {
    let path = log.path(root);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

/// Add one line, in one write. Half a line at the end stays by itself. Only
/// the chain does this ([`crate::chain`]).
pub(crate) fn add(root: &Path, log: Log, line: &str) -> io::Result<()> {
    let path = &log.path(root);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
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
    add().map_err(|e| at(path, e))
}

/// Wait until what was written to one of [`raw`] is on the disk itself.
pub(crate) fn flush(root: &Path, name: &str) -> io::Result<()> {
    let file = File::options().write(true).open(named(root, name)?)?;
    file.sync_data()
}

// ------------------------------------------------- results of benchmark passes

/// The results that a benchmark pass gave the ratings, one to a line.
pub(crate) struct Rating {
    /// The pass.
    pub id: String,
    path: PathBuf,
}

impl Rating {
    pub fn text(&self) -> io::Result<String> {
        crate::bounded::read_text(&self.path, JSONL_MAX)
    }

    /// What is wrong with it, with its place.
    pub fn wrong(&self, e: io::Error) -> io::Error {
        at(&self.path, e)
    }
}

fn ratings_dir(root: &Path) -> PathBuf {
    ledger_dir(root).join("ratings")
}

/// Those of every pass. None while there is no folder for them.
pub(crate) fn ratings(root: &Path) -> io::Result<Vec<Rating>> {
    let dir = ratings_dir(root);
    let mut out = Vec::new();
    if !dir.try_exists()? {
        return Ok(out);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file() && path.extension().is_some_and(|s| s == "jsonl") {
            let id = path.file_stem().unwrap_or_default();
            let id = id.to_string_lossy().into_owned();
            out.push(Rating { id, path });
        }
    }
    Ok(out)
}

pub(crate) fn has_rating(root: &Path, id: &str) -> io::Result<bool> {
    ratings_dir(root).join(format!("{id}.jsonl")).try_exists()
}

/// Keep the results of the pass `id`, in one step.
pub(crate) fn keep_rating(root: &Path, id: &str, lines: &[u8]) -> io::Result<()> {
    crate::files::replace(&ratings_dir(root).join(format!("{id}.jsonl")), lines)
}

// ------------------------------------------------------------- the event log

/// A file that Aeon itself adds lines to, with the records that are locked
/// for it.
pub(crate) fn log(root: &Path, log: Log) -> io::Result<impl Read + Seek + use<>> {
    match with_locked(root, log)? {
        Some(text) => Ok(Text::Whole(Cursor::new(text.into_bytes()))),
        None => File::open(log.path(root)).map(Text::File),
    }
}

pub(crate) fn has_log(root: &Path, log: Log) -> bool {
    log.path(root).is_file()
}

/// Where it is.
pub(crate) fn log_name(root: &Path, log: Log) -> Place {
    Place(log.path(root))
}

/// All of [`log`], None while there is no such file.
pub(crate) fn log_text(root: &Path, log: Log) -> Result<Option<String>, Unread> {
    let path = log.path(root);
    let unread = |e: io::Error| Unread(format!("{}: {e}", path.display()));
    match with_locked(root, log) {
        Ok(Some(text)) => return Ok(Some(text)),
        Ok(None) => {}
        Err(e) => return Err(Unread(e.to_string())),
    }
    match read_log(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unread(e)),
    }
}

/// How long the event log is, as [`log`] gives it.
pub(crate) fn events_len(root: &Path) -> io::Result<u64> {
    match with_locked(root, Log::Events)? {
        Some(text) => Ok(text.len() as u64),
        None => Ok(fs::metadata(Log::Events.path(root))?.len()),
    }
}

/// Tells the event log from itself after a change.
pub(crate) fn events_stamp(root: &Path) -> Stamp {
    Stamp::of([Log::Events.path(root), Log::Sealed.path(root)])
}

/// Every event in the log, unknown types included; a torn last line is
/// skipped.
pub(crate) fn events(root: &Path) -> io::Result<Vec<Value>> {
    let log = match log(root, Log::Events) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        opened => opened?,
    };
    let mut events = Vec::new();
    for line in BufReader::new(log).lines() {
        if let Ok(event) = serde_json::from_str::<Value>(&line?)
            && event.is_object()
        {
            events.push(event);
        }
    }
    Ok(events)
}

// -------------------------------------------------------------- records.db

impl Log {
    fn path(self, root: &Path) -> PathBuf {
        root.join(self.name())
    }
}

/// Where records.db is.
pub(crate) fn db_name(root: &Path) -> Place {
    Place(ledger_db(root))
}

pub(crate) fn has_db(root: &Path) -> bool {
    ledger_db(root).is_file()
}

/// Tells one records.db from the next, and from itself after a change. Its
/// newest changes are in a second file.
pub(crate) fn db_stamp(root: &Path) -> Stamp {
    let db = ledger_db(root);
    let mut log = db.clone().into_os_string();
    log.push("-wal");
    Stamp::of([db, log.into()])
}

/// The tables, to read. An error while there are none.
pub(crate) fn db(root: &Path) -> rusqlite::Result<Connection> {
    read_only(&ledger_db(root))
}

fn read_only(db: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(db, flags)
}

/// The tables, to change. An empty records.db is made when there is none.
pub(crate) fn db_to_change(root: &Path) -> rusqlite::Result<Connection> {
    Connection::open(ledger_db(root))
}

/// [`db_to_change`] for who has nothing to do before the first build, and
/// says so.
pub(crate) fn built_db(root: &Path) -> Result<Connection, String> {
    let name = db_name(root);
    if !has_db(root) {
        return Err(format!("{name}: missing; run aeon ledger build first"));
    }
    db_to_change(root).map_err(|e| format!("{name}: {e}"))
}

/// The tables as they are now, in memory: what is worked out there never
/// changes the file.
pub(crate) fn db_copy(root: &Path) -> Result<Connection, String> {
    let name = db_name(root);
    if !has_db(root) {
        return Err(format!("{name}: missing; run aeon ledger build first"));
    }
    let e = |e: rusqlite::Error| format!("{name}: {e}");
    let conn = Connection::open_in_memory().map_err(e)?;
    attach(&conn, root, "src").map_err(e)?;
    let tables: Vec<(String, String)> = conn
        .prepare(
            "SELECT name, sql FROM src.sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND sql IS NOT NULL",
        )
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()
        })
        .map_err(e)?;
    for (name, sql) in tables {
        let quoted = name.replace('"', "\"\"");
        conn.execute_batch(&format!(
            "{sql}; INSERT INTO main.\"{quoted}\" SELECT * FROM src.\"{quoted}\";"
        ))
        .map_err(e)?;
    }
    conn.execute_batch("DETACH DATABASE src").map_err(e)?;
    Ok(conn)
}

/// Give `conn` the tables of records.db as well, under the name `called`.
pub(crate) fn attach(conn: &Connection, root: &Path, called: &str) -> rusqlite::Result<()> {
    let db = ledger_db(root);
    let sql = format!("ATTACH DATABASE ?1 AS {called}");
    conn.execute(&sql, [db.to_string_lossy()]).map(drop)
}

/// Make records.db anew: what `fill` puts into an empty database takes the
/// place of the old one in one step. What fails leaves the old one.
pub(crate) fn rebuild_db<T>(
    root: &Path,
    fill: impl FnOnce(&mut Connection) -> Result<T, String>,
) -> Result<T, String> {
    let (tmp, target) = (ledger_db_building(root), ledger_db(root));
    let _ = fs::remove_file(&tmp);
    let make = || {
        let mut conn = Connection::open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let made = fill(&mut conn)?;
        conn.close().map_err(|(_, e)| e.to_string())?;
        Ok(made)
    };
    let made = make().inspect_err(|_: &String| {
        let _ = fs::remove_file(&tmp);
    })?;
    // The live view reads the old file every two seconds, and Windows refuses
    // to replace one that is open; wait for the reader.
    while_held(|| fs::rename(&tmp, &target)).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(made)
}

/// Keep records.db as it is now in the file `copy`.
pub(crate) fn keep_db(root: &Path, copy: &Path) -> io::Result<()> {
    fs::copy(ledger_db(root), copy).map(drop)
}

/// Remove what [`keep_db`] made. One that is held open stays.
pub(crate) fn drop_kept_db(copy: &Path) {
    let _ = fs::remove_file(copy);
}

/// A records.db that was kept with [`keep_db`], to read.
pub(crate) fn kept_db(copy: &Path) -> Option<Connection> {
    copy.is_file().then(|| read_only(copy).ok()).flatten()
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
