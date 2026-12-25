// SPDX-License-Identifier: BSD-3-Clause
//! Making identities, statements and signatures. A person is asked before
//! the chain is locked: the statement names the record it was made after.
//! The machine signs the record in its place, under the lock and only for so
//! long; without it the record is written unsigned and says why.

use super::{Book, CREATED, IDENTITY, Identity, Kind, statement};
use crate::sign::keys::{Held, Item, Keys, Made, New, OWN, SOFTWARE};
use crate::sign::{Public, Purpose};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::time::Duration;

/// So long a key that asks nobody may take.
const QUICK: Duration = Duration::from_secs(5);

pub(crate) type Signed = Map<String, Value>;

/// Signs records in their place with the key of this machine.
pub(crate) struct Machine<'a> {
    keys: &'a dyn Keys,
    held: Held,
}

impl Machine<'_> {
    pub fn fingerprint(&self) -> String {
        self.held.key.fingerprint()
    }

    /// `lmsig` for a record whose place is known.
    pub fn sign(&self, text: &str) -> Result<String, String> {
        let item = Item {
            purpose: Purpose::Record,
            text: text.to_owned(),
        };
        let made = self.keys.sign(&self.held, &[item], Some(QUICK))?;
        let made = made.first().ok_or("the key gave no signature")?;
        Ok(format!("{} {made}", self.held.key.fingerprint()))
    }
}

/// The key of this machine, made without a word the first time. It is a
/// software key then: it signs every record while the ledger is locked, which
/// a chip takes long for. `identity rotate --keep chip` moves it there.
pub(crate) fn machine<'a>(root: &Path, keys: &'a dyn Keys) -> Result<Machine<'a>, String> {
    if let Some(held) = keys.machine() {
        return Ok(Machine { keys, held });
    }
    let _held = deciding(root).map_err(|e| e.to_string())?;
    // Another run may have made it while this one waited.
    if let Some(held) = keys.machine() {
        return Ok(Machine { keys, held });
    }
    let book = Book::load(root, false)?;
    let mut name = String::new();
    for n in 1.. {
        name = if n == 1 {
            "machine".into()
        } else {
            format!("machine-{n}")
        };
        if book.named(&name).is_none() {
            break;
        }
    }
    let new = first(root, &name, Kind::Machine, None, None)?;
    let order = New {
        who: &name,
        asks: false,
        passphrase: false,
        keep: Some(SOFTWARE),
    };
    let new = keys.make(&order, new)?.first;
    let held = held(&new)?;
    let nonce = new["nonce"].as_str().unwrap_or_default().to_owned();
    let machine = Machine { keys, held };
    let made = add(root, new, Some(&machine));
    let made = made.and_then(|_| Book::load(root, false)?.taken(&nonce));
    if let Err(why) = made {
        // Kept, it would be taken for the machine's from now on, and all that
        // it signs refused.
        let _ = keys.withdraw(&machine.held);
        return Err(why);
    }
    Ok(machine)
}

/// The machine that signs the place of a statement, unless its key does not
/// open: its files may have come with a copy of the state dir from another
/// computer or account. A statement that names such a machine is refused, also
/// the one that brings the administrator back; one that names none counts when
/// it stands right after the record it was made after.
pub(crate) fn working_machine<'a>(root: &Path, keys: &'a dyn Keys) -> Option<Machine<'a>> {
    // No record reads like this. A key that is only slow once is asked again.
    let works = |m: &Machine| (0..2).any(|_| m.sign("does the key open?").is_ok());
    let found = machine(root, keys).ok().filter(works);
    if found.is_none() {
        // What another program left would be sealed between the two.
        let _ = crate::chain::begin(root);
    }
    found
}

/// Why only one statement at a time can be made without a machine that signs,
/// and what helps.
pub(crate) fn one_at_a_time(book: &Book, keys: &dyn Keys) -> String {
    let held = keys.machine();
    let shut = book
        .live()
        .find(|(_, i)| held.as_ref().is_some_and(|h| h.key == i.held.key));
    let helps = shut.map(|(_, i)| {
        format!(
            ". If it stays so, aeon identity retire {} makes room for a new key",
            i.name
        )
    });
    format!(
        "this machine's own key gives no signature, and without it only one run can be decided \
         at a time{}",
        helps.unwrap_or_default()
    )
}

/// The machine as it is: its key signs already, and none is made.
pub(crate) fn signing<'a>(book: &Book, keys: &'a dyn Keys) -> Option<Machine<'a>> {
    let held = keys.machine()?;
    let fingerprint = held.key.fingerprint();
    let mut live = book.live();
    let known = live.any(|(_, i)| i.kind == Kind::Machine && i.fingerprint == fingerprint);
    known.then_some(Machine { keys, held })
}

fn held(event: &Signed) -> Result<Held, String> {
    let get = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or_default();
    Ok(Held {
        key: Public::parse(get("key"))?,
        keeping: get("keeping").into(),
    })
}

/// One at a time decides over a state dir. This is not the lock of the chain.
pub(crate) fn deciding(root: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(root)?;
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("feedback.lock"))?;
    file.lock()?;
    Ok(file)
}

/// What binds a statement to this ledger, to now, to the computer it is made
/// on and to the machine that signs the place it gets.
pub(crate) fn bind(
    root: &Path,
    event: &mut Signed,
    machine: Option<&Machine>,
) -> Result<(), String> {
    if let Some(machine) = machine {
        event.insert("machine".into(), machine.fingerprint().into());
    }
    // Before the last record is named: this may write one.
    if let Some(host) = crate::host::here(root) {
        event.insert(crate::host::ID.into(), host.into());
    }
    let mut status = crate::chain::status(root);
    if status.head.is_none() {
        crate::chain::begin(root).map_err(|e| e.to_string())?;
        status = crate::chain::status(root);
    }
    let (Some((number, hash)), Some(id)) = (&status.head, &status.id) else {
        return Err(status
            .warning()
            .unwrap_or_else(|| "the ledger has no chain to sign for".into()));
    };
    event.insert("after".into(), format!("{number}:{hash}").into());
    event.insert("chain".into(), id.as_str().into());
    event.insert("nonce".into(), crate::chain::name().into());
    if !event.contains_key("ts") {
        event.insert("ts".into(), crate::clock::stamp().into());
    }
    Ok(())
}

/// What a new key says about itself first.
fn first(
    root: &Path,
    name: &str,
    kind: Kind,
    model: Option<&str>,
    machine: Option<&Machine>,
) -> Result<Signed, String> {
    let Value::Object(mut new) = json!({"event": IDENTITY, "op": "create", "name": name,
        "kind": kind.name()})
    else {
        return Err("an identity is an object".into());
    };
    if let Some(model) = model {
        new.insert("model".into(), model.into());
    }
    bind(root, &mut new, machine)?;
    Ok(new)
}

/// Write a statement, with the machine's signature of its place.
pub(crate) fn add(root: &Path, event: Signed, machine: Option<&Machine>) -> Result<String, String> {
    crate::store::record::append_signed(root, event, machine).map_err(|e| e.to_string())
}

/// Write statements and say whether they count.
fn write(root: &Path, signed: Vec<Signed>, machine: Option<&Machine>) -> Result<(), String> {
    let nonce = |e: &Signed| e["nonce"].as_str().unwrap_or_default().to_owned();
    let words: Vec<_> = signed.iter().map(nonce).collect();
    for event in signed {
        add(root, event, machine)?;
    }
    let book = Book::load(root, false)?;
    words.iter().try_for_each(|word| book.taken(word))
}

/// Sign statements as `who`, all with one question to a person.
pub(crate) fn sign_all(
    keys: &dyn Keys,
    who: &Identity,
    events: Vec<Signed>,
) -> Result<Vec<Signed>, String> {
    let mut events = events;
    for event in &mut events {
        event.insert("signer".into(), who.fingerprint.as_str().into());
    }
    let items: Vec<_> = events
        .iter()
        .map(|event| Item {
            purpose: Purpose::Statement,
            text: statement(event),
        })
        .collect();
    let limit = QUICK.saturating_mul(items.len().try_into().unwrap_or(u32::MAX));
    let limit = (who.kind != Kind::Person).then_some(limit);
    let made = keys.sign(&who.held, &items, limit)?;
    if made.len() != events.len() {
        return Err("the key gave no signature".into());
    }
    for (event, sig) in events.iter_mut().zip(made) {
        event.insert("sig".into(), sig.into());
    }
    Ok(events)
}

/// The person that the settings of this account say decides here.
fn decides() -> Option<&'static str> {
    crate::settings::here().value("identity.name")
}

/// The identity of `kind` whose key this account has: the one called `name`,
/// for a person else the one of the settings, else the administrator, else
/// the oldest.
pub(crate) fn mine(book: &Book, keys: &dyn Keys, kind: Kind, name: Option<&str>) -> Option<usize> {
    let name = name.or(decides().filter(|_| kind == Kind::Person));
    let mut found: Vec<_> = book
        .live()
        .filter(|(_, i)| i.kind == kind && i.trusted())
        .filter(|(_, i)| name.is_none_or(|n| i.name == n))
        .filter(|(_, i)| keys.holds(&i.held))
        .collect();
    found.sort_by_key(|(at, i)| (!i.admin, *at));
    found.first().map(|(at, _)| *at)
}

/// Where a new key is kept: where the command says, else for a person's where
/// the settings of this account say. None: as [`New`] has it.
pub(super) fn keep(
    kind: Kind,
    passphrase: bool,
    asked: Option<&str>,
) -> Result<Option<&str>, String> {
    let usual = crate::settings::here().value("identity.keep");
    match usual.filter(|_| kind == Kind::Person && asked.is_none() && !passphrase) {
        Some(OWN) => Err(
            "by your settings (identity.keep) your key is one that you have already: name its \
             public half with --public-key FILE, or say --keep chip or --keep software"
                .into(),
        ),
        Some(usual) => Ok(Some(usual)),
        None => Ok(asked),
    }
}

/// An identity to be made with a new key.
pub(super) struct Create<'a> {
    pub name: &'a str,
    pub kind: Kind,
    pub model: Option<&'a str>,
    pub passphrase: bool,
    /// As in [`New`].
    pub keep: Option<&'a str>,
}

/// Make a key and its identity. The first person is trusted from then on,
/// and vouches for the machine that was there before.
pub(super) fn create(root: &Path, keys: &dyn Keys, new: &Create) -> Result<Value, String> {
    let machine = working_machine(root, keys);
    create_with(root, keys, new, machine.as_ref())
}

fn create_with(
    root: &Path,
    keys: &dyn Keys,
    who: &Create,
    machine: Option<&Machine>,
) -> Result<Value, String> {
    let (name, kind) = (who.name, who.kind);
    let book = Book::load(root, false)?;
    book.free(name)?;
    let person = kind == Kind::Person;
    let begins = person && book.persons().next().is_none();
    if !begins && mine(&book, keys, Kind::Person, None).is_none() {
        return Err(format!("a person vouches for it, and {}", no_person(&book)));
    }
    let mut new = first(root, name, kind, who.model, machine)?;
    if begins {
        let machines: Vec<_> = book
            .live()
            .filter(|(_, i)| i.kind == Kind::Machine && keys.holds(&i.held))
            .map(|(_, i)| i.fingerprint.clone())
            .collect();
        new.insert("vouches".into(), json!(machines));
    }
    let order = New {
        who: name,
        asks: person,
        passphrase: who.passphrase,
        keep: who.keep,
    };
    let Made { first: new, said } = keys.make(&order, new)?;
    let fingerprint = held(&new)?.key.fingerprint();
    add(root, new, machine)?;
    if !begins {
        vouch(root, keys, &fingerprint, None)?;
    }
    let mut doc = shown(root, &fingerprint)?;
    if !said.is_empty() {
        doc["said"] = said.into();
    }
    Ok(doc)
}

/// The identity with this key, as it is now.
pub(super) fn shown(root: &Path, fingerprint: &str) -> Result<Value, String> {
    let book = Book::load(root, false)?;
    let found = book.all.iter().find(|i| i.fingerprint == fingerprint);
    let found = found.map(Identity::json);
    found.ok_or_else(|| {
        let why = book.refused.last().map(super::Refused::say);
        format!("the identity does not count: {}", why.unwrap_or_default())
    })
}

/// A statement of a person of this account about the identity with the key
/// `of`.
pub(super) fn say(
    root: &Path,
    keys: &dyn Keys,
    who: Option<&str>,
    fields: Value,
) -> Result<(), String> {
    let book = Book::load(root, false)?;
    let at = mine(&book, keys, Kind::Person, who)
        .ok_or_else(|| format!("{}: nobody here can say that", no_person(&book)))?;
    say_as(root, keys, &book.all[at], fields)
}

pub(super) fn say_as(
    root: &Path,
    keys: &dyn Keys,
    who: &Identity,
    fields: Value,
) -> Result<(), String> {
    say_on(
        root,
        keys,
        who,
        fields,
        working_machine(root, keys).as_ref(),
    )
}

/// The same with the machine that signs the place.
pub(super) fn say_on(
    root: &Path,
    keys: &dyn Keys,
    who: &Identity,
    fields: Value,
    machine: Option<&Machine>,
) -> Result<(), String> {
    let Value::Object(mut event) = fields else {
        return Err("a statement is an object".into());
    };
    event.insert("event".into(), IDENTITY.into());
    event.insert("by".into(), who.name.as_str().into());
    bind(root, &mut event, machine)?;
    let signed = sign_all(keys, who, vec![event])?;
    write(root, signed, machine)
}

/// Make the administrator a recovery key in `file` and name its public half
/// in the ledger. It takes the place of the one before.
pub(super) fn recovery(root: &Path, keys: &dyn Keys, file: &Path) -> Result<(), String> {
    let book = Book::load(root, false)?;
    let at = book
        .admin()
        .ok_or("nobody is the administrator yet: aeon identity create NAME --kind person")?;
    let who = &book.all[at];
    if !keys.holds(&who.held) {
        return Err(format!(
            "only {}, the administrator, makes it, and this account does not have their key",
            who.name
        ));
    }
    let key = keys.recovery(&who.name, file)?;
    let fields = json!({"op": "recovery", "of": who.fingerprint, "name": who.name,
        "kind": who.kind.name(), "key": key.line()});
    say_as(root, keys, who, fields).map_err(|why| {
        format!("the ledger does not name the recovery key, so that its file is of no use: {why}")
    })
}

/// Give the administrator the key `new` with the recovery key in `file`.
pub(super) fn recover(
    root: &Path,
    keys: &dyn Keys,
    file: &Path,
    who: &Identity,
    signer: &Public,
    new: &Held,
) -> Result<(), String> {
    let Value::Object(mut event) = json!({"event": IDENTITY, "op": "recover",
        "of": who.fingerprint, "name": who.name, "by": who.name, "kind": who.kind.name(),
        "key": new.key.line(), "keeping": new.keeping, "signer": signer.fingerprint()})
    else {
        return Err("a statement is an object".into());
    };
    let machine = working_machine(root, keys);
    bind(root, &mut event, machine.as_ref())?;
    let sig = keys.recover(file, signer, &statement(&event))?;
    event.insert("sig".into(), sig.into());
    write(root, vec![event], machine.as_ref())
}

pub(super) fn vouch(
    root: &Path,
    keys: &dyn Keys,
    fingerprint: &str,
    who: Option<&str>,
) -> Result<(), String> {
    let book = Book::load(root, false)?;
    let of = book.live().find(|(_, i)| i.fingerprint == fingerprint);
    let (_, of) = of.ok_or("nobody has this key now")?;
    let fields = json!({"op": "vouch", "of": of.fingerprint, "name": of.name,
        "kind": of.kind.name()});
    say(root, keys, who, fields)
}

/// The person of this account who decides. The first time their key is made.
pub(crate) fn first_person(root: &Path, keys: &dyn Keys) -> Result<Option<Value>, String> {
    let machine = working_machine(root, keys);
    // Two that decide at once make one person.
    let _held = deciding(root).map_err(|e| e.to_string())?;
    let book = Book::load(root, false)?;
    if book.persons().next().is_some() {
        return Ok(None);
    }
    let me = crate::discover::dispatch::me();
    let name = if me.is_empty() { "owner".into() } else { me };
    let person = Create {
        name: &name,
        kind: Kind::Person,
        model: None,
        passphrase: false,
        keep: keep(Kind::Person, false, None)?,
    };
    create_with(root, keys, &person, machine.as_ref()).map(Some)
}

/// Said when this account has no key of a person, or none of the one that its
/// settings name: how it gets one.
pub(crate) fn no_person(book: &Book) -> String {
    if let Some(name) = decides() {
        return format!(
            "this account has no key of {name}, who decides here by its settings (identity.name)"
        );
    }
    let lacks = "this account has no key of a person";
    let Some(at) = book.admin() else {
        return format!("{lacks}: aeon identity create NAME --kind person makes one");
    };
    let who = book.all[at].name.replace(char::is_control, " ");
    let lost = match book.recovery(at) {
        Some(_) => "aeon identity recover --file FILE makes a new one",
        None => "there is no recovery key that could make a new one",
    };
    format!(
        "{lacks}. If you are {who}, the administrator, and yours is lost, {lost}. Any other \
         person without a key here can only flag a run or dispute a decision"
    )
}

/// Why a decision of this account's person needs the terminal, where it does.
pub(crate) fn on_terminal(root: &Path, keys: &dyn Keys) -> Option<&'static str> {
    // The decision itself says why a ledger cannot be read.
    let book = Book::load(root, false).ok()?;
    if let Some(at) = mine(&book, keys, Kind::Person, None) {
        let asks = keys.on_terminal(&book.all[at].held);
        return asks.then_some("your key asks for its passphrase on the terminal");
    }
    // The first person's key is made then, and no other. Only Windows asks for
    // a new one itself, and only for one in the chip.
    let first = book.persons().next().is_none();
    let works = || keys.chip().is_ok_and(|chip| chip["state"] == "ready");
    (first && !(cfg!(windows) && works())).then_some(
        "nobody has a key here yet. Your first decision makes yours, and asks for its new \
         passphrase on the terminal",
    )
}

/// Record who a run is from and for, signed by the orchestrator `name`,
/// before anything else is recorded of the run.
pub(crate) fn created(
    root: &Path,
    keys: &dyn Keys,
    name: &str,
    fields: Value,
) -> Result<(), String> {
    let book = Book::load(root, false)?;
    let at = book.named(name).ok_or_else(|| {
        format!(
            "{name} has no identity: aeon identity create {name} --kind orchestrator --model MODEL"
        )
    })?;
    let who = &book.all[at];
    if who.kind != Kind::Orchestrator {
        return Err(format!("{name} is a {}, no orchestrator", who.kind.name()));
    }
    if !keys.holds(&who.held) {
        return Err(format!("this account does not have the key of {name}"));
    }
    if let Some(person) = fields["for"].as_str()
        && !book.persons().any(|(_, i)| i.name == person)
    {
        return Err(format!("{person} is no person with an identity here"));
    }
    let Value::Object(mut event) = fields else {
        return Err("a task is an object".into());
    };
    event.insert("event".into(), CREATED.into());
    event.insert("by".into(), name.into());
    event.retain(|_, v| !v.is_null());
    let machine = working_machine(root, keys);
    bind(root, &mut event, machine.as_ref())?;
    let signed = sign_all(keys, who, vec![event])?;
    write(root, signed, machine.as_ref())
}
