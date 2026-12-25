// SPDX-License-Identifier: BSD-3-Clause
//! Follows the records of a state dir: read whole once, then only what was
//! added. The writer, `ledger verify`, the live view and the reports all
//! check through here.

use super::check::{Checker, Place, Read, Status, Waits, Witness, parse_hash, time_in};
use super::{Log, hash_of, note_file};
use crate::clock::Time;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, Metadata};
use std::io::{self, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// `chain.json`: the last record that was written, and how long the files
/// were then.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct Note {
    v: u32,
    pub number: u64,
    pub hash: String,
    chain: Option<String>,
    file: String,
    from: u64,
    bytes: u64,
    line: u64,
    files: BTreeMap<String, Read>,
    /// Lines of an older Aeon that the next writer seals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    waits: Vec<Waits>,
}

impl Note {
    pub fn load(root: &Path) -> Option<Self> {
        let text = crate::bounded::read_text(&note_file(root), crate::bounded::STATE_MAX).ok()?;
        let note: Self = serde_json::from_str(&text).ok()?;
        (note.v == 1 && note.number > 0 && parse_hash(&note.hash).is_some()).then_some(note)
    }

    pub fn witness(&self) -> Witness {
        Witness {
            who: "chain.json".into(),
            number: self.number,
            hash: self.hash.clone(),
        }
    }
}

fn changed(meta: &Metadata) -> u64 {
    let since = meta.modified().ok();
    let since = since.and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    since.map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(0))
}

/// The files of a state dir that hold records, by the name that the chain
/// gives them. An error when this program does not see all of them as the
/// others do.
fn live(root: &Path) -> io::Result<BTreeMap<String, PathBuf>> {
    let out = files(root)?;
    let each = out
        .iter()
        .map(|(name, path)| (name.as_str(), path.as_path()));
    match super::lock::split(each) {
        Some(why) => Err(io::Error::other(why)),
        None => Ok(out),
    }
}

fn files(root: &Path) -> io::Result<BTreeMap<String, PathBuf>> {
    let mut out = BTreeMap::new();
    let events = root.join(Log::Events.name());
    if events.symlink_metadata().is_ok() {
        out.insert(Log::Events.name().to_owned(), events);
    }
    let dir = crate::store::ledger_dir(root);
    let entries = match fs::read_dir(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        found => found.map_err(|e| crate::files::at(&dir, e))?,
    };
    for entry in entries {
        let path = entry.map_err(|e| crate::files::at(&dir, e))?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(".jsonl") && path.is_file() {
            out.insert(format!("records/{name}"), path.clone());
        }
    }
    Ok(out)
}

/// The hash of the last bytes before `end`.
fn tail(file: &mut File, end: u64) -> io::Result<String> {
    const TAIL: u64 = 4096;
    let from = end.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(end - from).read_to_end(&mut bytes)?;
    Ok(super::sha256(&bytes))
}

/// The rest of a file from `from` on, and when it was changed last. A line
/// that comes later makes the file longer, whatever that time says.
fn rest(file: &mut File, from: u64) -> io::Result<(Vec<u8>, u64)> {
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((bytes, changed(&file.metadata()?)))
}

/// The archives of a state dir and how each is named when it can't be read.
fn archives(root: &Path) -> Vec<(PathBuf, String)> {
    let dir = crate::store::ledger_dir(root).join("archive");
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut paths: Vec<_> = entries.map(|e| e.path()).collect();
    paths.retain(|p| p.to_string_lossy().ends_with(".jsonl.gz"));
    paths.sort();
    let named = |path: PathBuf| {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let why = format!("{ARCHIVE}{file}: damaged or unreadable");
        (path, why)
    };
    paths.into_iter().map(named).collect()
}

/// A file that was packed: None when no archive has it.
fn packed(root: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(name) = name.strip_prefix("records/") else {
        return Ok(None);
    };
    let mut unread = None;
    for (path, why) in archives(root) {
        match crate::ledger::archive::members(&path) {
            Ok(members) => {
                if let Some((_, bytes)) = members.into_iter().find(|(member, _)| member == name) {
                    return Ok(Some(bytes));
                }
            }
            Err(_) => unread = Some(why),
        }
    }
    // It may be in the one that cannot be read.
    unread.map_or(Ok(None), Err)
}

/// How long the archives are and when they were changed last.
fn packs(root: &Path) -> Vec<(PathBuf, u64, u64)> {
    let of = |(path, _): (PathBuf, String)| {
        let meta = fs::metadata(&path).ok();
        let (long, when) = meta.map_or((0, 0), |m| (m.len(), changed(&m)));
        (path, long, when)
    };
    archives(root).into_iter().map(of).collect()
}

/// Parts of the files, each opened once.
fn on_disk(
    root: &Path,
) -> impl Fn(&str, u64, u64) -> Result<Option<Cow<'static, [u8]>>, String> + use<> {
    let root = root.to_owned();
    let open = RefCell::new(HashMap::<String, File>::new());
    let packs = RefCell::new(HashMap::<String, Option<Vec<u8>>>::new());
    move |name, from, bytes| {
        let read = || -> io::Result<Vec<u8>> {
            let mut open = open.borrow_mut();
            if !open.contains_key(name) {
                open.insert(name.to_owned(), File::open(root.join(name))?);
            }
            let file = open.get_mut(name).ok_or(io::ErrorKind::NotFound)?;
            file.seek(SeekFrom::Start(from))?;
            let mut out = Vec::new();
            file.take(bytes).read_to_end(&mut out)?;
            Ok(out)
        };
        match read() {
            Ok(part) => Ok(Some(Cow::Owned(part))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut packs = packs.borrow_mut();
                if !packs.contains_key(name) {
                    packs.insert(name.to_owned(), packed(&root, name)?);
                }
                let all = packs.get(name).and_then(Option::as_deref);
                Ok(all.map(|all| Cow::Owned(cut(all, from, bytes).to_vec())))
            }
            Err(e) => Err(format!("{name}: {e}")),
        }
    }
}

/// The part of a file that is there.
fn cut(all: &[u8], from: u64, bytes: u64) -> &[u8] {
    let from = (from as usize).min(all.len());
    let end = from.saturating_add(bytes as usize).min(all.len());
    &all[from..end]
}

/// How a file of the archive is named when it cannot be read.
pub(super) const ARCHIVE: &str = "records/archive/";

/// What came of looking for more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Grown {
    /// Read on; or there was nothing new.
    On,
    /// Something other than an addition happened: read it all again.
    Over,
}

pub(crate) struct Watch {
    root: PathBuf,
    pub(super) checker: Checker,
    /// The files that are not in the archive.
    live: BTreeSet<String>,
    /// The archives as they were when they were read.
    packs: Vec<(PathBuf, u64, u64)>,
    /// Everything that was read, as long as it is still of use.
    pub(super) texts: BTreeMap<String, Vec<u8>>,
    /// Numbers were missing the last time too.
    missing: bool,
    /// Not all of it was read at once.
    pub(super) followed: bool,
    /// When it was read from the start.
    pub(super) begun: Instant,
}

impl Watch {
    /// Read everything. `end`: the last line counts also without its line
    /// end, as nobody writes now. `others` know something about the chain.
    pub(super) fn full(root: &Path, end: bool, others: Vec<Witness>) -> io::Result<Self> {
        Self::asked(root, end, others, BTreeMap::new())
    }

    /// [`Self::full`], which also tells the hashes of the numbers `asked`.
    pub(super) fn asked(
        root: &Path,
        end: bool,
        others: Vec<Witness>,
        asked: BTreeMap<u64, Vec<String>>,
    ) -> io::Result<Self> {
        let mut checker = Checker::default();
        checker.asked = asked;
        // The note is older than the files, never newer.
        let note = Note::load(root);
        for witness in note.iter().map(Note::witness).chain(others) {
            checker.compare(witness);
        }
        checker.expect(note.map(|n| n.waits).unwrap_or_default());
        let mut new = Self {
            root: root.to_owned(),
            checker,
            live: BTreeSet::new(),
            packs: packs(root),
            texts: BTreeMap::new(),
            missing: false,
            followed: false,
            begun: Instant::now(),
        };
        for (name, path) in live(root)? {
            let read = || -> io::Result<_> {
                let mut file = File::open(path)?;
                Ok((rest(&mut file, 0)?, file))
            };
            match read() {
                Ok(((bytes, changed), mut file)) => {
                    new.take(&name, &bytes, false);
                    new.read(&name, &mut file, changed);
                    new.texts.insert(name.clone(), bytes);
                    new.live.insert(name);
                }
                // Archived in between: it is read from there.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => new.checker.status.unread.push(format!("{name}: {e}")),
            }
        }
        new.archived();
        // One file was written to while the others were read, and a line that
        // had no end yet has one now.
        for name in new.live.clone() {
            let from = new.checker.files[&name].bytes;
            if let Ok(mut file) = File::open(root.join(&name))
                && let Ok((bytes, changed)) = rest(&mut file, from)
            {
                new.take(&name, &bytes, end);
                new.read(&name, &mut file, changed);
                let text = new.texts.get_mut(&name).unwrap();
                text.truncate(from as usize);
                text.extend(bytes);
            }
        }
        let texts = std::mem::take(&mut new.texts);
        let part = kept(&texts, &new.checker.status.unread);
        new.checker.finish(&part);
        drop(part);
        new.texts = texts;
        // Now it is followed: what comes is an addition.
        new.checker.resumed = true;
        Ok(new)
    }

    /// The members of the archive that are in no live file.
    fn archived(&mut self) {
        for (path, why) in archives(&self.root) {
            match crate::ledger::archive::members(&path) {
                Ok(members) => {
                    for (name, bytes) in members {
                        let name = format!("records/{name}");
                        if !self.texts.contains_key(&name) {
                            self.take(&name, &bytes, true);
                            self.texts.insert(name, bytes);
                        }
                    }
                }
                Err(_) => self.checker.status.unread.push(why),
            }
        }
    }

    fn take(&mut self, name: &str, bytes: &[u8], end: bool) {
        self.checker.feed(name, bytes, end);
    }

    /// How a file was when it was read so far.
    fn read(&mut self, name: &str, file: &mut File, changed: u64) {
        let read = self.checker.files.entry(name.to_owned()).or_default();
        read.changed = changed;
        read.tail = tail(file, read.bytes).unwrap_or_default();
    }

    fn settle(&mut self, last: bool) -> bool {
        if self.texts.is_empty() {
            return self.checker.settle(last, &on_disk(&self.root));
        }
        let unread = self.checker.status.unread.clone();
        let part = kept(&self.texts, &unread);
        self.checker.settle(last, &part)
    }

    /// Go on from the note of the last writer; None when anything does not
    /// fit it.
    pub(super) fn resume(root: &Path) -> Option<Self> {
        let note = Note::load(root)?;
        let head = (note.number, parse_hash(&note.hash)?);
        let at = Place {
            file: 0,
            from: note.from,
            len: note.bytes,
            line: note.line,
        };
        let live = note.files.keys().cloned().collect();
        let mut checker = Checker::resume(note.files, head, &note.file, at, note.chain);
        checker.expect(note.waits);
        let mut new = Self {
            root: root.to_owned(),
            checker,
            live,
            packs: Vec::new(),
            texts: BTreeMap::new(),
            missing: false,
            followed: true,
            begun: Instant::now(),
        };
        let on = new.head_stands() && new.grow(true, false).ok()? == Grown::On;
        // What is wrong, or only a fork, shows for sure in a whole reading.
        (on && new.checker.unnamed().is_empty()).then_some(new)
    }

    /// Whether the last record is where it was, as it was.
    fn head_stands(&self) -> bool {
        let (at, (number, hash)) = (self.checker.head_at, self.checker.head);
        if number == 0 {
            return true;
        }
        let hash = super::hex(&hash);
        let line = on_disk(&self.root)(self.checker.file_of(at), at.from, at.len);
        let line = line.ok().flatten().unwrap_or_default();
        let Ok(text) = std::str::from_utf8(&line) else {
            return false;
        };
        let read: Value = serde_json::from_str(text).unwrap_or_default();
        read["lmseq"] == number
            && read["lmhash"] == hash.as_str()
            && (read["lmchain"] != super::MARK || hash_of(text, &hash).as_ref() == Some(&hash))
    }

    /// Take what was added since the last time. `ours`: only this writer's own
    /// record is looked for.
    pub(super) fn grow(&mut self, end: bool, ours: bool) -> io::Result<Grown> {
        self.texts.clear();
        let files = live(&self.root)?;
        if self.live.iter().any(|name| !files.contains_key(name)) {
            return Ok(Grown::Over);
        }
        let mut added = false;
        for (name, path) in &files {
            let was = self.checker.files.get(name).cloned().unwrap_or_default();
            let meta = match fs::metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Grown::Over),
                found => found.map_err(|e| crate::files::at(path, e))?,
            };
            // Aeon itself adds nothing to other files: who added a line there
            // may have changed one that is sealed, too. So may who put a file
            // back that was packed.
            let other = Log::ALL.iter().all(|log| log.name() != name);
            let back = was.bytes > 0 && !self.live.contains(name);
            if meta.len() < was.bytes || back || !ours && other && meta.len() > was.bytes {
                return Ok(Grown::Over);
            }
            if meta.len() == was.bytes {
                // Written to, and not longer.
                if self.live.contains(name) && changed(&meta) != was.changed {
                    return Ok(Grown::Over);
                }
                self.live.insert(name.clone());
                continue;
            }
            let at = |e| crate::files::at(path, e);
            let mut file = File::open(path).map_err(at)?;
            // Longer because something was put in further up.
            if !was.tail.is_empty() && tail(&mut file, was.bytes).map_err(at)? != was.tail {
                return Ok(Grown::Over);
            }
            let (bytes, changed) = rest(&mut file, was.bytes).map_err(at)?;
            self.take(name, &bytes, end);
            self.read(name, &mut file, changed);
            self.live.insert(name.clone());
            added = true;
            self.followed = true;
        }
        if added && !self.head_stands() {
            return Ok(Grown::Over);
        }
        // Another file may have the missing numbers, the next time at last.
        let last = end || self.missing;
        self.missing = self.settle(last);
        Ok(Grown::On)
    }

    /// Read on. False when it has to be read from the start: something else
    /// than an addition happened, or what was wrong in the middle of a write
    /// may be right by now.
    pub(super) fn goes_on(&mut self) -> bool {
        const AGAIN: Duration = Duration::from_secs(60);
        let known = self.checker.status.faults.len();
        let fine = known == 0 && self.checker.status.unread.is_empty();
        (fine || self.begun.elapsed() < AGAIN)
            && self.packs == packs(&self.root)
            && matches!(self.grow(false, false), Ok(Grown::On))
            && self.checker.status.faults.len() == known
    }

    /// What was found, as it is at this time.
    pub(super) fn now(&self, now: Time) -> Status {
        self.checker.now(now, || {
            let at = self.checker.head_at;
            let line = self.part_on_disk()(self.checker.file_of(at), at.from, at.len);
            time_in(&line.ok()??)
        })
    }

    /// Write the note for the next writer.
    pub(super) fn save(&self) -> io::Result<()> {
        let (at, (number, hash)) = (self.checker.head_at, self.checker.head);
        let live = |name: &String| self.live.contains(name);
        let files = self.checker.files.iter().filter(|(name, _)| live(name));
        let note = Note {
            v: 1,
            number,
            hash: super::hex(&hash),
            chain: self.checker.status.id.clone(),
            file: self.checker.file_of(at).to_owned(),
            from: at.from,
            bytes: at.len,
            line: at.line,
            files: files.map(|(k, v)| (k.clone(), v.clone())).collect(),
            waits: self.checker.waits(),
        };
        fs::write(
            note_file(&self.root),
            crate::canonical::to_string(&note)? + "\n",
        )
    }

    pub(super) fn part_on_disk(
        &self,
    ) -> impl Fn(&str, u64, u64) -> Result<Option<Cow<'static, [u8]>>, String> + use<> {
        on_disk(&self.root)
    }
}

/// Parts of what was read already.
fn kept<'a>(
    texts: &'a BTreeMap<String, Vec<u8>>,
    unread: &[String],
) -> impl Fn(&str, u64, u64) -> Result<Option<Cow<'a, [u8]>>, String> + use<'a> {
    let unread = unread.to_vec();
    move |name, from, bytes| match texts.get(name) {
        Some(text) => Ok(Some(Cow::Borrowed(cut(text, from, bytes)))),
        // In a file that could not be read, or in an archive that could not.
        None => match unread
            .iter()
            .find(|u| u.starts_with(&format!("{name}: ")) || u.starts_with(ARCHIVE))
        {
            Some(why) => Err(why.clone()),
            None => Ok(None),
        },
    }
}

type Kept = HashMap<PathBuf, Watch>;

fn watches() -> &'static Mutex<Kept> {
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
}

/// A reading from the start, to be followed. What the one `before` saw of the
/// lines that are not sealed is not forgotten.
pub(super) fn anew(root: &Path, before: Option<&Watch>) -> io::Result<Watch> {
    let others = super::index::witness(root).into_iter().collect();
    let mut watch = Watch::full(root, false, others)?;
    watch.texts.clear();
    if let Some(before) = before {
        watch.checker.seen_before(&before.checker.seen());
    }
    Ok(watch)
}

/// The state of the chain of `root` now. Read whole the first time in a
/// process, then only what was added.
pub(crate) fn status(root: &Path) -> Status {
    let mut kept = watches().lock().unwrap_or_else(|e| e.into_inner());
    let mut watch = kept.remove(root);
    // The tests of one process use many folders, a user one or two.
    if kept.len() >= 8 {
        kept.clear();
    }
    let status = follow(root, &mut watch);
    kept.extend(watch.map(|watch| (root.to_owned(), watch)));
    status
}

/// The state now for one who looks again and again.
pub(super) fn follow(root: &Path, watch: &mut Option<Watch>) -> Status {
    let goes_on = watch.as_mut().is_some_and(Watch::goes_on);
    if !goes_on {
        *watch = match anew(root, watch.as_ref()) {
            Ok(new) => Some(new),
            Err(e) => {
                *watch = None;
                return Status {
                    unread: vec![e.to_string()],
                    ..Status::default()
                };
            }
        };
    }
    let now = watch.as_ref().map(|watch| watch.now(crate::clock::now()));
    now.unwrap_or_default()
}

/// [`status`] as it was last, brought up to date on a thread for the next
/// time: the live view never waits for it. None before the first is done.
pub(crate) fn seen(root: &Path) -> Option<Arc<Status>> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    static LAST: Mutex<Option<(PathBuf, Arc<Status>)>> = Mutex::new(None);
    if let Some(busy) = crate::Busy::take(&BUSY) {
        let root = root.to_owned();
        let work = move || {
            let _busy = busy;
            let now = Arc::new(status(&root));
            *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((root, now));
        };
        let _ = std::thread::Builder::new()
            .name("aeon-chain".into())
            .spawn(work);
    }
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    last.as_ref()
        .filter(|(of, _)| of == root)
        .map(|(_, status)| status.clone())
}

/// Say in a document of figures what is wrong with the chain they rest on.
/// Nothing is added when it is whole.
pub(crate) fn note(root: &Path, doc: &mut Value) {
    let status = status(root);
    if let Some(text) = status.warning()
        && doc.is_object()
    {
        doc["chain"] = json!({"state": status.word(), "text": text});
    }
}
