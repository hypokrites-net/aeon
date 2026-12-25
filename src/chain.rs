// SPDX-License-Identifier: BSD-3-Clause
//! The ledger as one chain: every record of a state dir has a number, the
//! hash of the record before it and its own, so that a record that was
//! changed, taken out, put in or moved shows.
//!
//! The records stand where they always stood, one canonical JSON object per
//! line: what Aeon records in `records/records.jsonl`, the events of its runs
//! in `events.jsonl`, those of prompt tuning in two more files beside the
//! first. One row of numbers runs through all of them. The members that
//! make the chain are plain texts and one number, so that the line stays a
//! CloudEvent and an Aeon from before the chain reads it as ever:
//!
//! | member | |
//! |---|---|
//! | `lmchain` | the form and the hash method, [`MARK`]; `none: WHY` on a record that could not join the chain |
//! | `lmseq` | the number, from 1 |
//! | `lmprev` | the hash of the record before, 64 zeros in the first |
//! | `lmhash` | this record's hash |
//! | `lmorigin` | reserved: the chain a record first stood in, when it was joined to another |
//! | `lmsig` | the machine that wrote it, how it signed, and the signature ([`crate::identity`]); `none: WHY` where one was wanted |
//!
//! The hash is SHA-256 over `aeon-ledger/1`, a newline and the line as it is
//! written, without its line end and without `,"lmhash":"..."`. So it covers
//! every other member, also those that this version does not know.
//!
//! The chain's own records are events of the kind `chain` in
//! `records/records.jsonl`; `what` says which: [`START`], [`OUTSIDE`],
//! [`HALF`], [`JOIN`] or [`BREAK`]. Nothing here ever changes or removes a line, and
//! nothing that is wrong with the chain keeps a record from being written.

mod anchor;
#[cfg(test)]
mod anchor_tests;
mod check;
mod cli;
mod follow;
mod index;
mod lock;
#[cfg(test)]
mod outside_tests;
mod sealed;
#[cfg(test)]
pub(crate) mod sealed_tests;
#[cfg(test)]
mod tests;
mod write;

pub use anchor::{anchor, leave};
pub(crate) use check::Status;
pub(crate) use cli::look;
pub use cli::{head, verify};
pub(crate) use follow::{note, seen, status};
pub(crate) use index::remember;
pub use sealed::{Keys, Locked};
pub(crate) use sealed::{Outer, placed};
pub use write::said;
pub(crate) use write::{append, append_signed, begin, seal};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The form of the chain and its hash method, as every record names them.
pub const MARK: &str = "aeon-ledger/1 sha256";
/// What the hash of a record starts with, so that it is one of nothing else.
const DOMAIN: &[u8] = b"aeon-ledger/1\n";
/// The hash "before" the first record.
pub(crate) const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The members of a record that belong to the chain, not to what it says.
pub(crate) const MEMBERS: [&str; 6] = ["lmchain", "lmseq", "lmprev", "lmhash", "lmorigin", "lmsig"];

/// The event kind of the chain's own records.
pub const EVENT: &str = "chain";
/// The first record: seals every file that was there before.
pub const START: &str = "start";
/// Seals lines that something else wrote after the start.
pub const OUTSIDE: &str = "outside";
/// Seals the rest of a write that was cut off.
pub const HALF: &str = "half";
/// Joins the two records that got one number behind the same record: two
/// systems wrote the folder at once and did not see each other's lock.
pub const JOIN: &str = "join";
/// Names what is wrong with the chain before it, and goes on.
pub const BREAK: &str = "break";

/// The event kind of a record that names a records' key of an encrypted
/// ledger and who opens it ([`sealed`]).
pub const KEYS: &str = "keys";

/// The file a record goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Log {
    Records,
    Events,
    /// What the prompt controllers decided.
    Prompt,
    /// What tuning runs cost.
    Tuning,
    /// Every record of an encrypted ledger, whichever of the others it is
    /// for: only the chain writes there ([`sealed`]).
    Sealed,
}

impl Log {
    /// The files that a record is for.
    pub(crate) const ALL: [Self; 4] = [Self::Records, Self::Events, Self::Prompt, Self::Tuning];

    /// Its name below the state dir, as the chain's records say it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Records => "records/records.jsonl",
            Self::Events => "events.jsonl",
            Self::Prompt => crate::prompt::ab::EVENTS,
            Self::Tuning => crate::prompt::tune::COST_LEDGER,
            Self::Sealed => "sealed/ledger.jsonl",
        }
    }
}

/// The records' keys of the ledger in `root` that count, in their order. None
/// while it is not encrypted. An error when the chain could not be read
/// whole: then nobody can say which keys count.
pub(crate) fn sets(root: &Path) -> Result<Vec<crate::seal::readers::Set>, String> {
    let status = status(root);
    match status.unread.first() {
        Some(why) => Err(format!("the chain could not be read: {why}")),
        None => Ok(status.keys.sets),
    }
}

/// How far the chain went when the last record was written. Only a note: it
/// saves reading the chain again, and shows an end that was cut off.
fn note_file(root: &Path) -> PathBuf {
    root.join("chain.json")
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let two = |b: &u8| [b >> 4, b & 15].map(|d| DIGITS[d as usize] as char);
    bytes.iter().flat_map(two).collect()
}

/// SHA-256 in lowercase hex.
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// The hash of a record: `line` without the member that holds it.
fn hash_of(line: &str, stated: &str) -> Option<String> {
    let member = format!(",\"lmhash\":\"{stated}\"");
    let at = line.find(&member)?;
    let mut hash = Sha256::new();
    hash.update(DOMAIN);
    hash.update(&line[..at]);
    hash.update(&line[at + member.len()..]);
    Some(hex(&hash.finalize()))
}

/// [`append`] for an event made as a value.
pub(crate) fn append_value(root: &Path, log: Log, event: &Value) -> std::io::Result<()> {
    match event {
        Value::Object(map) => append(root, log, map.clone()),
        _ => Err(std::io::Error::other("a record is an object")),
    }
}

/// Take the chain's members out of a record that is read for what it says.
pub(crate) fn strip(record: &mut Map<String, Value>) {
    for key in MEMBERS {
        record.remove(key);
    }
}

/// A new name that nothing else has.
pub(crate) fn name() -> String {
    let mut name = liminal_net::handshake::nonce();
    name.truncate(32);
    name
}
