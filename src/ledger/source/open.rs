// SPDX-License-Identifier: BSD-3-Clause
//! Opens the locked records of an encrypted ledger for who has a key. The
//! chain writes them all to one file ([`crate::chain`]); here each is given
//! back as the record it is, in the text of the file that it was written for,
//! so that whoever reads the ledger reads it as ever.
//!
//! The key is this computer's own, which asks nobody, or one that was handed
//! over ([`unlocked`]). Without one the ledger is locked, and that is an
//! error: locked records are never taken for no records.

use crate::chain::{Log, Outer};
use crate::seal::readers::Ring;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// The records of the locked file as they are read, each in the text of the
/// file that it is for; by the names of those files.
pub(super) type Texts = BTreeMap<&'static str, String>;

/// The records' keys that this process asked for.
struct Key {
    /// The newest records' key of the ledger when they were asked for.
    newest: u64,
    /// Or why they are not here.
    ring: Result<Arc<Ring>, String>,
    /// Handed over: it can't be asked for again.
    given: bool,
    at: Instant,
}

/// How long a key that was not here is not asked for again.
const AGAIN: Duration = Duration::from_secs(10);

static RINGS: Mutex<BTreeMap<PathBuf, Key>> = Mutex::new(BTreeMap::new());

/// Read the ledger of `root` with these keys from now on.
pub(super) fn unlocked(root: &Path, ring: Ring) {
    let key = Key {
        newest: 0,
        ring: Ok(Arc::new(ring)),
        given: true,
        at: Instant::now(),
    };
    let mut rings = RINGS.lock().unwrap_or_else(|e| e.into_inner());
    rings.insert(root.to_owned(), key);
    drop(rings);
    // What did not open before may open now.
    let mut kept = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    kept.remove(root);
}

/// The numbers of the records' keys that count in a ledger, and the keys that
/// are here for them, or why there are none. Without a number nobody can say
/// with which key a line is locked.
type Keys = (Vec<u64>, Result<Arc<Ring>, String>);

/// The keys for the ledger of `root`: those that were handed over, else this
/// computer's own.
fn ring(root: &Path) -> Keys {
    let sets = match crate::chain::sets(root) {
        Ok(sets) => sets,
        Err(why) => return (Vec::new(), Err(why)),
    };
    let numbers: Vec<_> = sets.iter().map(|set| set.number).collect();
    let Some(newest) = numbers.last().copied() else {
        let why = "the ledger names no records' key that counts";
        return (numbers, Err(why.into()));
    };
    let fresh =
        |k: &&Key| k.given || k.newest == newest && (k.ring.is_ok() || k.at.elapsed() < AGAIN);
    let rings = RINGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = rings.get(root).filter(fresh) {
        return (numbers, kept.ring.clone());
    }
    // The key is asked for with no lock held: that may take its time.
    drop(rings);
    let opened = Ring::own(&sets, &*crate::sign::system(root)).map(Arc::new);
    let key = Key {
        newest,
        ring: opened.clone(),
        given: false,
        at: Instant::now(),
    };
    let mut rings = RINGS.lock().unwrap_or_else(|e| e.into_inner());
    // One that was handed over in the meantime stays.
    if !rings.get(root).is_some_and(|k| k.given) {
        rings.insert(root.to_owned(), key);
    }
    (numbers, opened)
}

fn locked(why: &str) -> String {
    format!("the ledger is locked: its records open only with a reader's key ({why})")
}

/// The lines that machines signed, by their hashes: the fingerprint of the
/// record that was read out of each, and what the signature covers. Only what
/// was opened here stands in it, never what a file says of itself, and the
/// first line with a hash: one that comes later with the same takes nothing
/// from it.
static SIGNED: Mutex<BTreeMap<String, (String, String)>> = Mutex::new(BTreeMap::new());

/// What the machine's signature of `record` covers, when it was read out of a
/// locked line as it is.
pub(super) fn signed(record: &Value) -> Option<String> {
    let hash = record["lmhash"].as_str()?;
    let known = SIGNED.lock().unwrap_or_else(|e| e.into_inner());
    let (print, placed) = known.get(hash)?;
    let same = crate::chain::sha256(crate::canonical::text(record).as_bytes()) == *print;
    same.then(|| placed.clone())
}

/// Opens lines of one ledger. The keys are asked for with the first locked
/// line.
pub(super) struct Opener<'a> {
    root: &'a Path,
    keys: Option<Keys>,
    /// The keys were asked for a second time: a line named one that did not
    /// count yet when they were asked for first.
    again: bool,
}

impl<'a> Opener<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            keys: None,
            again: false,
        }
    }

    /// The numbers of the keys that count, asked for now.
    fn numbers(&mut self) -> &[u64] {
        &self.keys.get_or_insert_with(|| ring(self.root)).0
    }

    /// The record of a locked line and the file that it is for. None: the
    /// line is not locked, or holds a record for nobody: then it stays as it
    /// is, and is no record. An error when the key is not here, or nobody can
    /// say which keys count: locked records are never taken for none.
    pub fn line(&mut self, line: &str) -> Result<Option<(Log, String)>, String> {
        let Some(outer) = Outer::read(line) else {
            return Ok(None);
        };
        // A key may have been named since the keys were asked for.
        if !self.numbers().contains(&outer.lmkey) && !self.again {
            self.again = true;
            self.keys = Some(ring(self.root));
        }
        let (numbers, ring) = self.keys.get_or_insert_with(|| ring(self.root));
        let ring = match ring {
            Ok(ring) if numbers.contains(&outer.lmkey) => ring,
            // Locked with a key that the ledger does not name beside those
            // that it does: no reader has it, and nobody wrote it for one.
            Ok(_) => return Ok(None),
            Err(_) if !numbers.is_empty() && !numbers.contains(&outer.lmkey) => return Ok(None),
            Err(why) => return Err(locked(why)),
        };
        ring.key(outer.lmkey).map_err(|why| locked(&why))?;
        // Changed, or moved to another place.
        let Ok((log, record)) = outer.open(ring) else {
            return Ok(None);
        };
        if let (true, Some(hash)) = (outer.signed(), &outer.lmhash)
            && let Some(placed) = crate::chain::placed(line)
        {
            let print = crate::chain::sha256(record.as_bytes());
            let mut known = SIGNED.lock().unwrap_or_else(|e| e.into_inner());
            known.entry(hash.to_string()).or_insert((print, placed));
        }
        Ok(Some((log, record)))
    }
}

/// The locked file as it was read last.
struct Kept {
    len: u64,
    changed: Option<SystemTime>,
    /// The keys that counted then.
    numbers: Vec<u64>,
    texts: Arc<Texts>,
}

static OPENED: Mutex<BTreeMap<PathBuf, Kept>> = Mutex::new(BTreeMap::new());

/// Every record of the locked file `file` of `root`. None while the ledger
/// has no such file: it is not encrypted. An error when it is, and the key is
/// not here.
pub(super) fn sealed(root: &Path, file: &Path) -> Result<Option<Arc<Texts>>, String> {
    let failed = |e: io::Error| format!("{}: {e}", file.display());
    let meta = match fs::metadata(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        found => found.map_err(failed)?,
    };
    // Asked every time: a key that counts now, or no longer, opens another
    // text of the same file.
    let keys = ring(root);
    let same = |kept: &&Kept| {
        kept.len == meta.len() && kept.changed == meta.modified().ok() && kept.numbers == keys.0
    };
    let kept = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = kept.get(root).filter(same) {
        return Ok(Some(kept.texts.clone()));
    }
    drop(kept);
    let text = super::decode(fs::read(file).map_err(failed)?);
    let mut texts = Texts::new();
    let mut opener = Opener::new(root);
    opener.keys = Some(keys);
    for line in text.split_inclusive('\n') {
        let bare = line.strip_suffix('\n').unwrap_or(line);
        if bare.trim().is_empty() {
            continue;
        }
        // The chain's own records and those that name keys are not locked.
        let (log, record) = match opener.line(bare)? {
            Some((log, record)) => (log, record),
            None => (Log::Records, bare.to_owned()),
        };
        let to = texts.entry(log.name()).or_default();
        to.push_str(&record);
        // Half a line at the end stays half a line.
        if line.ends_with('\n') {
            to.push('\n');
        }
    }
    let texts = Arc::new(texts);
    let mut kept = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    // The tests of one process use many folders, a user one or two.
    if kept.len() >= 8 {
        kept.clear();
    }
    let now = Kept {
        len: meta.len(),
        changed: meta.modified().ok(),
        numbers: opener.keys.map(|keys| keys.0).unwrap_or_default(),
        texts: texts.clone(),
    };
    kept.insert(root.to_owned(), now);
    Ok(Some(texts))
}
