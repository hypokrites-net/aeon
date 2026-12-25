// SPDX-License-Identifier: BSD-3-Clause
//! The chain of an encrypted ledger. A record is written as a locked line: in
//! the clear stand its place in the chain, its time in seconds and the number
//! of the records' key, and all that it says is in `lmbox`, locked for that
//! key ([`crate::seal`]). The hash and the machine's signature are made over
//! the line as it is written. So anybody checks that nothing was changed,
//! removed or reordered, and only a reader knows what was recorded.
//!
//! | member | |
//! |---|---|
//! | `lmbox` | the record, locked, filled to the next 512 bytes |
//! | `lmkey` | the number of the records' key that opens it |
//! | `ts` | when, in seconds |
//! | `lmpub` | on a record that names a signing key: that key, without a name |
//!
//! A line that could not join the chain says `none: outside` and no more.
//!
//! Which key locks is said by `keys` records ([`KEYS`]): each holds one
//! records' key and who opens it ([`Set`]), numbered from 1, and is signed by
//! the administrator. They are written in the clear, as are the chain's own
//! records: neither says anything of what was recorded, and a writer has to
//! read both without a key. A `keys` record that the administrator did not
//! sign does not count: whoever can add a line could name itself a reader.

use super::{KEYS, Log, MARK, MEMBERS};
use crate::seal::Place;
use crate::seal::readers::{Ring, Set};
use crate::sign::{self, Purpose};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use zeroize::Zeroizing;

/// What a locked line says in place of the reason why it is outside the chain.
pub(crate) const NONE: &str = "none: outside";
/// Inside a locked record: the file it would stand in, were it not locked.
const LOG: &str = "lmlog";
/// The members of a `keys` record: public keys, locked keys and what binds
/// them to this ledger. Nothing in them names anybody.
const OF_KEYS: [&str; 10] = [
    "after", "chain", "event", "lmpub", "machine", "nonce", "set", "sig", "signer", "ts",
];

/// Whether a record is a `keys` record and holds nothing else: only then is
/// it written in the clear.
pub(super) fn is_keys(event: &Map<String, Value>) -> bool {
    let known = |key: &String| OF_KEYS.contains(&key.as_str()) || MEMBERS.contains(&key.as_str());
    event.get("event").is_some_and(|e| e == KEYS)
        && event.keys().all(known)
        && event
            .get("set")
            .is_some_and(|set| Set::deserialize(set).is_ok())
}

/// The time of a record in whole seconds: its own, or now.
fn seconds(event: &Map<String, Value>) -> String {
    let named = ["ts", "time"].iter().find_map(|k| event.get(*k)?.as_str());
    let at = named.and_then(crate::report::records::parse_time);
    crate::clock::seconds(at.unwrap_or_else(crate::clock::now))
}

/// The line of a record for `log`, locked with the key of `set`. With
/// `lmseq` and `lmprev` it is one of the chain, without them one outside it.
/// An error when it can't be locked: it is never written in the clear then.
pub(super) fn lock(
    set: &Set,
    log: Log,
    mut event: Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let ts = seconds(&event);
    let (number, prev) = (event.remove("lmseq"), event.remove("lmprev"));
    let chain = match number.is_some() {
        true => {
            event.remove("lmchain");
            MARK
        }
        // Why it is outside stays inside.
        false => NONE,
    };
    let identity = event
        .get("event")
        .is_some_and(|e| e == crate::identity::IDENTITY);
    // A key as it is written, and nothing that only stands in its place.
    let shown = event.get("key").filter(|_| identity);
    let shown = shown.and_then(|key| sign::Public::parse(key.as_str()?).ok());
    let shown = shown.map(|key| Value::from(key.line()));
    event.insert(LOG.into(), log.name().into());
    let text = crate::canonical::to_string(&event).map(Zeroizing::new);
    let text = text.map_err(|e| format!("the record could not be locked: {e}"))?;
    let place = Place {
        chain,
        seq: number.as_ref().and_then(Value::as_u64).unwrap_or(0),
        prev: prev.as_ref().and_then(Value::as_str).unwrap_or_default(),
        ts: &ts,
        key: set.number,
    };
    let locked = crate::seal::lock(&set.key, &place, &text)?;
    let mut line = Map::new();
    line.insert("lmbox".into(), locked.into());
    line.insert("lmchain".into(), chain.into());
    line.insert("lmkey".into(), set.number.into());
    line.extend(number.map(|number| ("lmseq".to_owned(), number)));
    line.extend(prev.map(|prev| ("lmprev".to_owned(), prev)));
    line.extend(shown.map(|key| ("lmpub".to_owned(), key)));
    line.insert("ts".into(), ts.into());
    Ok(line)
}

/// What stands in the clear on a locked line.
#[derive(Deserialize)]
pub(crate) struct Outer<'a> {
    #[serde(borrow)]
    lmbox: Cow<'a, str>,
    #[serde(borrow, default)]
    lmchain: Cow<'a, str>,
    #[serde(default)]
    pub lmseq: Option<u64>,
    #[serde(borrow, default)]
    lmprev: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub lmhash: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    lmsig: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    ts: Cow<'a, str>,
    /// The number of the records' key.
    #[serde(default)]
    pub lmkey: u64,
}

impl<'a> Outer<'a> {
    /// None unless `line` is a locked one.
    pub fn read(line: &'a str) -> Option<Self> {
        line.contains("\"lmbox\"")
            .then(|| serde_json::from_str(line).ok())?
    }

    /// The record as readers take it, and the file that it belongs to: what
    /// was locked, with its place in the chain as the line has it. Whatever
    /// the locked text says of its place itself is not taken.
    pub fn open(&self, ring: &Ring) -> Result<(Log, String), String> {
        let place = Place {
            chain: &self.lmchain,
            seq: self.lmseq.unwrap_or(0),
            prev: self.lmprev.as_deref().unwrap_or_default(),
            ts: &self.ts,
            key: self.lmkey,
        };
        let text = ring.read(&place, &self.lmbox)?;
        let Ok(Value::Object(mut record)) = serde_json::from_str(&text) else {
            return Err("it holds no record".into());
        };
        let named = record.remove(LOG);
        let named = named.as_ref().and_then(Value::as_str);
        let log = Log::ALL.into_iter().find(|log| named == Some(log.name()));
        let why = record.remove("lmchain");
        super::strip(&mut record);
        let text = |value: &Cow<str>| Value::from(value.as_ref());
        match self.lmseq {
            Some(number) => {
                record.insert("lmchain".into(), text(&self.lmchain));
                record.insert("lmseq".into(), number.into());
                let rest = [
                    ("lmprev", &self.lmprev),
                    ("lmhash", &self.lmhash),
                    ("lmsig", &self.lmsig),
                ];
                for (key, value) in rest {
                    record.extend(value.as_ref().map(|value| (key.to_owned(), text(value))));
                }
            }
            None => {
                let why = why.filter(|why| why.as_str().is_some_and(|w| w.starts_with("none")));
                record.insert("lmchain".into(), why.unwrap_or_else(|| NONE.into()));
            }
        }
        let text = crate::canonical::to_string(&record).map_err(|e| e.to_string())?;
        Ok((log.unwrap_or(Log::Records), text))
    }

    /// Whether a machine signed the line.
    pub fn signed(&self) -> bool {
        self.lmsig.as_ref().is_some_and(|s| !s.starts_with("none"))
    }
}

/// What the machine's signature of a line covers: all of it but the hash and
/// the signature. None when it is no record.
pub(crate) fn placed(line: &str) -> Option<String> {
    let Ok(Value::Object(mut all)) = serde_json::from_str(line) else {
        return None;
    };
    all.remove("lmhash");
    all.remove("lmsig");
    Some(crate::canonical::text(&Value::Object(all)))
}

/// The records' keys of a chain, as its `keys` records name them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Keys {
    /// Those that count, in their order: the last one locks.
    #[serde(default)]
    pub sets: Vec<Set>,
    /// The fingerprint of the key that signs them: the administrator's when
    /// the first was made.
    #[serde(default)]
    signer: Option<String>,
    /// The `keys` records that do not count, by their numbers, and why.
    #[serde(skip)]
    pub refused: Vec<(u64, String)>,
}

/// What a `keys` record names, once its own signature is found good.
#[derive(Clone, Debug)]
pub(super) struct Named {
    set: Set,
    /// The fingerprint of the key that signed it.
    signer: String,
    chain: String,
}

/// Read a `keys` record: the set in it, when the key that it shows signed it.
pub(super) fn named(line: &str) -> Result<Named, String> {
    let all = serde_json::from_str(line).map_err(|_| "it is damaged".to_owned())?;
    named_in(&all)
}

/// [`named`] of a record that was read already, or is about to be written.
pub(super) fn named_in(all: &Map<String, Value>) -> Result<Named, String> {
    #[derive(Deserialize)]
    struct Line {
        set: Set,
        lmpub: String,
        signer: String,
        sig: String,
        chain: String,
    }
    let damaged = |_| "it is damaged".to_owned();
    if !is_keys(all) {
        return Err("it holds more than the keys".into());
    }
    let read = Line::deserialize(Value::Object(all.clone())).map_err(damaged)?;
    let key = sign::Public::parse(&read.lmpub)?;
    if key.fingerprint() != read.signer {
        return Err("another key signed it than the one that it shows".into());
    }
    let text = crate::identity::statement(all);
    sign::verify(&key, &sign::message(Purpose::Statement, &text), &read.sig)?;
    Ok(Named {
        set: read.set,
        signer: read.signer,
        chain: read.chain,
    })
}

impl Keys {
    /// The key that locks now.
    pub(crate) fn last(&self) -> Option<&Set> {
        self.sets.last()
    }

    /// Whether the ledger has no records' key: it is not encrypted.
    pub(super) fn none(&self) -> bool {
        self.sets.is_empty()
    }

    /// Take the `keys` record with the number `number` of the chain `chain`,
    /// or say why it does not count. `admin` gives the fingerprint of the
    /// administrator's key before a number: it is asked for the first set
    /// only. Every later one has to be signed by the key that signed the one
    /// before, which a writer checks without reading a record. An error when
    /// `admin` can't tell: then the record is neither taken nor refused.
    pub(super) fn take(
        &mut self,
        number: u64,
        named: Result<Named, String>,
        chain: Option<&str>,
        admin: Admin,
    ) -> Result<(), String> {
        let named = match named {
            Ok(named) => named,
            Err(why) => {
                self.refused.push((number, why));
                return Ok(());
            }
        };
        let next = self.last().map_or(1, |set| set.number.saturating_add(1));
        let why = if chain != Some(named.chain.as_str()) {
            Some("it was made for another ledger".to_owned())
        } else if named.set.number != next {
            Some(format!(
                "it holds the records' key {}, and the next one is {next}",
                named.set.number
            ))
        } else {
            let by = match &self.signer {
                Some(by) => Some(by.clone()),
                None => admin(number)?,
            };
            match by {
                Some(by) if by == named.signer => None,
                Some(_) => Some("the administrator did not sign it".to_owned()),
                None => Some("nobody was the administrator when it was written".to_owned()),
            }
        };
        match why {
            None => {
                self.sets.push(named.set);
                self.signer = Some(named.signer);
            }
            Some(why) => self.refused.push((number, why)),
        }
        Ok(())
    }
}

/// Gives the fingerprint of the administrator's key before the record with a
/// number, None when nobody was the administrator then. An error when the
/// records before it can't be read.
pub(super) type Admin<'a> = &'a mut dyn FnMut(u64) -> Result<Option<String>, String>;

/// What shows of a locked ledger to who has no key for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Locked {
    /// Why its records do not open here.
    pub why: String,
    /// How many records are locked.
    pub records: u64,
    /// Records of the chain that a machine signed, and its signature fits a
    /// key that the ledger shows. Whose key that is needs a reader.
    pub signed: u64,
    /// Those whose signature does not fit, by their numbers, and why.
    pub refused: Vec<(u64, String)>,
}

impl Locked {
    pub fn json(&self) -> Value {
        let refused = self.refused.iter();
        let refused: Vec<_> = refused
            .map(|(number, why)| serde_json::json!({"number": number, "why": why}))
            .collect();
        serde_json::json!({"why": self.why, "records": self.records, "signed": self.signed,
            "refused": refused})
    }
}

/// Check the machines' signatures of every record in `texts`, the files of a
/// chain as they are, against the public keys that stand there in the clear.
pub(super) fn look(texts: &BTreeMap<String, Vec<u8>>, why: String) -> Locked {
    let lines = || {
        let all = texts.values().flat_map(|text| text.split(|b| *b == b'\n'));
        all.filter_map(|line| std::str::from_utf8(line).ok())
    };
    let mut keys = HashMap::new();
    let mut out = Locked {
        why,
        ..Locked::default()
    };
    for line in lines() {
        let locked = Outer::read(line).is_some();
        out.records += u64::from(locked);
        if !line.contains("\"lmpub\"") && !line.contains(crate::identity::IDENTITY) {
            continue;
        }
        let read: Value = serde_json::from_str(line).unwrap_or_default();
        let named = !locked && read["event"] == crate::identity::IDENTITY;
        let shown = [
            read["lmpub"].as_str(),
            read["key"].as_str().filter(|_| named),
        ];
        for key in shown.into_iter().flatten() {
            if let Ok(key) = sign::Public::parse(key) {
                keys.insert(key.fingerprint(), key);
            }
        }
    }
    for line in lines().filter(|line| line.contains("\"lmsig\"")) {
        let read: Value = serde_json::from_str(line).unwrap_or_default();
        let (Some(number), Some(sig)) = (read["lmseq"].as_u64(), read["lmsig"].as_str()) else {
            continue;
        };
        if sig.starts_with("none") {
            continue;
        }
        let good = sig
            .split_once(' ')
            .ok_or("the machine's signature is damaged".to_owned());
        let good = good.and_then(|(name, sig)| {
            let key = keys.get(name).ok_or("the ledger shows no key for it")?;
            let text = placed(line).unwrap_or_default();
            sign::verify(key, &sign::message(Purpose::Record, &text), sig)
        });
        match good {
            Ok(()) => out.signed += 1,
            Err(why) => out.refused.push((number, why)),
        }
    }
    out.refused.sort();
    out
}
