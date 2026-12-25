// SPDX-License-Identifier: BSD-3-Clause
//! Who signed a record, by name. A key is known by its fingerprint, which
//! says nothing to a reader: [`Signer`] gives it the name, the kind and the
//! host that the ledger has for it, in the same words everywhere.

use super::keyring::Keyrings;
use super::{Book, IDENTITY, Identity, Kind, Refused, is_result, text};
use crate::ledger::archive::Unread;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// Why a statement that stands in the ledger twice is refused.
pub(super) const TWICE: &str = "it is told a second time";
/// What stands behind a fingerprint that nobody has a name for.
const NO_NAME: &str = "no name known";
/// Characters of a name; the rest would push the fingerprint off a line.
const LONGEST: usize = 64;

/// The owner of a key, as far as the ledger knows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Signer {
    pub fingerprint: String,
    /// None: no identity here has the key.
    pub name: Option<String>,
    /// `administrator`, `person`, `orchestrator`, `machine` or `recovery key`.
    pub role: &'static str,
    /// The host a machine signs for, by the ID it has now.
    pub host: Option<String>,
    /// The attached keyring that has the key, when no identity here has it.
    /// The name is that file's then, and says nothing of the ledger.
    pub keyring: Option<String>,
}

/// What came of looking at the signature of one record.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Signed {
    /// It is good: the key of whose word it is, then that of the machine
    /// that signed its place, where that is another.
    By(Vec<String>),
    /// By a key that no identity here has, so that nobody can check it.
    Unknown(String),
    Refused(String),
}

/// Whether a letter would break a line, turn it around or hide in it. A text
/// may hide in the last ones from a person, and not from a program.
pub(crate) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e01ef}')
}

/// Text from a file for a line of ours, without such letters.
pub(super) fn plain(text: &str) -> String {
    let text = text.trim().chars();
    text.map(|c| if hidden(c) { '?' } else { c }).collect()
}

/// The same for a name, which is not longer than one may be.
pub(super) fn plain_name(name: &str) -> String {
    plain(name).chars().take(LONGEST).collect()
}

/// The same for a text, of which no more than `most` characters show.
pub(super) fn plain_cut(text: &str, most: usize) -> String {
    let text = plain(text);
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// `SHA256:V8ZQYu3d…`: enough to tell one key from another at a glance.
fn short(fingerprint: &str) -> String {
    let short: String = fingerprint.chars().take("SHA256:".len() + 8).collect();
    match short.len() < fingerprint.len() {
        true => format!("{short}…"),
        false => short,
    }
}

/// Whether it is the fingerprint of a key, and no other word.
pub(crate) fn is_fingerprint(word: &str) -> bool {
    let letter = |b: u8| b.is_ascii_alphanumeric() || b == b'+' || b == b'/';
    word.strip_prefix("SHA256:")
        .is_some_and(|hash| hash.len() == 43 && hash.bytes().all(letter))
}

impl Signer {
    fn host(&self) -> Option<&str> {
        let machine = self.role == Kind::Machine.name();
        machine.then(|| self.host.as_deref().unwrap_or("host not known"))
    }

    /// Its name, when it is a machine's.
    pub fn machine(&self) -> Option<String> {
        self.host()?;
        self.name.as_deref().map(plain_name)
    }

    pub fn short(&self) -> String {
        short(&self.fingerprint)
    }

    /// Behind `signed by`. Every machine's key may have the same plain name,
    /// so its host always stands with it.
    pub fn say(&self) -> String {
        if let Some(ring) = &self.keyring {
            return self.in_keyring(ring, &short(&self.fingerprint));
        }
        match (&self.name, self.host()) {
            (Some(name), Some(host)) => format!("{} · {}", plain_name(name), plain_name(host)),
            (Some(name), None) => plain_name(name),
            (None, _) => format!("{}, {NO_NAME}", short(&self.fingerprint)),
        }
    }

    /// A name from an attached file never stands without that file.
    fn in_keyring(&self, ring: &str, print: &str) -> String {
        let name = self.name.as_deref().map(plain_name);
        let name = name.unwrap_or_else(|| print.to_owned());
        format!(
            "{name} (keyring {}), not an identity here",
            plain_name(ring)
        )
    }

    /// Name, kind and host, then the fingerprint, short or whole.
    pub fn line(&self, whole: bool) -> String {
        let print = match whole {
            true => self.fingerprint.clone(),
            false => short(&self.fingerprint),
        };
        if let Some(ring) = &self.keyring {
            let said = self.in_keyring(ring, &print);
            return match self.name {
                Some(_) => format!("{said} · {print}"),
                None => said,
            };
        }
        let Some(name) = &self.name else {
            return format!("{print}, {NO_NAME}");
        };
        let mut words = vec![plain_name(name)];
        // `machine` says both.
        if name != self.role {
            words.push(self.role.into());
        }
        words.extend(self.host().map(plain_name));
        words.push(print);
        words.join(" · ")
    }

    pub fn json(&self) -> Value {
        json!({"fingerprint": self.fingerprint, "name": self.name, "kind": self.role,
            "host": self.host, "keyring": self.keyring})
    }
}

impl Signed {
    /// The key whose word the record is.
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::By(keys) => keys.first().map(String::as_str),
            Self::Unknown(key) => Some(key),
            Self::Refused(_) => None,
        }
    }

    /// Every key that signed it.
    pub fn keys(&self) -> &[String] {
        match self {
            Self::By(keys) => keys,
            Self::Unknown(key) => std::slice::from_ref(key),
            Self::Refused(_) => &[],
        }
    }
}

/// Behind a record: who signed it, or that its signature is refused.
pub(crate) fn say(signed: &Signed, of: impl Fn(&str) -> Signer) -> String {
    match (signed, signed.key()) {
        (Signed::Refused(why), _) => format!("signature refused: {why}"),
        (_, Some(key)) => format!("signed by {}", of(key).say()),
        (_, None) => String::new(),
    }
}

impl Book {
    /// Who has the key with this fingerprint.
    pub fn signer(&self, fingerprint: &str) -> Signer {
        let mut signer = Signer {
            fingerprint: fingerprint.to_owned(),
            name: None,
            role: "",
            host: None,
            keyring: None,
        };
        if let Some(i) = self.owner(fingerprint) {
            signer.name = Some(i.name.clone());
            signer.role = i.role();
            if i.kind == Kind::Machine {
                let host = self.hosts.of_machine(i.first).map(crate::host::Host::name);
                signer.host = host.map(str::to_owned);
            }
        } else if let Some(first) = self.recovery_keys.get(fingerprint) {
            signer.name = Some(format!("recovery key of {}", self.all[*first].name));
            signer.role = "recovery key";
        }
        signer
    }

    fn owner(&self, fingerprint: &str) -> Option<&Identity> {
        self.all.iter().rfind(|i| i.fingerprint == fingerprint)
    }

    /// The signature of the record `e`, read again by itself. None: it has
    /// none. That its signer may not do what it says is another matter
    /// ([`Book::refused`]).
    pub fn signed(&self, e: &Value) -> Option<Signed> {
        let place = text(e, "lmsig").filter(|s| !s.starts_with("none"));
        let place = place.map(|s| s.split(' ').next().unwrap_or_default());
        let word = text(e, "sig").map(|_| text(e, "signer").unwrap_or_default());
        let key = word.or(place)?;
        if !is_fingerprint(key) {
            return Some(Signed::Refused("it is damaged".into()));
        }
        if !self.known(key) {
            return Some(Signed::Unknown(key.to_owned()));
        }
        let good = match word {
            Some(_) => self.said(e, key),
            None => self.place(e).map(|_| ()),
        };
        Some(match good {
            Ok(()) => {
                let mut keys = vec![key.to_owned()];
                keys.extend(place.filter(|p| *p != key).map(str::to_owned));
                Signed::By(keys)
            }
            // Which key it is stands beside it, or nobody can say.
            Err(why) => {
                let machine = place.and_then(|key| self.owner(key));
                let named = machine.map(|i| format!("machine {}: ", i.name));
                Signed::Refused(named.map_or(why.clone(), |named| why.replace(&named, "")))
            }
        })
    }

    /// Whether the statement `e` is one that the key signed, here and once.
    fn said(&self, e: &Value, key: &str) -> Result<(), String> {
        let number = e["lmseq"].as_u64();
        let twice = |r: &Refused| r.number == number && r.why == TWICE;
        if number.is_some() && self.refused.iter().any(twice) {
            return Err(TWICE.into());
        }
        let Some(i) = self.owner(key) else {
            let held = self.recovery.values().find(|r| r.fingerprint() == key);
            if let Some(held) = held {
                return self.fits(e, held.key(), false).map(|_| ());
            }
            // Of one that was replaced only the word of the book is left.
            let refused = self.refused.iter().find(|r| r.number == number);
            return match refused {
                Some(r) => Err(r.why.clone()),
                None if number.is_some() && e["event"] == IDENTITY && e["op"] == "recover" => {
                    Ok(())
                }
                None => Err("the recovery key was replaced".into()),
            };
        };
        self.fits(e, &i.held.key, false)?;
        let number = number.unwrap_or(0);
        if i.number > number {
            return Err(format!(
                "the key was nobody's here before number {}",
                i.number
            ));
        }
        if let Some((at, _)) = i.retired.as_ref().filter(|(at, _)| *at < number) {
            return Err(format!("the key of {} was retired at number {at}", i.name));
        }
        match text(e, "by") {
            Some(name) if name != i.name => Err("the name does not match the signing key".into()),
            _ => Ok(()),
        }
    }
}

/// The names of the ledger, and behind them those of the attached keyrings.
#[derive(Clone, Copy)]
pub(crate) struct Names<'a> {
    pub book: &'a Book,
    pub rings: &'a Keyrings,
}

impl Names<'_> {
    pub fn signer(&self, fingerprint: &str) -> Signer {
        self.rings.name(self.book.signer(fingerprint))
    }

    /// The signature of `e`. A key that only a keyring has stays unknown to
    /// the ledger, but a signature that does not fit it is not told as its.
    pub fn signed(&self, e: &Value) -> Option<Signed> {
        let signed = self.book.signed(e)?;
        match &signed {
            Signed::Unknown(key) => match self.rings.fits(e, key) {
                Some(Err(why)) => Some(Signed::Refused(why)),
                _ => Some(signed),
            },
            _ => Some(signed),
        }
    }

    /// Of all records given, how many each key signed, the first and the
    /// last; the key that signed last is first.
    pub(super) fn tally<'a>(&self, events: impl Iterator<Item = &'a Value>) -> Vec<Tally> {
        let mut keys: BTreeMap<String, (u64, String, String)> = BTreeMap::new();
        for e in events {
            let Some(signed) = self.signed(e) else {
                continue;
            };
            let ts = text(e, "ts").or_else(|| text(e, "time"));
            let ts = ts.unwrap_or_default();
            for key in signed.keys() {
                let (records, first, last) = keys.entry(key.clone()).or_default();
                *records += 1;
                if first.is_empty() || !ts.is_empty() && ts < first.as_str() {
                    *first = ts.to_owned();
                }
                if ts > last.as_str() {
                    *last = ts.to_owned();
                }
            }
        }
        let tally = |(key, (records, first, last)): (String, _)| Tally {
            signer: self.signer(&key),
            records,
            first,
            last,
        };
        let mut all: Vec<_> = keys.into_iter().map(tally).collect();
        all.sort_by(|a, b| b.last.cmp(&a.last));
        all
    }
}

/// What one key signed.
#[derive(Clone, Debug, PartialEq)]
pub struct Tally {
    pub(crate) signer: Signer,
    pub records: u64,
    pub first: String,
    pub last: String,
}

impl Tally {
    pub fn json(&self) -> Value {
        let mut doc = self.signer.json();
        doc["records"] = self.records.into();
        doc["first"] = self.first.as_str().into();
        doc["last"] = self.last.as_str().into();
        doc
    }

    pub fn say(&self) -> String {
        let s = if self.records == 1 { "" } else { "s" };
        let last = match self.last.is_empty() {
            true => String::new(),
            false => format!(", the last {}", plain(&self.last)),
        };
        format!(
            "signed by {}: {} record{s}{last}",
            self.signer.line(true),
            self.records
        )
    }
}

/// The signed records of the run `id`, in the order of the chain: number,
/// event and who signed it.
pub(crate) fn of_run(root: &Path, id: &str) -> Result<Vec<Value>, Unread> {
    let (book, events) = super::audit::read(root)?;
    let rings = Keyrings::load(root);
    let names = Names {
        book: &book,
        rings: &rings,
    };
    let about = |e: &&Value| ["run_id", "lmrun", "replaces"].iter().any(|k| e[*k] == id);
    let mut out: Vec<_> = events
        .iter()
        .chain(&book.marks.results)
        .filter(about)
        .filter(|e| e["event"] != IDENTITY && e["lmseq"].is_u64())
        .filter_map(|e| {
            let signed = names.signed(e)?;
            let what = if is_result(e) {
                "result"
            } else {
                text(e, "event")?
            };
            let mut doc = match signed.key() {
                Some(key) => names.signer(key).json(),
                None => json!({}),
            };
            doc["number"] = e["lmseq"].clone();
            doc["event"] = what.into();
            doc["say"] = say(&signed, |key| names.signer(key)).into();
            if let Signed::Refused(why) = &signed {
                doc["refused"] = why.as_str().into();
            }
            Some(doc)
        })
        .collect();
    out.sort_by_key(|d| d["number"].as_u64());
    Ok(out)
}
