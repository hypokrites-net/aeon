// SPDX-License-Identifier: BSD-3-Clause
//! Who may say what in the ledger. Persons, orchestrators and machines have
//! an identity: a name with a public key, itself a record, with those who
//! vouched for it. [`Book`] reads the records in the order of the chain and
//! says of every decision whether it counts and who made it.
//!
//! | who | may |
//! |---|---|
//! | the person a task is for | decide on its runs, and overrule their orchestrator |
//! | the orchestrator that created it | decide on its runs, unless it did the work too |
//! | the worker | report; it has no identity |
//! | anybody else | flag with evidence, and dispute |
//! | the administrator | settle a dispute |
//!
//! A decision is a statement: a signed record that names the run, what is
//! decided and why, the chain it was made for (`chain`), the last record
//! before it was made (`after`), a word used once (`nonce`) and the machine
//! that signs its place in the chain (`machine`). So it fits no other run and
//! no other ledger, it cannot be told twice, and it counts only where it was
//! written first.
//!
//! Until the first person has an identity nothing is asked for a signature,
//! and decisions count as they always did, marked as unsigned.

mod act;
mod audit;
mod changes;
mod cli;
mod fetch;
pub(crate) mod keyring;
mod lookup;
mod marks;
mod online;
mod pgp;
mod source;
#[cfg(test)]
pub(crate) mod tests;
mod who;
mod words;

pub(crate) use act::{
    Machine, bind, created, deciding, first_person, machine, mine, no_person, on_terminal,
    one_at_a_time, sign_all, signing, working_machine,
};
pub(crate) use audit::audit;
pub use audit::{Audit, Recovered};
pub use cli::{doctor, execute};
pub(crate) use cli::{ending, good_name, in_time, public, run, worker};
pub(crate) use keyring::Keyrings;
use marks::Seals;
pub(crate) use marks::{Marks, is_result, rows};
pub use who::Tally;
pub(crate) use who::{Names, Signed, Signer, hidden, of_run, say};
pub(crate) use words::{same_model, saying, visible};

use crate::ledger::archive::Unread;
use crate::sign::{self, Held, Public, Purpose};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// The event kinds of identities, of a task's creation and of a dispute.
pub const IDENTITY: &str = "identity";
pub const CREATED: &str = "created";
pub const DISPUTE: &str = "dispute";

/// Where an unnumbered line belongs in replay.
pub(crate) const AFTER: &str = "lmafter";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Person,
    Orchestrator,
    Machine,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Person, Self::Orchestrator, Self::Machine];

    pub fn name(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Orchestrator => "orchestrator",
            Self::Machine => "machine",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// One key of an identity. A rotation gives the identity another one.
#[derive(Clone, Debug)]
pub struct Identity {
    pub name: String,
    pub kind: Kind,
    pub held: Held,
    pub fingerprint: String,
    /// The model an orchestrator is, to know its own work.
    pub model: Option<String>,
    pub admin: bool,
    /// Who vouched for it, in the order they did.
    pub vouched: Vec<String>,
    /// The corresponding identities, independent of name reuse and rotation.
    vouchers: Vec<usize>,
    pub ts: String,
    /// The number of its record.
    pub number: u64,
    /// Since which number it signs nothing more, and why.
    pub retired: Option<(u64, String)>,
    /// The first key of the same identity.
    first: usize,
    /// It was named with the recovery key, as the one before was lost.
    pub recovered: bool,
}

/// The public half of a recovery key.
#[derive(Clone, Debug)]
pub struct Recovery {
    key: Public,
    /// The number of its record.
    number: u64,
}

impl Recovery {
    pub fn fingerprint(&self) -> String {
        self.key.fingerprint()
    }

    pub fn key(&self) -> &Public {
        &self.key
    }
}

impl Identity {
    /// Its part, as it stands beside its name.
    pub fn role(&self) -> &'static str {
        match self.admin {
            true => "administrator",
            false => self.kind.name(),
        }
    }

    /// The first key of the same identity.
    pub(crate) fn first(&self) -> usize {
        self.first
    }

    /// Trusted: the first person by itself, others by who vouched.
    pub fn trusted(&self) -> bool {
        self.admin || !self.vouched.is_empty()
    }

    pub fn json(&self) -> Value {
        json!({"name": self.name, "kind": self.kind.name(), "admin": self.admin,
            "model": self.model, "fingerprint": self.fingerprint, "public_key": self.held.key.line(),
            "method": self.held.key.describe(), "keeping": self.held.keeping,
            "vouched_by": self.vouched, "ts": self.ts, "number": self.number,
            "recovered": self.recovered,
            "retired": self.retired.as_ref().map(|(n, why)| json!({"number": n, "reason": why}))})
    }
}

/// Who made a decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct By {
    pub name: String,
    /// `administrator`, `person`, `orchestrator` or `unsigned`.
    pub role: String,
}

impl By {
    pub fn say(&self) -> String {
        format!("{} ({})", self.name, self.role)
    }
}

/// What a decision in the records is worth.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Counts(By, Rank),
    Refused(String),
}

/// Decisions of a higher one stand over those of a lower one; of the same,
/// the one that was made later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank {
    pub tier: Tier,
    /// The record it was made after.
    pub after: u64,
    pub number: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// From before anybody had an identity.
    #[default]
    Unsigned,
    Orchestrator,
    Person,
    Settled,
}

/// A record whose signature or right is not good, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub number: Option<u64>,
    pub event: String,
    pub run: Option<String>,
    pub by: Option<String>,
    pub why: String,
    nonce: Option<String>,
}

impl Refused {
    pub fn json(&self) -> Value {
        json!({"number": self.number, "event": self.event, "run_id": self.run, "by": self.by,
            "why": self.why})
    }

    pub fn say(&self) -> String {
        let number = self.number.map(|n| format!("number {n}, "));
        let run = self.run.as_ref().map(|r| format!(" on {r}"));
        let by = self.by.as_ref().map(|b| format!(" by {b}"));
        format!(
            "{}{}{}{}: {}",
            number.unwrap_or_default(),
            self.event,
            run.unwrap_or_default(),
            by.unwrap_or_default(),
            self.why
        )
    }
}

/// Who a task is from and for.
#[derive(Clone, Debug)]
struct Created {
    /// The orchestrator and the person, by their first keys.
    orchestrator: usize,
    /// The key in use when the task was created, before any later model change.
    creator: usize,
    person: usize,
}

/// A record as it is read for what it says.
pub(crate) fn bare(mut event: Value) -> Value {
    if let Value::Object(map) = &mut event {
        map.remove(AFTER);
        crate::chain::strip(map);
    }
    event
}

fn text<'a>(e: &'a Value, key: &str) -> Option<&'a str> {
    e[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// What a statement's signature covers: all of it but the signature, and
/// without its place in the chain, which it does not have yet.
pub(crate) fn statement(event: &Map<String, Value>) -> String {
    let mut event = event.clone();
    crate::chain::strip(&mut event);
    event.remove(AFTER);
    event.remove("sig");
    crate::canonical::text(&Value::Object(event))
}

/// What the signature of a record in its place covers. One that was read out
/// of an encrypted ledger was signed as the line that it is locked in.
fn placed(event: &Value) -> String {
    if let Some(line) = crate::ledger::source::signed(event) {
        return line;
    }
    let mut event = event.clone();
    if let Value::Object(map) = &mut event {
        map.remove("lmhash");
        map.remove("lmsig");
    }
    crate::canonical::text(&event)
}

/// The fingerprint of the administrator's key before the record `number` was
/// written. `logs` and `records` are the files of the chain as they are, the
/// records by their names in their folder: the first records' key of a ledger
/// is named when all before it stands in the clear, so that a writer without
/// a key can ask this.
pub(crate) fn admin_before(
    logs: &[(crate::chain::Log, String)],
    records: &[(String, String)],
    number: u64,
) -> Option<String> {
    let mut marks = Marks {
        read: true,
        ..Marks::default()
    };
    for (log, text) in logs {
        marks.add(log.name(), text, false);
    }
    let mut events = rows(records);
    events.retain(|e| e["lmseq"].as_u64().is_some_and(|n| n < number));
    let book = Book::read(&events, marks).0;
    book.admin().map(|at| book.all[at].fingerprint.clone())
}

/// Name a records' key of the ledger and who opens it: `set` is written as a
/// `keys` record that the administrator signs, whose key this account has to
/// have. From then on records are locked with it. An error when the chain
/// does not take it.
pub fn name_readers(
    root: &Path,
    keys: &dyn sign::Keys,
    set: &crate::seal::readers::Set,
) -> Result<(), String> {
    let book = Book::load(root, false)?;
    let who = book.admin().map(|at| &book.all[at]);
    let who = who.ok_or("nobody is the administrator yet, who names the ledger's readers")?;
    if !keys.holds(&who.held) {
        return Err(
            "only the administrator names the ledger's readers, and this account does not \
             have their key"
                .into(),
        );
    }
    let machine = working_machine(root, keys);
    let status = crate::chain::status(root);
    let (Some((number, hash)), Some(id)) = (&status.head, &status.id) else {
        return Err("the ledger has no chain to sign for".into());
    };
    // It stands in the clear: it is bound to this ledger and to the second,
    // and names no computer and nobody.
    let Value::Object(mut event) = json!({"event": crate::chain::KEYS, "set": set,
        "lmpub": who.held.key.line(), "after": format!("{number}:{hash}"), "chain": id,
        "nonce": crate::chain::name(), "ts": crate::clock::seconds(crate::clock::now())})
    else {
        return Err("a statement is an object".into());
    };
    if let Some(machine) = &machine {
        event.insert("machine".into(), machine.fingerprint().into());
    }
    let mut signed = sign_all(keys, who, vec![event])?;
    let event = signed.pop().ok_or("the key gave no signature")?;
    let log = crate::chain::Log::Records;
    let written = match &machine {
        Some(machine) => crate::chain::append_signed(root, log, event, &|t| machine.sign(t)),
        None => crate::chain::append(root, log, event),
    };
    written.map_err(|e| e.to_string())?;
    // Who follows the chain waits one look for numbers that are missing:
    // behind a cut, the record shows at the second.
    let mut keys = crate::chain::status(root).keys;
    if keys.last() != Some(set) && keys.refused.is_empty() {
        keys = crate::chain::status(root).keys;
    }
    match keys.last() == Some(set) {
        true => Ok(()),
        false => Err(match keys.refused.last() {
            Some((number, why)) => {
                format!("the ledger does not take the key, number {number}: {why}")
            }
            None => "the ledger does not take the key".into(),
        }),
    }
}

/// All that the records say about who may decide, and who did.
#[derive(Debug, Default)]
pub(crate) struct Book {
    pub all: Vec<Identity>,
    chain: Option<String>,
    marks: Marks,
    used: HashSet<String>,
    /// The words of the envelopes that were carried out.
    pub carried: HashSet<String>,
    created: HashMap<String, Created>,
    /// The recovery key of each identity that has one, by its first key.
    recovery: HashMap<usize, Recovery>,
    /// Replacing a recovery key never makes it eligible for another role.
    /// With whose it is, by their first key.
    recovery_keys: HashMap<String, usize>,
    standing: HashMap<String, (Rank, String)>,
    /// Disputes that nobody settled yet, by run.
    pub disputes: BTreeMap<String, Value>,
    pub refused: Vec<Refused>,
    /// The computers that records were made on.
    pub hosts: crate::host::Hosts,
    /// Since which number signatures are asked for on everything.
    require: Option<u64>,
    /// Signatures that are good.
    pub signed: u64,
    /// Decisions and results without one.
    pub unsigned: u64,
}

impl Book {
    /// The book of `events`, and what each decision among them is worth.
    pub fn read(events: &[Value], marks: Marks) -> (Self, Vec<Option<Verdict>>) {
        let mut book = Self {
            marks,
            ..Self::default()
        };
        let place = |e: &Value| match e["lmseq"].as_u64() {
            Some(n) => (n, false),
            None => (e[AFTER].as_u64().unwrap_or(0), true),
        };
        let mut order: Vec<_> = (0..events.len()).collect();
        order.sort_by_key(|i| place(&events[*i]));
        let mut seals = Seals::default();
        events.iter().for_each(|e| seals.note(e));
        for (run, (file, start, end)) in std::mem::take(&mut book.marks.plain) {
            let after = seals.on(file, start, end);
            book.marks.first(&run, after.saturating_add(1));
        }
        for e in events {
            let number = e["lmseq"].as_u64();
            if let Some((number, hash)) = number.zip(e["lmhash"].as_str()) {
                book.marks.hash(number, hash);
            }
            let word = e["envelope"]["nonce"].as_str();
            book.carried.extend(word.map(str::to_owned));
            let Some(run) = text(e, "run_id") else {
                continue;
            };
            let after = || Some(e[AFTER].as_u64()?.saturating_add(1));
            if let Some(number) = number.or_else(after)
                && e["event"] != CREATED
            {
                book.marks.first(run, number);
            }
            let names = ["agent", "model", "model_used", "model_asked"];
            if matches!(
                e["event"].as_str(),
                Some("start" | "end" | "task-start" | "task-end" | "dispatch" | CREATED)
            ) {
                let known = book.marks.workers.entry(run.to_owned()).or_default();
                known.extend(names.iter().filter_map(|k| text(e, k)).map(str::to_owned));
            }
        }
        let mut verdicts = vec![None; events.len()];
        for i in order {
            let e = &events[i];
            let kind = text(e, "event").unwrap_or_default();
            let done = match kind {
                crate::chain::EVENT => {
                    if book.chain.is_none()
                        && matches!(
                            e["what"].as_str(),
                            Some(crate::chain::START | crate::chain::BREAK)
                        )
                        && e["lmseq"].is_u64()
                    {
                        book.chain = text(e, "id").map(str::to_owned);
                    }
                    continue;
                }
                IDENTITY => book.identity(e).map(|()| None),
                CREATED => book.create(e).map(|()| None),
                DISPUTE => book.dispute(e).map(|()| None),
                crate::host::EVENT => book.host(e).map(|()| None),
                crate::strike::STRIKE | crate::strike::UNDO => book.decision(e).map(Some),
                "flag" if e["status"] == "refused" => book.decision(e).map(Some),
                // A different failure kind can restore a run, too.
                "correction" | "correct" if text(e, "failure_kind").is_some() => {
                    book.decision(e).map(Some)
                }
                _ => continue,
            };
            match done {
                Ok(verdict) => {
                    verdicts[i] = verdict;
                    // Only one that was good uses its word up: a copy that is
                    // refused takes nothing from it.
                    if text(e, "sig").is_some() {
                        book.signed += 1;
                        book.used.extend(text(e, "nonce").map(str::to_owned));
                    }
                }
                Err(why) => {
                    let name = text(e, "by").or_else(|| text(e, "name"));
                    book.refused.push(Refused {
                        number: e["lmseq"].as_u64(),
                        event: kind.to_owned(),
                        run: text(e, "run_id")
                            .or_else(|| text(e, "replaces"))
                            .map(str::to_owned),
                        by: name.map(str::to_owned),
                        why: why.clone(),
                        nonce: text(e, "nonce").map(str::to_owned),
                    });
                    verdicts[i] = Some(Verdict::Refused(why));
                }
            }
        }
        (book, verdicts)
    }

    /// The book of a state dir. `results`: with the signatures of results.
    pub fn load(root: &Path, results: bool) -> Result<Self, Unread> {
        let events = crate::strike::rows(root)?;
        Ok(Self::read(&events, Marks::read(root, results)?).0)
    }

    /// Whether the statement with the word `nonce` was taken, or why not.
    pub fn taken(&self, nonce: &str) -> Result<(), String> {
        if self.used.contains(nonce) {
            return Ok(());
        }
        let refused = self.refused.iter().rev();
        let mut refused = refused.filter(|r| r.nonce.as_deref() == Some(nonce));
        Err(refused
            .next()
            .map_or("it was not found again in the records".into(), |r| {
                r.why.clone()
            }))
    }

    /// Whether anybody can sign a decision: from then on it is asked for.
    fn begun(&self) -> bool {
        self.all
            .iter()
            .any(|i| i.kind == Kind::Person && i.trusted())
    }

    pub fn persons(&self) -> impl Iterator<Item = (usize, &Identity)> {
        self.live()
            .filter(|(_, i)| i.kind == Kind::Person && i.trusted())
    }

    /// The keys that sign now.
    pub fn live(&self) -> impl Iterator<Item = (usize, &Identity)> {
        self.all
            .iter()
            .enumerate()
            .filter(|(_, i)| i.retired.is_none())
    }

    /// The one that uses `name` now.
    pub fn named(&self, name: &str) -> Option<usize> {
        let named = |(_, i): &(usize, &Identity)| i.name == name;
        // One that somebody vouched for goes before one that took its name.
        self.live()
            .filter(named)
            .max_by_key(|(at, i)| (i.trusted(), std::cmp::Reverse(*at)))
            .map(|(at, _)| at)
    }

    /// Whether a new key may have `name`: no key that signs now has it, also
    /// not in other letters.
    fn free(&self, name: &str) -> Result<(), String> {
        let same = |i: &Identity| i.name.to_lowercase() == name.to_lowercase();
        match self.live().find(|(_, i)| same(i)) {
            Some((_, i)) => Err(format!(
                "{} has an identity already: two keys with one name could not be told apart",
                i.name
            )),
            None => Ok(()),
        }
    }

    pub fn admin(&self) -> Option<usize> {
        self.live().find(|(_, i)| i.admin).map(|(at, _)| at)
    }

    /// The recovery key of the identity `at`.
    pub fn recovery(&self, at: usize) -> Option<&Recovery> {
        self.recovery.get(&self.all[at].first)
    }

    /// Whether anybody has or had this key, also as a recovery key.
    fn known(&self, fingerprint: &str) -> bool {
        self.all.iter().any(|i| i.fingerprint == fingerprint)
            || self.recovery_keys.contains_key(fingerprint)
    }

    fn by(&self, at: usize) -> By {
        By {
            name: self.all[at].name.clone(),
            role: self.all[at].role().into(),
        }
    }

    /// Check a statement: whole, for this chain, made after what it names,
    /// not told before. The number it was made after.
    fn whole(&self, e: &Value, key: &Public) -> Result<u64, String> {
        self.fits(e, key, true)
    }

    /// The same; without `new` it may have been told, as it was itself.
    fn fits(&self, e: &Value, key: &Public, new: bool) -> Result<u64, String> {
        let sig = text(e, "sig").ok_or("it is not signed")?;
        let Value::Object(map) = e else {
            return Err("it is no record".into());
        };
        let message = sign::message(Purpose::Statement, &statement(map));
        sign::verify(key, &message, sig)?;
        let Some(number) = e["lmseq"].as_u64() else {
            return Err("it stands outside the ledger's chain".into());
        };
        if self.chain.is_none() || text(e, "chain") != self.chain.as_deref() {
            return Err("it was made for another ledger".into());
        }
        let after = text(e, "after").and_then(|a| a.split_once(':'));
        let (after, hash) = after
            .and_then(|(n, hash)| Some((n.parse::<u64>().ok()?, hash)))
            .ok_or("it names no record that it was made after")?;
        if after >= number {
            return Err(format!(
                "it was moved: it was made after number {after}, and stands before that"
            ));
        }
        if !self
            .marks
            .hashes
            .get(&after)
            .is_some_and(|h| h.iter().any(|h| h == hash))
        {
            return Err(format!(
                "it was made after a number {after} that is not in this ledger"
            ));
        }
        let nonce = text(e, "nonce").ok_or("it can be repeated: it has no word of its own")?;
        if new && self.used.contains(nonce) {
            return Err(who::TWICE.into());
        }
        // The place is signed by the machine that wrote the record. A new
        // machine has nobody but itself for that.
        let itself = text(e, "op") == Some("create")
            && text(e, "kind").and_then(Kind::parse) == Some(Kind::Machine)
            && text(e, "signer") == Some(&key.fingerprint());
        let own = text(e, "lmsig")
            .and_then(|s| s.split_once(' '))
            .filter(|(name, _)| itself && *name == key.fingerprint());
        if let Some((_, sig)) = own {
            let message = sign::message(Purpose::Record, &placed(e));
            return sign::verify(key, &message, sig)
                .map(|()| after)
                .map_err(|why| format!("it was moved or changed: {why}"));
        }
        let place = self.place(e);
        if let Err(why) = place {
            return Err(format!("it was moved or changed: {why}"));
        }
        if let Some(machine) = text(e, "machine") {
            let by = text(e, "lmsig").and_then(|s| s.split(' ').next());
            if place != Ok(true) || by != Some(machine) {
                return Err("the machine's signature of its place is missing".into());
            }
        } else if after + 1 != number || text(e, "lmprev") != Some(hash) {
            return Err("without a machine it must immediately follow the record it names".into());
        }
        Ok(after)
    }

    /// Check who signed a statement. The signer and the number it was made
    /// after.
    fn signing(&self, e: &Value) -> Result<(usize, u64), String> {
        let sig = text(e, "sig").is_some();
        let name = text(e, "signer")
            .filter(|_| sig)
            .ok_or("it is not signed")?;
        let at = self
            .all
            .iter()
            .rposition(|i| i.fingerprint == name)
            .ok_or("nobody here has the key it is signed with")?;
        let key = self.all[at].held.key.clone();
        let after = self.whole(e, &key)?;
        if text(e, "by").is_some_and(|name| name != self.all[at].name) {
            return Err("the name does not match the signing key".into());
        }
        match &self.all[at].retired {
            Some((number, _)) => Err(format!(
                "the key of {} was retired at number {number}",
                self.all[at].name
            )),
            None => Ok((at, after)),
        }
    }

    /// Check the machine's signature of a record in its place. Whether it
    /// has one.
    fn place(&self, e: &Value) -> Result<bool, String> {
        let Some(sig) = text(e, "lmsig").filter(|s| !s.starts_with("none")) else {
            return Ok(false);
        };
        let (name, sig) = sig
            .split_once(' ')
            .ok_or("the machine's signature is damaged")?;
        let machine = self
            .all
            .iter()
            .rfind(|i| i.fingerprint == name)
            .ok_or("nobody here has the key of the machine's signature")?;
        let number = e["lmseq"].as_u64().unwrap_or(0);
        if machine.kind != Kind::Machine || machine.number >= number {
            return Err("the signing key was not a machine key at this number".into());
        }
        if machine.retired.as_ref().is_some_and(|(at, _)| *at < number) {
            return Err(format!("the key of {} was retired before", machine.name));
        }
        let message = sign::message(Purpose::Record, &placed(e));
        sign::verify(&machine.held.key, &message, sig)
            .map_err(|why| format!("machine {}: {why}", machine.name))?;
        match self.hosts.foreign(machine.first, e) {
            Some(why) => Err(why),
            None => Ok(true),
        }
    }

    /// Take in a revision of a host, or its owner's word on earlier records.
    fn host(&mut self, e: &Value) -> Result<(), String> {
        if text(e, "op") == Some(crate::host::CLAIM) {
            let mut by = None;
            if self.begun() || text(e, "sig").is_some() {
                let (at, _) = self.signing(e)?;
                if !self.all[at].admin {
                    return Err("only the administrator says that of a host".into());
                }
                by = Some(self.all[at].name.clone());
            }
            return self.hosts.claimed(e, by);
        }
        let machine = match self.place(e) {
            Ok(signed) => signed,
            Err(why) if self.marks.read => return Err(why),
            // Not all is there that the check needs.
            Err(_) => false,
        };
        let by = text(e, "lmsig").and_then(|s| s.split(' ').next());
        let by = by.filter(|_| machine);
        let signed = self.all.iter().rfind(|i| Some(&*i.fingerprint) == by);
        let signed = signed.map(|i| i.first);
        self.hosts.take(e, signed)
    }

    fn create(&mut self, e: &Value) -> Result<(), String> {
        let (by, _) = self.signing(e)?;
        let run = text(e, "run_id").ok_or("it names no run")?;
        let who = &self.all[by];
        if who.kind != Kind::Orchestrator {
            return Err("only an orchestrator creates a task for a person".into());
        }
        if !who.trusted() {
            return Err(format!("nobody vouched for {}", who.name));
        }
        let person = match text(e, "for") {
            Some(name) => self.persons().find(|(_, i)| i.name == name),
            // The one who enrolled it.
            None => {
                let mut vouched = who.vouchers.iter();
                vouched.find_map(|first| self.persons().find(|(_, i)| i.first == *first))
            }
        };
        let person = person
            .map(|(at, _)| at)
            .ok_or("the person it is for has no identity")?;
        let number = e["lmseq"].as_u64().unwrap_or(0);
        if self.created.contains_key(run) {
            return Err("the run has an orchestrator already".into());
        }
        // Nobody takes over a run that is there.
        if self
            .marks
            .first
            .get(run)
            .is_some_and(|first| *first <= number)
        {
            return Err("the run was there before it".into());
        }
        let created = Created {
            orchestrator: who.first,
            creator: by,
            person: self.all[person].first,
        };
        self.created.insert(run.to_owned(), created);
        Ok(())
    }

    fn dispute(&mut self, e: &Value) -> Result<(), String> {
        let run = text(e, "run_id").ok_or("it names no run")?;
        let mut kept = json!({"run_id": run, "reason": e["reason"], "evidence": e["evidence"],
            "by": e["by"], "ts": e["ts"], "signed": false});
        if text(e, "sig").is_some() {
            let (by, _) = self.signing(e)?;
            kept["by"] = json!(self.all[by].name);
            kept["signed"] = true.into();
        }
        self.disputes.insert(run.to_owned(), kept);
        Ok(())
    }

    fn decision(&mut self, e: &Value) -> Result<Verdict, String> {
        // Match the run that Strikes applies the decision to.
        let run = match text(e, "event") {
            Some("correction" | "correct") => text(e, "replaces").or_else(|| text(e, "run_id")),
            _ => text(e, "run_id"),
        };
        let run = run.ok_or("it names no run")?;
        if !self.begun() && text(e, "sig").is_none() {
            self.unsigned += 1;
            let by = By {
                name: text(e, "by").unwrap_or("somebody").into(),
                role: "unsigned".into(),
            };
            return Ok(Verdict::Counts(by, Rank::default()));
        }
        let (at, after) = self.signing(e)?;
        let settles = !e["settles"].is_null();
        let tier = self.may(run, at, settles)?;
        if settles && text(e, "reason").is_none() {
            return Err("settling a dispute needs a reason".into());
        }
        let rank = Rank {
            tier,
            after,
            number: e["lmseq"].as_u64().unwrap_or(0),
        };
        if let Some((standing, name)) = self.standing.get(run)
            && *standing > rank
        {
            return Err(format!("a newer decision of {name} stands"));
        }
        if settles {
            self.disputes.remove(run);
        }
        let by = self.by(at);
        self.standing.insert(run.to_owned(), (rank, by.say()));
        Ok(Verdict::Counts(by, rank))
    }

    /// Whether the identity `at` may decide on `run` now: as what, or why not.
    pub fn may(&self, run: &str, at: usize, settles: bool) -> Result<Tier, String> {
        let who = &self.all[at];
        let created = self.created.get(run);
        let standing = self.standing.get(run);
        let over = |tier: Tier| match standing {
            Some((rank, name)) if rank.tier > tier => Err(match rank.tier {
                Tier::Settled => format!("{name} settled it"),
                _ => format!("{name} decided it"),
            }),
            _ => Ok(tier),
        };
        let there = |c: &&Created| self.persons().any(|(_, i)| i.first == c.person);
        let person = match created.filter(there) {
            Some(c) => c.person,
            // Nobody is named, or nobody any more: who set up this Aeon.
            None => self.admin().map_or(usize::MAX, |a| self.all[a].first),
        };
        match who.kind {
            _ if !who.trusted() => Err(format!("nobody vouched for {}", who.name)),
            Kind::Machine => Err("a machine says what happened, and decides nothing".into()),
            Kind::Person if settles => match (who.admin, self.disputes.contains_key(run)) {
                (false, _) => Err("only the administrator settles a dispute".into()),
                (_, false) => Err("there is no open dispute about it".into()),
                _ => Ok(Tier::Settled),
            },
            Kind::Person if who.first == person => over(Tier::Person),
            Kind::Person => {
                let name = self.all.get(person).map_or("another person", |i| &i.name);
                Err(format!(
                    "the run is for {name}: flag it, or dispute what was decided"
                ))
            }
            Kind::Orchestrator if settles => Err("only the administrator settles a dispute".into()),
            Kind::Orchestrator => {
                let Some(task) = created.filter(|c| c.orchestrator == who.first) else {
                    return Err(format!("{} did not create the task", who.name));
                };
                if self.worked(
                    run,
                    &[
                        &who.name,
                        who.model.as_deref().unwrap_or_default(),
                        self.all[task.creator].model.as_deref().unwrap_or_default(),
                    ],
                ) {
                    return Err(format!("{} did the work itself", who.name));
                }
                over(Tier::Orchestrator)
            }
        }
    }

    /// Whether a signed decision on the run stands.
    pub fn decided(&self, run: &str) -> bool {
        self.standing.contains_key(run)
    }

    /// Whether one of `names` is the agent or the model that did the work.
    pub fn worked(&self, run: &str, names: &[&str]) -> bool {
        let workers = self.marks.workers.get(run).into_iter().flatten();
        workers
            .into_iter()
            .any(|w| names.iter().any(|n| same_model(w, n)))
    }

    /// The names of the orchestrator and the person of a run.
    pub fn origin(&self, run: &str) -> Option<(&str, &str)> {
        let c = self.created.get(run)?;
        let name = |first: usize| self.all[first].name.as_str();
        Some((name(c.orchestrator), name(c.person)))
    }

    /// Runs that began when signatures were asked for on everything, and
    /// have not all of them: with what is missing.
    pub fn lacking(&mut self, events: &[Value]) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let Some(since) = self.require else {
            return out;
        };
        let results = std::mem::take(&mut self.marks.results);
        let ends = events.iter().filter(|e| e["event"] == "end");
        let mut signed = HashMap::<String, bool>::new();
        for e in results.iter().chain(ends) {
            let Some(run) = text(e, "lmrun").or_else(|| text(e, "run_id")) else {
                continue;
            };
            if self
                .marks
                .first
                .get(run)
                .is_none_or(|first| *first <= since)
            {
                continue;
            }
            let good = self.place(e) == Ok(true) && self.vouched_machine(e);
            *signed.entry(run.to_owned()).or_default() |= good;
        }
        for (run, good) in signed {
            let why = match (good, self.created.contains_key(&run)) {
                (true, true) => continue,
                (false, _) => "no machine that somebody vouched for signed its result",
                (_, false) => "no orchestrator signed its task",
            };
            out.insert(run, why.into());
        }
        self.marks.results = results;
        out
    }

    fn vouched_machine(&self, e: &Value) -> bool {
        let name = text(e, "lmsig").and_then(|s| s.split(' ').next());
        let machine = self
            .all
            .iter()
            .rfind(|i| Some(i.fingerprint.as_str()) == name);
        machine.is_some_and(Identity::trusted)
    }

    /// Whether signatures are asked for on everything.
    pub fn requires(&self) -> bool {
        self.require.is_some()
    }

    /// Check the machines' signatures of the results too.
    fn results(&mut self, events: &[Value]) {
        let results = std::mem::take(&mut self.marks.results);
        let ends = events
            .iter()
            .filter(|e| e["event"] == "end" && e["lmseq"].is_u64());
        for e in results.iter().chain(ends) {
            match self.place(e) {
                Ok(true) => self.signed += 1,
                Ok(false) => self.unsigned += 1,
                Err(why) => self.refused.push(Refused {
                    number: e["lmseq"].as_u64(),
                    event: "result".into(),
                    run: text(e, "lmrun")
                        .or_else(|| text(e, "run_id"))
                        .map(str::to_owned),
                    by: text(e, "lmagent")
                        .or_else(|| text(e, "agent"))
                        .map(str::to_owned),
                    why,
                    nonce: None,
                }),
            }
        }
        self.refused.sort_by_key(|r| r.number);
    }
}
