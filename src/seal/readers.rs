// SPDX-License-Identifier: BSD-3-Clause
//! Who can read an encrypted ledger. Records are locked with the records' key;
//! a [`Set`] holds that key's public half and its private half, locked once
//! for each reader and once for the recovery key. A new set is made whenever
//! the readers change. It also holds the private half of the set before,
//! locked with the new key: whoever opens the newest set opens all older ones
//! ([`Ring`]), and whoever is no reader any more keeps what they had.
//!
//! A reader's key comes from one of three places:
//! - this computer's own, which does not leave the process that keeps it
//!   ([`crate::sign::keeper`]);
//! - one that whoever starts Aeon hands over ([`Source`]), used once;
//! - the recovery key in its file, encrypted with a passphrase.
//!
//! A set says nothing about who made it. Before one is used, the caller has to
//! check that the administrator signed it, or a worker could name itself a
//! reader.

use super::{Private, Public, Use, lock_bytes, open_bytes};
use crate::sign::keeper::{outside, private_file, private_open};
use crate::sign::keys::Keys;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The records' key, locked for one key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    reader: Public,
    #[serde(rename = "box")]
    locked: String,
}

/// One records' key and who opens it. Nothing in it is secret. It shows public
/// keys without names, and not which of them is the recovery key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Set {
    /// `lmkey` of the records that are locked with it, from 1.
    pub number: u64,
    /// What records are locked with.
    pub key: Public,
    /// Sorted by the reader's key.
    readers: Vec<Slot>,
    /// The private half of the set before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<String>,
}

/// What is bound to a records' key wherever it is locked: which one it is, and
/// for whom. One that was moved to another set or reader does not open.
fn bound(number: u64, key: &Public, to: &Public) -> Vec<u8> {
    crate::canonical::text(&json!({"number": number, "key": key, "to": to})).into_bytes()
}

impl Set {
    /// The first records' key of a ledger.
    pub fn first(readers: &[Public], recovery: &Public) -> Result<(Self, Private), String> {
        Self::make(1, None, readers, recovery)
    }

    /// The next one, for these readers: to add one, to remove one, or only for
    /// a new key. `key` is the private half of this one.
    pub fn next(
        &self,
        key: &Private,
        readers: &[Public],
        recovery: &Public,
    ) -> Result<(Self, Private), String> {
        if key.public() != self.key {
            return Err("this is not the records' key that is in use".into());
        }
        let number = self.number.checked_add(1).ok_or("no number is left")?;
        Self::make(number, Some((self, key)), readers, recovery)
    }

    fn make(
        number: u64,
        before: Option<(&Self, &Private)>,
        readers: &[Public],
        recovery: &Public,
    ) -> Result<(Self, Private), String> {
        if readers.is_empty() {
            return Err("name at least one reader beside the recovery key".into());
        }
        let mut all: Vec<Public> = readers.iter().chain([recovery]).copied().collect();
        all.sort_unstable();
        if all.windows(2).any(|two| two[0] == two[1]) {
            return Err(
                "every reader and the recovery key need a key of their own: one is named twice"
                    .into(),
            );
        }
        let new = Private::new()?;
        let key = new.public();
        let lock = |number, inner: &Private, to: &Public| {
            let bound = bound(number, &inner.public(), to);
            lock_bytes(Use::Key, to, &bound, inner.expose())
        };
        let slot = |reader| {
            let locked = lock(number, &new, &reader)?;
            Ok::<_, String>(Slot { reader, locked })
        };
        let set = Self {
            number,
            key,
            readers: all.into_iter().map(slot).collect::<Result<_, _>>()?,
            before: before
                .map(|(set, inner)| lock(set.number, inner, &key))
                .transpose()?,
        };
        Ok((set, new))
    }

    /// Whether the key with this public half opens it.
    pub fn reads(&self, reader: &Public) -> bool {
        self.slot(reader).is_some()
    }

    fn slot(&self, reader: &Public) -> Option<&Slot> {
        self.readers.iter().find(|slot| slot.reader == *reader)
    }

    /// The records' key, for one of its readers.
    pub fn open(&self, reader: &Private) -> Result<Private, String> {
        let public = reader.public();
        let slot = self.slot(&public).ok_or_else(|| no_reader(&public))?;
        self.unlock(Use::Key, reader, &slot.locked)
    }

    /// The records' key of the set before this one.
    fn older(&self, key: &Private, older: &Self) -> Result<Private, String> {
        let locked = self.before.as_ref().ok_or("it does not hold the older")?;
        older.unlock(Use::Key, key, locked)
    }

    fn unlock(&self, what: Use, with: &Private, locked: &str) -> Result<Private, String> {
        let bound = bound(self.number, &self.key, &with.public());
        let key = Private::from_bytes(&open_bytes(what, with, &bound, locked)?)?;
        // Who locked it can have put in another one.
        match key.public() == self.key {
            true => Ok(key),
            false => Err("another key was locked in place of the records' key".into()),
        }
    }

    /// The opened records' key, locked for the process that asked for it.
    pub(crate) fn hand(&self, key: &Private, to: &Public) -> Result<String, String> {
        let bound = bound(self.number, &self.key, to);
        lock_bytes(Use::Answer, to, &bound, key.expose())
    }

    /// What [`Set::hand`] gave.
    pub(crate) fn handed(&self, mine: &Private, locked: &str) -> Result<Private, String> {
        self.unlock(Use::Answer, mine, locked)
    }
}

fn no_reader(key: &Public) -> String {
    format!(
        "the key {} is not one of the ledger's readers",
        key.fingerprint()
    )
}

/// The records' keys that somebody can open. They are wiped with it.
#[derive(Debug)]
pub struct Ring {
    keys: BTreeMap<u64, Private>,
    /// Why older records stay locked.
    pub stopped: Option<String>,
}

impl Ring {
    /// With a key that was handed over. It is used up: wiped before this
    /// returns, whether it opened anything or not.
    pub fn injected(sets: &[Set], key: Private) -> Result<Self, String> {
        let public = key.public();
        let set = newest(sets, &public).ok_or_else(|| no_reader(&public))?;
        Ok(Self::from(sets, set, set.open(&key)?))
    }

    /// With this computer's own key, which asks nobody.
    pub fn own(sets: &[Set], keys: &dyn Keys) -> Result<Self, String> {
        let mine = keys.readers();
        let mut found: Vec<_> = mine
            .iter()
            .filter_map(|key| Some((newest(sets, key)?, key)))
            .collect();
        found.sort_by_key(|(set, _)| std::cmp::Reverse(set.number));
        let mut why = "this computer has no key that opens the ledger".to_owned();
        for (set, key) in found {
            // A folder copied from another computer has keys that don't work.
            match keys.open_set(set, key) {
                Ok(key) => return Ok(Self::from(sets, set, key)),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    /// With the recovery key in `file`, which asks for its passphrase.
    pub fn recovery(sets: &[Set], keys: &dyn Keys, file: &Path) -> Result<Self, String> {
        let set = sets.iter().max_by_key(|set| set.number);
        let set = set.ok_or("the ledger has no readers yet")?;
        Ok(Self::from(sets, set, keys.recover_set(set, file)?))
    }

    /// From the key of `set` back to the first.
    fn from(sets: &[Set], set: &Set, key: Private) -> Self {
        let mut number = set.number;
        let mut ring = Self {
            keys: BTreeMap::from([(number, key)]),
            stopped: None,
        };
        let mut newer = set;
        while number > 1 {
            let older = sets.iter().find(|set| set.number == number - 1);
            let opened = older
                .ok_or_else(|| "it is missing".to_owned())
                .and_then(|older| Ok((older, newer.older(&ring.keys[&number], older)?)));
            number -= 1;
            match opened {
                Ok((older, key)) => {
                    ring.keys.insert(number, key);
                    newer = older;
                }
                Err(why) => {
                    ring.stopped = Some(format!("the records' key {number}: {why}"));
                    break;
                }
            }
        }
        ring
    }

    /// The private half of the records' key with this number.
    pub fn key(&self, number: u64) -> Result<&Private, String> {
        let key = self.keys.get(&number);
        key.ok_or_else(|| format!("this reader can't open the records' key {number}"))
    }

    /// The text of a record.
    pub fn read(&self, place: &super::Place, locked: &str) -> Result<Zeroizing<String>, String> {
        super::open(self.key(place.key)?, place, locked)
    }
}

/// The newest set that a key opens. A reader who was removed still opens the
/// older ones.
fn newest<'a>(sets: &'a [Set], key: &Public) -> Option<&'a Set> {
    let own = sets.iter().filter(|set| set.reads(key));
    own.max_by_key(|set| set.number)
}

/// Where a key that is handed over comes from. Never an argument, which other
/// programs see, nor a variable, which every program that Aeon starts gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `--key-stdin`: the first line of the standard input. What follows is
    /// left there.
    Stdin,
    /// `--key-fd N`, under Linux: a file that is open from the start.
    Fd(i32),
    /// `--key-file FILE`: refused when others may read it.
    File(PathBuf),
}

impl Source {
    /// Take the flags for a key out of `args`. What stands after `--` belongs
    /// to another program.
    pub fn take(args: &mut Vec<OsString>) -> Result<Option<Self>, String> {
        let mut found = None;
        let mut at = 0;
        while at < args.len() && args[at] != "--" {
            let flag = args[at].to_str().unwrap_or_default().to_owned();
            if !matches!(&*flag, "--key-stdin" | "--key-fd" | "--key-file") {
                at += 1;
                continue;
            }
            args.remove(at);
            // Never repeated in a message: it could be the key itself.
            let mut value = |what: &str| match args.get(at) {
                Some(next) if next != "--" => Ok(args.remove(at)),
                _ => Err(format!("{flag} needs {what}")),
            };
            let source = match &*flag {
                "--key-stdin" => Self::Stdin,
                "--key-fd" => {
                    let what = "the number of an open file, from 3";
                    let number = value(what)?.to_str().and_then(|n| n.parse().ok());
                    let number = number.filter(|n| *n > 2);
                    Self::Fd(number.ok_or_else(|| format!("{flag} needs {what}"))?)
                }
                _ => Self::File(value("the name of a file")?.into()),
            };
            if found.replace(source).is_some() {
                return Err("give the key in one way only".into());
            }
        }
        Ok(found)
    }

    /// Get the key. To be called before Aeon starts any other program, and
    /// once: neither the line nor the file is there for a program that Aeon
    /// starts later.
    pub fn read(self) -> Result<Private, String> {
        let failed = |e: io::Error| format!("the key could not be read: {}", e.kind());
        match self {
            Self::Stdin => {
                if io::stdin().is_terminal() {
                    return Err("--key-stdin is for a program that hands over the key: \
                         typed here it would stand on the screen"
                        .into());
                }
                line(&mut stdin().map_err(failed)?)
            }
            Self::Fd(number) => line(&mut given(number)?),
            Self::File(path) => line(&mut private_open(&path)?),
        }
    }
}

/// The standard input without the buffer that the usual way to it has: a part
/// of the key would stay in that.
fn stdin() -> io::Result<File> {
    #[cfg(unix)]
    let own = std::os::fd::AsFd::as_fd(&io::stdin()).try_clone_to_owned()?;
    #[cfg(windows)]
    let own = std::os::windows::io::AsHandle::as_handle(&io::stdin()).try_clone_to_owned()?;
    Ok(own.into())
}

/// The open file with this number, which is closed after it was read: a
/// program that Aeon starts would get it, too.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn given(number: i32) -> Result<File, String> {
    use std::os::fd::FromRawFd;
    // SAFETY: this only asks about the number, whatever it is.
    let flags = unsafe { libc::fcntl(number, libc::F_GETFD) };
    // What Aeon opened itself is closed for other programs. Only what it was
    // started with is not.
    if flags == -1 || flags & libc::FD_CLOEXEC != 0 {
        return Err("--key-fd names no file that Aeon was started with".into());
    }
    // SAFETY: it is open, and nothing else in Aeon has it.
    Ok(unsafe { File::from_raw_fd(number) })
}

#[cfg(not(target_os = "linux"))]
fn given(_: i32) -> Result<File, String> {
    Err("--key-fd is for Linux: use --key-stdin or --key-file".into())
}

/// The key out of the first line, read byte by byte so that nothing behind it
/// is taken.
pub(super) fn line(from: &mut impl Read) -> Result<Private, String> {
    let mut line = Zeroizing::new([0; 128]);
    let mut len = 0;
    loop {
        let Some(to) = line.get_mut(len..len + 1) else {
            return Err("this is no reader's key of Aeon".into());
        };
        match from.read(to) {
            Ok(0) => break,
            Ok(_) if line[len] == b'\n' => break,
            Ok(_) => len += 1,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("the key could not be read: {}", e.kind())),
        }
    }
    let text = std::str::from_utf8(&line[..len]).unwrap_or_default();
    match text.trim_end_matches('\r') {
        "" => Err("no key came".into()),
        text => Private::parse(text),
    }
}

/// Make a key that is handed over at each start, in a new file that only this
/// account may read. Its public half is what is added as a reader. `state` is
/// this computer's state dir, if it has one: the key does not lie beside what
/// it opens.
pub fn new_key(file: &Path, state: Option<&Path>) -> Result<Public, String> {
    let file = &std::path::absolute(file).map_err(|e| e.to_string())?;
    outside(file, state, "reader's key", "copied")?;
    let key = Private::new()?;
    let line = key.line();
    let mut text = Zeroizing::new(String::with_capacity(line.len() + 1));
    text.push_str(&line);
    text.push('\n');
    private_file(file, &text)?;
    Ok(key.public())
}
