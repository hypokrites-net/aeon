// SPDX-License-Identifier: BSD-3-Clause
//! What `aeon ledger verify` and `aeon identity lookup` say about the keys.

use super::keyring::Keyrings;
use super::{Book, Marks, Names, Refused, Tally};
use crate::ledger::archive::Unread;
use serde_json::{Value, json};
use std::path::Path;

/// What each key signed, of the records and the results.
fn tally(root: &Path, book: &Book, events: &[Value]) -> Vec<Tally> {
    let rings = &Keyrings::load(root);
    let signed = events.iter().filter(|e| e["lmseq"].is_u64());
    Names { book, rings }.tally(signed.chain(&book.marks.results))
}

/// The book of a state dir with the results of its runs, and its records.
pub(super) fn read(root: &Path) -> Result<(Book, Vec<Value>), Unread> {
    let events = crate::strike::rows(root)?;
    let book = Book::read(&events, Marks::read(root, true)?).0;
    Ok((book, events))
}

/// The book of a state dir, and what each key signed there.
pub(super) fn signatures(root: &Path) -> Result<(Book, Vec<Tally>), Unread> {
    let (book, events) = read(root)?;
    let keys = tally(root, &book, &events);
    Ok((book, keys))
}

/// What `aeon ledger verify` says about the signatures of `root`. None when
/// nobody has an identity.
pub(crate) fn audit(root: &Path) -> Result<Option<Audit>, Unread> {
    let (mut book, events) = read(root)?;
    let keys = tally(root, &book, &events);
    book.results(&events);
    if book.all.is_empty() && book.refused.is_empty() && keys.is_empty() {
        return Ok(None);
    }
    Ok(Some(Audit {
        identities: book.live().count() as u64,
        signed: book.signed,
        unsigned: book.unsigned,
        keys,
        recovered: book
            .all
            .iter()
            .filter(|i| i.recovered)
            .map(|i| Recovered {
                number: i.number,
                name: i.name.clone(),
                fingerprint: i.fingerprint.clone(),
            })
            .collect(),
        refused: book.refused,
    }))
}

/// A key that was named with a recovery key.
#[derive(Clone, Debug, PartialEq)]
pub struct Recovered {
    pub number: u64,
    pub name: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Audit {
    pub identities: u64,
    pub signed: u64,
    pub unsigned: u64,
    /// What each key signed, the one that signed last first.
    pub keys: Vec<Tally>,
    pub recovered: Vec<Recovered>,
    pub refused: Vec<Refused>,
}

impl Audit {
    pub fn json(&self) -> Value {
        let recovered = self.recovered.iter();
        let recovered: Vec<_> = recovered
            .map(|r| json!({"number": r.number, "name": r.name, "fingerprint": r.fingerprint}))
            .collect();
        json!({"identities": self.identities, "signed": self.signed, "unsigned": self.unsigned,
            "keys": self.keys.iter().map(Tally::json).collect::<Vec<_>>(),
            "recovered": recovered,
            "refused": self.refused.iter().map(Refused::json).collect::<Vec<_>>()})
    }
}
