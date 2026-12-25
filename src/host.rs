// SPDX-License-Identifier: BSD-3-Clause
//! The computers that records were made on. A host has an ID that its owner
//! chooses, and revisions: each says what the computer was made of
//! ([`crate::machine::parts`]) from then on. They are records of the kind
//! [`EVENT`] in the ledger's chain, never rewritten, and every record names
//! the revision it was made on: [`ID`] in the records, [`LOG_ID`] in the
//! event log.
//!
//! A state dir has one host of its own, as it has one key for its machine:
//! the key signs the host's revisions, and names the host in its own first
//! word. The hosts of other computers are brought in with `aeon host import`
//! and never become this one, unless its owner says that they are the same.
//!
//! No serial number, address, computer name or user name is read or taken.

mod cli;
#[cfg(test)]
mod tests;

pub use cli::execute;
pub(crate) use cli::{name_here, verified};

use crate::identity::{self, Book};
use crate::ledger::archive::Unread;
use crate::machine::parts::PARTS;
use crate::sign::Keys;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The event kind of a host's revision, and of what its owner says of it.
pub const EVENT: &str = "host";
/// The host made the records from before its first one, too.
pub const CLAIM: &str = "claims-earlier";
/// The member of a record that names its host, as `ID#REVISION`.
pub const ID: &str = "host_id";
/// The same in the event log, where names are those of CloudEvents.
pub const LOG_ID: &str = "lmhost";
/// How records without a host are called.
pub const NONE: &str = "no host";

const FAMILY: &str = std::env::consts::OS;
const LONGEST: usize = 64;

/// What a host was made of from one record on.
#[derive(Clone, Debug, PartialEq)]
pub struct Revision {
    /// The ID it had then.
    pub id: String,
    pub rev: u64,
    pub ts: String,
    /// The number of its record.
    pub number: Option<u64>,
    pub hardware: Value,
    /// The kind of system that read it. Two may share a state dir, and each
    /// sees the parts in its own way.
    pub family: Option<String>,
    /// Whether the machine's key signed it.
    pub signed: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Host {
    /// Every ID it had, the one it has now last.
    names: Vec<String>,
    pub revisions: Vec<Revision>,
}

impl Host {
    pub fn name(&self) -> &str {
        self.names.last().map_or("", String::as_str)
    }

    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
    }

    fn next(&self) -> u64 {
        self.revisions.iter().map(|r| r.rev).max().unwrap_or(0) + 1
    }

    /// Whether these parts are others than it had. What can't be read now,
    /// or could not be read before, has not changed.
    fn changed(&self, now: &Value) -> bool {
        PARTS.iter().any(|part| {
            let mine = self.revisions.iter().rev();
            let mut mine = mine.filter(|r| r.family.as_deref() == Some(FAMILY));
            let was = mine.find_map(|r| Some(&r.hardware[*part]).filter(|v| !v.is_null()));
            let now = &now[*part];
            match was.filter(|_| !now.is_null()) {
                // The system keeps some for itself, not always as much.
                Some(was) if *part == "memory_gb" => was
                    .as_u64()
                    .zip(now.as_u64())
                    .is_none_or(|(a, b)| a.abs_diff(b) > 1),
                Some(was) => was != now,
                None => false,
            }
        })
    }
}

/// The host of one record.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Of {
    /// The ID that the host has now.
    pub name: String,
    pub rev: Option<u64>,
    /// The record does not name it: its owner said so afterwards.
    pub later: bool,
}

impl Of {
    pub fn say(&self) -> String {
        match self.later {
            true => format!("{} (stated later)", self.name),
            false => self.name.clone(),
        }
    }
}

/// Say whose a record is, also when nobody said it.
pub(crate) fn say(of: Option<&Of>) -> String {
    of.map_or(NONE.into(), Of::say)
}

/// The owner's word on the records from before the first host.
#[derive(Clone, Debug, PartialEq)]
struct Claim {
    /// The last number it speaks for.
    to: u64,
    by: Option<String>,
}

/// All that the records say about hosts.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hosts {
    all: Vec<Host>,
    /// The one of this state dir.
    own: Option<usize>,
    /// The number and time of its first record.
    first: Option<(Option<u64>, i64)>,
    claim: Option<Claim>,
    /// The host of each machine, by the first key of that.
    machines: HashMap<usize, usize>,
}

fn text<'a>(e: &'a Value, key: &str) -> Option<&'a str> {
    e[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn seconds(e: &Value) -> Option<i64> {
    let ts = text(e, "ts").and_then(crate::report::hourly::parse_time);
    ts.map(|t| t.timestamp())
        .or_else(|| e["timestamp"].as_i64())
}

/// `ID#REVISION`, or only an ID.
fn split(host: &str) -> Option<(&str, Option<u64>)> {
    let (id, rev) = match host.split_once('#') {
        Some((id, rev)) => (id, Some(rev.parse().ok().filter(|n| *n > 0)?)),
        None => (host, None),
    };
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    let good = !id.is_empty()
        && id.len() <= LONGEST
        && id.bytes().all(plain)
        && id.as_bytes()[0].is_ascii_alphanumeric();
    good.then_some((id, rev))
}

/// Whether this may be the ID of a host.
/// Whether the owner may give this host that ID: the computer's own name and
/// its user's are never kept.
pub(crate) fn own_id(id: &str) -> Result<(), String> {
    cli::own_id(id, &cli::names_here()).map(|_| ())
}

pub(crate) fn is_id(id: &str) -> bool {
    matches!(split(id), Some((_, None)))
}

/// Whether a record may be brought in with this [`ID`].
pub(crate) fn whole(host: &Value) -> bool {
    matches!(host.as_str().and_then(split), Some((_, Some(_))))
}

fn stated(e: &Value) -> Option<(&str, Option<u64>)> {
    [ID, LOG_ID].iter().find_map(|key| split(e[*key].as_str()?))
}

impl Hosts {
    fn at(&self, name: &str) -> Option<usize> {
        self.all.iter().position(|h| h.has(name))
    }

    /// The host of this state dir.
    pub fn own(&self) -> Option<&Host> {
        self.all.get(self.own?)
    }

    pub fn known(&self) -> impl Iterator<Item = &Host> {
        // One that was found to be another has nothing left.
        self.all.iter().filter(|h| !h.names.is_empty())
    }

    /// The host that the machine with this first key signs for.
    pub fn of_machine(&self, first: usize) -> Option<&Host> {
        self.all.get(*self.machines.get(&first)?)
    }

    /// Take in a revision.
    pub fn take(&mut self, e: &Value, signed: Option<usize>) -> Result<(), String> {
        let id = text(e, "host")
            .and_then(split)
            .filter(|(_, rev)| rev.is_none());
        let (id, _) = id.ok_or("it has no ID of a host")?;
        let rev = e["rev"].as_u64().filter(|n| *n > 0);
        let rev = rev.ok_or("it has no revision")?;
        if !e["hardware"].is_object() {
            return Err("it does not say what the host is made of".into());
        }
        let brought = e["source"] == "import";
        let named = self.at(id);
        let at = match (brought, self.own, named) {
            (true, own, Some(at)) if own == Some(at) => {
                return Err(format!("{id} is this computer, and says that itself"));
            }
            (true, _, at) => at,
            (false, Some(own), Some(at)) if own == at => at.into(),
            (false, own, Some(at)) if e["same"] == true => {
                let other = std::mem::take(&mut self.all[at]);
                let own = own.unwrap_or(at);
                self.own = Some(own);
                self.all[own].names.extend(other.names);
                self.all[own].revisions.extend(other.revisions);
                Some(own)
            }
            (false, _, Some(_)) => return Err(format!("another host has the ID {id}")),
            (false, Some(own), None) => {
                if text(e, "was").is_none_or(|was| !self.all[own].has(was)) {
                    return Err("this ledger has a host of its own already".into());
                }
                Some(own)
            }
            (false, None, None) => None,
        };
        if let Some(at) = at {
            let old = match brought {
                true => self.all[at].revisions.iter().any(|r| r.rev == rev),
                false => rev < self.all[at].next(),
            };
            if old {
                return Err(format!("{id} has a revision {rev} already"));
            }
        }
        let at = at.unwrap_or_else(|| {
            self.all.push(Host::default());
            self.all.len() - 1
        });
        if !brought {
            self.own = Some(at);
            let number = e["lmseq"].as_u64();
            self.first.get_or_insert((number, seconds(e).unwrap_or(0)));
        }
        if let Some(first) = signed.filter(|_| !brought) {
            self.machines.insert(first, at);
        }
        let host = &mut self.all[at];
        host.names.retain(|n| n != id);
        host.names.push(id.to_owned());
        host.revisions.push(Revision {
            id: id.to_owned(),
            rev,
            ts: text(e, "ts").unwrap_or_default().into(),
            number: e["lmseq"].as_u64(),
            hardware: e["hardware"].clone(),
            family: text(e, "family").map(str::to_owned),
            signed: signed.is_some(),
        });
        if brought {
            host.revisions.sort_by_key(|r| r.rev);
        }
        Ok(())
    }

    /// Take in the owner's word on the records before.
    pub fn claimed(&mut self, e: &Value, by: Option<String>) -> Result<(), String> {
        let number = self.first.and_then(|first| first.0);
        let last = number.and_then(|n| n.checked_sub(1));
        let last = last.ok_or("there is no host yet that they could be of")?;
        let to = e["to"].as_u64().filter(|to| *to <= last);
        let to = to.ok_or("it speaks for records that name a host themselves")?;
        self.claim = Some(Claim { to, by });
        Ok(())
    }

    /// The machine with this first key says in a record that it is the one of
    /// that host.
    pub fn tie(&mut self, first: usize, e: &Value) {
        if let Some(at) = stated(e).and_then(|(id, _)| self.at(id)) {
            self.machines.entry(first).or_insert(at);
        }
    }

    /// Why the machine with this first key can't have made the record.
    pub fn foreign(&self, first: usize, e: &Value) -> Option<String> {
        let mine = self.machines.get(&first)?;
        if e["event"] == EVENT && e["same"] == true && self.own == Some(*mine) {
            // It makes the two hosts one.
            return None;
        }
        let (id, _) = stated(e)?;
        let at = self.at(id).filter(|at| at != mine)?;
        Some(format!(
            "it names the host {}, and is signed by the machine of {}",
            self.all[at].name(),
            self.all[*mine].name()
        ))
    }

    /// The host of a record, a run's event or a benchmark's result.
    pub fn of(&self, e: &Value) -> Option<Of> {
        if let Some((id, rev)) = stated(e) {
            let name = self.at(id).map_or(id, |at| self.all[at].name());
            return Some(Of {
                name: name.to_owned(),
                rev,
                later: false,
            });
        }
        let claim = self.claim.as_ref()?;
        let number = e["lmseq"].as_u64().or_else(|| e[identity::AFTER].as_u64());
        let before = match number {
            Some(number) => number <= claim.to,
            None => seconds(e)? < self.first?.1,
        };
        before.then(|| Of {
            name: self.own().map(Host::name).unwrap_or_default().to_owned(),
            rev: None,
            later: true,
        })
    }
}

/// `host.json`: the revision that records of this computer name, for each
/// kind of system that writes here. Only a note: the ledger says the same.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Note {
    host: String,
    rev: u64,
    /// When the parts were looked at last, UTC.
    day: String,
}

fn note_file(root: &Path) -> PathBuf {
    root.join("host.json")
}

fn notes(root: &Path) -> BTreeMap<String, Note> {
    let text = crate::bounded::read_text(&note_file(root), crate::bounded::STATE_MAX);
    text.ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(root: &Path, note: Note) -> Result<(), String> {
    let mut all = notes(root);
    all.insert(FAMILY.into(), note);
    let text = crate::canonical::text(&json!(all)) + "\n";
    crate::files::replace(&note_file(root), text.as_bytes()).map_err(|e| e.to_string())
}

/// What a record written now names as its host.
pub(crate) fn current(root: &Path) -> Option<String> {
    let note = notes(root).remove(FAMILY)?;
    let host = format!("{}#{}", note.host, note.rev);
    whole(&json!(host)).then_some(host)
}

/// Name the host in a record that does not yet: one that was brought in has
/// its own, and one that was signed is not changed.
pub(crate) fn stamp(root: &Path, event: &mut Map<String, Value>) {
    if [ID, LOG_ID, "sig"]
        .iter()
        .any(|key| event.contains_key(*key))
    {
        return;
    }
    let key = match event.contains_key("specversion") {
        true => LOG_ID,
        false => ID,
    };
    event.extend(current(root).map(|host| (key.to_owned(), host.into())));
}

/// [`current`], after a look at the parts where one is due.
pub(crate) fn here(root: &Path) -> Option<String> {
    due(root);
    current(root)
}

static WATCHED: AtomicBool = AtomicBool::new(false);

/// From now on this program looks at the parts of the computer before its
/// first record of a day, and writes a revision when one has changed.
pub fn watch() {
    WATCHED.store(true, Ordering::Relaxed);
}

/// Whether this is the program that the user runs, which may begin what a
/// state dir has only one of.
pub(crate) fn watched() -> bool {
    WATCHED.load(Ordering::Relaxed)
}

/// Look at the parts when nobody did today. Nothing that goes wrong here
/// keeps a record from being written: the next one looks again.
pub(crate) fn due(root: &Path) {
    if !watched() {
        return;
    }
    let day = crate::clock::stamp();
    let keys = crate::sign::system(root);
    let _ = look(root, &*keys, &day[..10], crate::machine::parts::read);
}

/// Look once in a `day` with `read`.
fn look(
    root: &Path,
    keys: &dyn Keys,
    day: &str,
    read: impl FnOnce() -> Value,
) -> Result<(), String> {
    let seen = || {
        let note = notes(root).remove(FAMILY);
        note.is_some_and(|n| n.day == day)
            && crate::ledger::source::has_log(root, crate::chain::Log::Records)
    };
    if seen() {
        return Ok(());
    }
    // The record of a revision comes by here itself, and finds it locked.
    let Some(_held) = locked(root)? else {
        return Ok(());
    };
    if seen() {
        return Ok(());
    }
    renew(root, keys, day, read(), None)
}

fn locked(root: &Path) -> Result<Option<crate::HeldLock>, String> {
    let open = std::fs::create_dir_all(root).and_then(|()| {
        let mut file = std::fs::File::options();
        file.create(true).truncate(false).write(true);
        file.open(root.join("host.lock"))
    });
    open.and_then(crate::HeldLock::try_new)
        .map_err(|e| format!("host.lock: {e}"))
}

/// Another ID for the host.
#[derive(Clone, Copy)]
struct Rename<'a> {
    id: &'a str,
    /// It is the same computer as the one that was brought in with this ID.
    same: bool,
}

/// Write a revision when the parts are others than before, or the ID is, and
/// note which one counts.
fn renew(
    root: &Path,
    keys: &dyn Keys,
    day: &str,
    hardware: Value,
    rename: Option<Rename>,
) -> Result<(), String> {
    let book = Book::load(root, false)?;
    let own = book.hosts.own();
    let mine = own.and_then(|own| {
        let mut mine = own.revisions.iter().rev();
        mine.find(|r| r.family.as_deref() == Some(FAMILY))
    });
    let mut note = Note {
        day: day.into(),
        ..Note::default()
    };
    if let Some((own, mine)) = own.zip(mine)
        && rename.is_none()
        && !own.changed(&hardware)
    {
        (note.host, note.rev) = (mine.id.clone(), mine.rev);
        return save(root, note);
    }
    let was = own.map(Host::name);
    let new = || match crate::settings::here().value("ledger.host") {
        Some(id) if own_ledger(root) => id.to_owned(),
        _ => format!("host-{}", &crate::chain::name()[..8]),
    };
    let id = rename.map(|r| r.id.to_owned());
    note.host = id.or(was.map(str::to_owned)).unwrap_or_else(new);
    let same = book.hosts.at(&note.host).map(|at| &book.hosts.all[at]);
    note.rev = own.map_or(1, Host::next).max(same.map_or(1, Host::next));
    let mut event = Map::new();
    event.insert("event".into(), EVENT.into());
    event.insert("host".into(), note.host.as_str().into());
    event.insert("rev".into(), note.rev.into());
    event.insert("family".into(), FAMILY.into());
    event.insert("hardware".into(), hardware);
    if let Some(was) = was.filter(|was| *was != note.host) {
        event.insert("was".into(), was.into());
    }
    if rename.is_some_and(|r| r.same) {
        event.insert("same".into(), true.into());
    }
    let machine = identity::signing(&book, keys);
    write(
        root,
        event,
        &format!("{}#{}", note.host, note.rev),
        machine.as_ref(),
    )?;
    save(root, note)
}

/// Whether the settings of this account speak of this ledger.
fn own_ledger(root: &Path) -> bool {
    crate::store::root().is_ok_and(|own| crate::settings::same(&own, root))
}

/// Write a record about a host. It goes into the chain alone: this may run
/// before the first record of all, which has more to do.
fn write(
    root: &Path,
    mut event: Map<String, Value>,
    host: &str,
    machine: Option<&identity::Machine>,
) -> Result<(), String> {
    event.insert(ID.into(), host.into());
    if !event.contains_key("ts") {
        event.insert("ts".into(), crate::clock::stamp().into());
    }
    let log = crate::chain::Log::Records;
    match machine {
        Some(machine) => crate::chain::append_signed(root, log, event, &|t| machine.sign(t)),
        None => crate::chain::append(root, log, event),
    }
    .map_err(|e| e.to_string())
}

/// Results of one host, or of none.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Only {
    host: Option<(String, Option<u64>)>,
}

impl Only {
    fn new(hosts: &Hosts, asked: &str) -> Result<Self, String> {
        if asked == NONE {
            return Ok(Self { host: None });
        }
        let (id, rev) = split(asked).ok_or("expected --host ID or ID#REVISION")?;
        let at = hosts.at(id).ok_or_else(|| {
            let known: Vec<_> = hosts.known().map(Host::name).collect();
            let known = match known.is_empty() {
                true => "none yet".into(),
                false => known.join(", "),
            };
            format!("no host {id} in the ledger (hosts: {known})")
        })?;
        Ok(Self {
            host: Some((hosts.all[at].name().to_owned(), rev)),
        })
    }

    /// Why a result of that host is not looked at.
    pub fn not(&self, of: Option<&Of>) -> Option<String> {
        let asked = match (&self.host, of) {
            (Some((name, rev)), Some(of)) => *name == of.name && (rev.is_none() || *rev == of.rev),
            (None, None) => true,
            _ => false,
        };
        (!asked).then(|| match of {
            Some(of) => format!("made on {}", of.say()),
            None => "names no host".into(),
        })
    }

    fn say(&self) -> String {
        match &self.host {
            Some((name, Some(rev))) => format!("{name}#{rev}"),
            Some((name, None)) => name.clone(),
            None => NONE.into(),
        }
    }
}

thread_local! {
    static ONLY: RefCell<Option<Only>> = const { RefCell::new(None) };
}

/// What this thread's reports look at, see [`with`].
pub(crate) fn only() -> Option<Only> {
    ONLY.with_borrow(Clone::clone)
}

/// Make a report of the results of one host. A report reads the records in
/// several places, all through [`crate::strike::Strikes::load`]: they leave
/// out the same runs while `work` runs on this thread.
pub(crate) fn with<T>(
    root: &Path,
    host: Option<&str>,
    work: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    struct Back(Option<Only>);
    impl Drop for Back {
        fn drop(&mut self) {
            ONLY.set(self.0.take());
        }
    }
    let Some(host) = host else { return work() };
    let only = Only::new(&crate::strike::Strikes::load(root)?.book.hosts, host)?;
    let _back = Back(ONLY.replace(Some(only)));
    work()
}

/// The results in the ledger by host, those of runs and of benchmark passes.
fn results(root: &Path) -> Result<BTreeMap<String, u64>, Unread> {
    let strikes = crate::strike::Strikes::load(root)?;
    let mut out = BTreeMap::new();
    let mut add = |of: Option<&Of>| *out.entry(say(of)).or_default() += 1;
    strikes.hosts().for_each(&mut add);
    for pass in std::fs::read_dir(crate::store::bench(root))
        .into_iter()
        .flatten()
        .flatten()
    {
        for name in ["result.json", "rating.json"] {
            let file = pass.path().join(name);
            let doc = crate::bounded::read_text(&file, crate::bounded::STATE_MAX).ok();
            let doc = doc.and_then(|t| serde_json::from_str::<Value>(&t).ok());
            if let Some(doc) = doc {
                add(strikes.book.hosts.of(&doc).as_ref());
            }
        }
    }
    Ok(out)
}

/// The hosts that results are of, for a report on each: [`NONE`] last.
pub(crate) fn each(root: &Path) -> Result<Vec<String>, Unread> {
    Ok(names(&results(root)?))
}

fn names(results: &BTreeMap<String, u64>) -> Vec<String> {
    let mut names: Vec<_> = results
        .keys()
        .map(|name| name.replace(" (stated later)", ""))
        .collect();
    names.sort_by_key(|name| (name == NONE, name.clone()));
    names.dedup();
    names
}

/// Say in a document of figures which host they are of, or that they put
/// several together. Nothing is added when all are of one.
pub(crate) fn note(root: &Path, doc: &mut Value) {
    if !doc.is_object() {
        return;
    }
    if let Some(only) = only() {
        doc["host"] = only.say().into();
        return;
    }
    match results(root) {
        // Before there is a host nobody could name one.
        Ok(all) if names(&all).len() > 1 => {
            doc["hosts"] = json!({"results": all, "text": together(&all)});
        }
        Ok(_) => {}
        Err(why) => doc["hosts"] = json!({"text": format!("the hosts are not known: {}", why.0)}),
    }
}

/// One line on results of several hosts.
pub(crate) fn together(all: &BTreeMap<String, u64>) -> String {
    let all: Vec<_> = all
        .iter()
        .map(|(name, n)| format!("{n} of {name}"))
        .collect();
    format!(
        "these figures put several computers together: {}; times and speeds do not compare. \
         --host ID shows one, --by-host each",
        all.join(", ")
    )
}

/// The lines below a report's text for what [`note`] added.
pub(crate) fn line(doc: &Value) -> Option<String> {
    let only = || {
        Some(format!(
            "only results of the host {}",
            doc["host"].as_str()?
        ))
    };
    let several = doc["hosts"]["text"].as_str().map(str::to_owned);
    several.or_else(only)
}
