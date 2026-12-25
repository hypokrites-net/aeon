// SPDX-License-Identifier: BSD-3-Clause
//! `aeon host`.

use super::{CLAIM, EVENT, Host, NONE, PARTS, Rename, Revision, text};
use crate::WRONG_WORDS;
use crate::identity::{self, Book, Kind};
use crate::machine::parts::MISSING;
use crate::sign::{Keys, system};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `aeon host ARGS`.
pub fn execute(args: Vec<OsString>) -> Result<String, String> {
    let (mut root, mut json, mut same) = (None, false, false);
    let mut words = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--root") if root.is_none() => {
                root = Some(PathBuf::from(it.next().ok_or(WRONG_WORDS)?))
            }
            Some("--json") if !json => json = true,
            Some("--same") if !same => same = true,
            Some(word) if !word.starts_with("--") => words.push(word.to_owned()),
            _ => return Err(WRONG_WORDS.into()),
        }
    }
    let root = root.unwrap_or_else(crate::store::default_root);
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    if !matches!(words.first(), None | Some(&"list" | &"show")) {
        by_the_owner(|| identity::worker(&root))?;
    }
    let keys = system(&root);
    let doc = match (words.as_slice(), same) {
        (["list"], false) => list(&root)?,
        (["show"], false) => show(&root, None)?,
        (["show", id], false) => show(&root, Some(id))?,
        (["name", id], same) => {
            let id = own_id(id, &names_here())?;
            name(
                &root,
                &*keys,
                Rename { id, same },
                crate::machine::parts::read,
            )?
        }
        (["claims-earlier"], false) => claim(&root, &*keys)?,
        (["import", file], false) => {
            let file = Path::new(file);
            let text = crate::bounded::read_text(file, crate::bounded::JSONL_MAX)
                .map_err(|e| format!("{}: {e}", file.display()))?;
            import(&root, &text)?
        }
        _ => return Err(WRONG_WORDS.into()),
    };
    Ok(match json {
        true => crate::canonical::text(&doc),
        false => say(&doc),
    })
}

/// Call the computer of the ledger in `root` by this ID, as `aeon host name`
/// does.
pub(crate) fn name_here(root: &Path, id: &str) -> Result<(), String> {
    let id = own_id(id, &names_here())?;
    let rename = Rename { id, same: false };
    let read = crate::machine::parts::read;
    name(root, &*system(root), rename, read).map(|_| ())
}

/// What a worker says about the computer is nobody's word.
pub(super) fn by_the_owner(worker: impl FnOnce() -> bool) -> Result<(), String> {
    match worker() {
        true => Err("this runs inside a run of Aeon: only the owner says that of a host".into()),
        false => Ok(()),
    }
}

/// The names of this computer and of who uses it, which are never kept.
pub(super) fn names_here() -> Vec<String> {
    let names = ["COMPUTERNAME", "HOSTNAME", "USERNAME", "USER", "LOGNAME"];
    let mut all: Vec<_> = names.iter().filter_map(|n| std::env::var(n).ok()).collect();
    all.extend(std::fs::read_to_string("/proc/sys/kernel/hostname"));
    all.iter().map(|name| name.trim().to_owned()).collect()
}

/// An ID that the owner may give this host.
pub(super) fn own_id<'a>(id: &'a str, here: &[String]) -> Result<&'a str, String> {
    if !super::is_id(id) {
        return Err("an ID has up to 64 letters, digits and . _ -, a letter or digit first".into());
    }
    if here.iter().any(|name| name.eq_ignore_ascii_case(id)) {
        return Err(
            "this is the name of the computer or of its user, which Aeon does not keep: \
             choose another ID"
                .into(),
        );
    }
    Ok(id)
}

fn described(host: &Host, own: bool) -> Value {
    let revision = |r: &Revision| {
        json!({"id": r.id, "rev": r.rev, "ts": r.ts, "number": r.number,
            "hardware": r.hardware, "family": r.family, "signed": r.signed})
    };
    let revisions: Vec<_> = host.revisions.iter().map(revision).collect();
    json!({"id": host.name(), "here": own, "revisions": revisions})
}

pub(super) fn list(root: &Path) -> Result<Value, String> {
    let book = book(root)?;
    let own = book.hosts.own();
    let all = book.hosts.known();
    let all: Vec<_> = all.map(|h| described(h, own == Some(h))).collect();
    let claim = book.hosts.claim.as_ref();
    let refused = book.refused.iter().filter(|r| r.event == EVENT);
    Ok(json!({"hosts": all,
        "earlier": claim.map(|c| json!({"to": c.to, "by": c.by})),
        "refused": refused.map(identity::Refused::json).collect::<Vec<_>>()}))
}

pub(super) fn show(root: &Path, id: Option<&str>) -> Result<Value, String> {
    let book = book(root)?;
    let own = book.hosts.own();
    let host = match id {
        None => own.ok_or("this computer has no host yet: the next record of Aeon makes it")?,
        Some(id) => {
            let mut all = book.hosts.known();
            let found = all.find(|h| h.has(id));
            found.ok_or_else(|| format!("no host {id}: aeon host list shows them"))?
        }
    };
    let mut doc = described(host, own == Some(host));
    doc["names"] = json!(host.names);
    let mut machines = book.live().filter(|(_, i)| i.kind == Kind::Machine);
    let signs = |i: &identity::Identity| book.hosts.of_machine(i.first()) == Some(host);
    let machine = machines.find(|(_, i)| signs(i));
    doc["machine"] = machine.map(|(_, i)| i.fingerprint.as_str()).into();
    Ok(doc)
}

pub(super) fn name(
    root: &Path,
    keys: &dyn Keys,
    rename: Rename,
    read: impl FnOnce() -> Value,
) -> Result<Value, String> {
    let id = rename.id;
    let held = super::locked(root)?;
    let _held = held.ok_or("another Aeon looks at the parts of this computer: try again")?;
    let hosts = book(root)?.hosts;
    if hosts.own().is_some_and(|own| own.name() == id) {
        return show(root, None);
    }
    let taken = hosts.known().find(|h| h.has(id));
    let taken = taken.filter(|h| hosts.own() != Some(h));
    match (taken, rename.same) {
        (Some(_), false) => {
            return Err(format!(
                "{id} is a host that was brought in. If it is this computer: aeon host name {id} --same"
            ));
        }
        (None, true) => return Err(format!("no other host has the ID {id}")),
        _ => {}
    }
    let day = crate::clock::stamp();
    super::renew(root, keys, &day[..10], read(), Some(rename))?;
    show(root, None).and_then(|doc| match doc["id"] == id {
        true => Ok(doc),
        false => Err("the ledger did not take the new ID: aeon ledger verify says why".into()),
    })
}

/// The owner says that the records from before the first host are of it.
pub(super) fn claim(root: &Path, keys: &dyn Keys) -> Result<Value, String> {
    let book = book(root)?;
    let own = book.hosts.own().ok_or(NO_OWN)?;
    let (first, _) = book.hosts.first.ok_or(NO_OWN)?;
    let to = first.and_then(|n| n.checked_sub(1));
    let to = to.ok_or("the record of this host stands outside the ledger's chain")?;
    let host = super::current(root).ok_or(NO_OWN)?;
    let mut event = Map::new();
    event.insert("event".into(), EVENT.into());
    event.insert("op".into(), CLAIM.into());
    event.insert("host".into(), own.name().into());
    event.insert("to".into(), to.into());
    if book.persons().next().is_none() {
        super::write(root, event, &host, None)?;
        return list(root);
    }
    let at = identity::mine(&book, keys, Kind::Person, None);
    let who = at.map(|at| &book.all[at]).filter(|who| who.admin);
    let who = who.ok_or("only the administrator says that, and this account has not their key")?;
    event.insert("by".into(), who.name.as_str().into());
    let machine = identity::working_machine(root, keys);
    identity::bind(root, &mut event, machine.as_ref())?;
    let nonce = event["nonce"].as_str().unwrap_or_default().to_owned();
    for event in identity::sign_all(keys, who, vec![event])? {
        super::write(root, event, &host, machine.as_ref())?;
    }
    self::book(root)?.taken(&nonce)?;
    list(root)
}

const NO_OWN: &str = "this computer has no host yet: the next record of Aeon makes it";

/// A text that could be an address or a number of one single device.
fn private(part: &str, value: &str) -> bool {
    let hex = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let words = value.split(|c: char| c.is_whitespace() || "()[],;".contains(c));
    let address = |word: &str| {
        let mac = |sep| word.split(sep).count() == 6 && word.split(sep).all(hex);
        let numbers = || word.split('.').all(|n| n.parse::<u8>().is_ok());
        // A version can have four numbers, too.
        let version = matches!(part, "bios" | "os");
        mac(':')
            || mac('-')
            || !version && word.split('.').count() == 4 && numbers()
            || word
                .parse::<std::net::Ipv6Addr>()
                .is_ok_and(|_| word.len() > 4)
    };
    let low = value.to_ascii_lowercase();
    words.into_iter().any(address) || low.contains("serial") || low.contains("s/n")
}

/// The parts in a line of another computer: only those Aeon knows, in the
/// form it writes them. Others are named in `dropped`.
fn parts(hardware: &Value, dropped: &mut Vec<String>) -> Result<Value, String> {
    let given = hardware.as_object().ok_or("hardware is no object")?;
    let mut out = Map::new();
    for (key, value) in given {
        let Some(part) = PARTS.iter().find(|part| *part == key) else {
            if key != MISSING && !dropped.contains(key) {
                dropped.push(key.clone());
            }
            continue;
        };
        let texts: Vec<_> = match (*part, value) {
            (_, Value::Null) => Vec::new(),
            ("cores" | "threads" | "memory_gb", Value::Number(n)) if n.is_u64() => Vec::new(),
            ("system" | "board" | "bios" | "os", Value::String(text)) => vec![text.as_str()],
            ("cpu" | "memory" | "gpus" | "disks" | "nics", Value::Array(all)) => {
                let texts: Option<_> = all.iter().map(Value::as_str).collect();
                texts.ok_or_else(|| format!("{part} is no list of texts"))?
            }
            _ => return Err(format!("{part} has another form")),
        };
        let bad = |text: &&str| text.len() > 200 || text.chars().any(char::is_control);
        if texts.iter().any(bad) {
            return Err(format!("{part} has a text that is no name of a part"));
        }
        if texts.iter().any(|text| private(part, text)) {
            return Err(format!(
                "{part} has a serial number or an address, which Aeon does not keep"
            ));
        }
        out.insert(key.clone(), value.clone());
    }
    let missing = PARTS.iter().filter(|part| !out.contains_key(**part));
    let missing: Vec<_> = missing.map(|part| (*part).to_owned()).collect();
    let why: Map<_, _> = missing
        .iter()
        .map(|part| {
            (
                part.clone(),
                "the line that was brought in does not say it".into(),
            )
        })
        .collect();
    out.extend(missing.into_iter().map(|part| (part, Value::Null)));
    if !why.is_empty() {
        out.insert(MISSING.into(), why.into());
    }
    Ok(out.into())
}

/// Bring in hosts of other computers, one JSON object on each line. Nothing
/// is written when one of them can't be taken.
pub(super) fn import(root: &Path, lines: &str) -> Result<Value, String> {
    let mut hosts = book(root)?.hosts;
    let (mut new, mut known, mut dropped) = (Vec::new(), 0_u64, Vec::new());
    for (n, line) in lines
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let mut read = || -> Result<(), String> {
            let e: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
            if e["event"] != EVENT || !e["op"].is_null() {
                return Err("expected a line with \"event\":\"host\"".into());
            }
            let ts = text(&e, "ts").and_then(crate::report::hourly::parse_time);
            ts.ok_or("ts is no time")?;
            let fields = ["ts", "event", "host", "rev", "hardware"];
            for key in e.as_object().into_iter().flatten().map(|(key, _)| key) {
                if !fields.contains(&key.as_str()) && !dropped.contains(key) {
                    dropped.push(key.clone());
                }
            }
            let mut event = json!({"event": EVENT, "source": "import", "ts": e["ts"],
                "host": e["host"], "rev": e["rev"]});
            event["hardware"] = parts(&e["hardware"], &mut dropped)?;
            let same = |r: &&Revision| {
                r.rev == event["rev"] && event["host"] == *r.id && r.hardware == event["hardware"]
            };
            if hosts.known().flat_map(|h| &h.revisions).any(|r| same(&r)) {
                known += 1;
                return Ok(());
            }
            hosts.take(&event, None)?;
            new.push(event);
            Ok(())
        };
        read().map_err(|why| format!("line {}: {why}; nothing was brought in", n + 1))?;
    }
    let count = new.len();
    for event in new {
        let host = format!(
            "{}#{}",
            text(&event, "host").unwrap_or_default(),
            event["rev"]
        );
        if let Value::Object(event) = event {
            super::write(root, event, &host, None)?;
        }
    }
    Ok(json!({"brought_in": count, "known": known, "dropped": dropped}))
}

fn plain(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Array(all) => all.iter().map(plain).collect::<Vec<_>>().join("; "),
        other => other.to_string(),
    };
    text.replace(char::is_control, " ")
}

fn get<'a>(doc: &'a Value, key: &str) -> &'a str {
    doc[key].as_str().unwrap_or_default()
}

fn say(doc: &Value) -> String {
    if let Some(n) = doc["brought_in"].as_u64() {
        let mut out = format!("{n} revisions brought in, {} known already", doc["known"]);
        if doc["dropped"].as_array().is_some_and(|all| !all.is_empty()) {
            out += &format!("\nnot kept: {}", plain(&doc["dropped"]));
        }
        return out;
    }
    let Some(all) = doc["hosts"].as_array() else {
        return one(doc);
    };
    let mut out: Vec<_> = all.iter().map(short).collect();
    if out.is_empty() {
        out.push("no host yet: the next record of Aeon on this computer makes it".into());
    }
    if let Some(to) = doc["earlier"]["to"].as_u64() {
        let by = doc["earlier"]["by"].as_str();
        let by = by.map_or("without a signature".into(), |by| format!("by {by}"));
        out.push(format!(
            "earlier records, up to number {to}: stated later to be of this computer, {by}"
        ));
    }
    for r in doc["refused"].as_array().into_iter().flatten() {
        out.push(format!(
            "refused: number {}: {}",
            r["number"],
            plain(&r["why"])
        ));
    }
    out.join("\n")
}

fn short(host: &Value) -> String {
    let last = host["revisions"].as_array().and_then(|all| all.last());
    let last = last.unwrap_or(&Value::Null);
    let place = match host["here"] == true {
        true => "this computer",
        false => "brought in",
    };
    let parts: Vec<_> = ["system", "cpu", "os"]
        .iter()
        .map(|part| &last["hardware"][*part])
        .filter(|value| !value.is_null())
        .map(plain)
        .collect();
    format!(
        "{}#{}  ({place})  since {}\n  {}",
        get(host, "id"),
        last["rev"],
        get(last, "ts"),
        parts.join(", ")
    )
}

fn one(host: &Value) -> String {
    let mut out = short(host).lines().next().unwrap_or_default().to_owned();
    if let Some(key) = host["machine"].as_str() {
        out += &format!("\n  signed by the machine's key {key}");
    }
    for r in host["revisions"].as_array().into_iter().flatten().rev() {
        out += &format!("\n\n{}#{}  since {}", get(r, "id"), r["rev"], get(r, "ts"));
        let hardware = &r["hardware"];
        for part in PARTS {
            let name = match part {
                "memory_gb" => "memory",
                "memory" => "modules",
                other => other,
            };
            let value = match (&hardware[part], part) {
                (Value::Null, _) => format!("- ({})", plain(&hardware[MISSING][part])),
                (gb, "memory_gb") => format!("{gb} GB"),
                (value, _) => plain(value),
            };
            out += &format!("\n  {name:<8} {value}");
        }
    }
    out
}

/// `ledger verify`: who the records are of, in one line. None while there is
/// no host.
pub(crate) fn verified(root: &Path, without: u64) -> Option<String> {
    let hosts = book(root).ok()?.hosts;
    let names: Vec<_> = hosts.known().map(Host::name).collect();
    if names.is_empty() {
        return None;
    }
    let earlier = hosts.claim.as_ref().map(|claim| {
        let own = hosts.own().map(Host::name).unwrap_or_default();
        format!(
            "; those up to number {} are of {own}, stated later",
            claim.to
        )
    });
    Some(format!(
        "hosts: {}; {without} records with {NONE}{}",
        names.join(", "),
        earlier.unwrap_or_default()
    ))
}

fn book(root: &Path) -> Result<Book, String> {
    Ok(Book::load(root, false)?)
}
