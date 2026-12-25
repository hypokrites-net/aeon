// SPDX-License-Identifier: BSD-3-Clause
//! `aeon identity lookup`: whose key a fingerprint is, from the ledger's
//! identities first and then from the attached keyrings, each time with the
//! source. It reads, and changes nothing. Only with `--online` it asks others
//! ([`online`]), and only `--save` keeps what they had.

use super::fetch::Net;
use super::keyring::{self, Keyrings};
use super::source::Form;
use super::who::{is_fingerprint, plain, plain_name};
use super::{Book, Identity, Kind, Tally, online};
use crate::WRONG_WORDS;
use crate::sign::Keys;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The exit code when nobody is known by that fingerprint: 1 is an error, 2
/// a wrong command line.
const NOT_FOUND: i32 = 3;
/// A shorter part would fit many keys by chance.
const LEAST: usize = 6;
const SHORT_ID: &str = "this is a short PGP key ID, which two keys can have: give the whole \
                        fingerprint, 40 or 64 digits from 0 to 9 and A to F";

/// What is looked up.
#[derive(Debug, PartialEq)]
pub(super) enum Asked {
    /// The fingerprint of a key for SSH or a part of it, without `SHA256:`.
    Ssh(String),
    /// The whole fingerprint of a PGP key, in capital letters.
    Pgp(String),
}

impl Asked {
    /// A fingerprint of either kind. Only that of a PGP key is written with
    /// spaces, which the shell may have made words of, or with 0x.
    fn parse(words: &[&str]) -> Result<Self, String> {
        let text = words.join(" ");
        let text = text.trim();
        let hex: String = text.split_whitespace().collect();
        let marked = hex.strip_prefix("0x").or(hex.strip_prefix("0X"));
        let digits = marked.unwrap_or(&hex);
        let is_hex = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit());
        match digits.len() {
            40 | 64 if is_hex => Ok(Self::Pgp(digits.to_ascii_uppercase())),
            _ if is_hex && (marked.is_some() || hex.len() < text.len()) => Err(SHORT_ID.into()),
            _ => part(text).map(|part| Self::Ssh(part.to_owned())),
        }
    }

    pub fn form(&self) -> Form {
        match self {
            Self::Ssh(_) => Form::Ssh,
            Self::Pgp(_) => Form::Pgp,
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Ssh(text) | Self::Pgp(text) => text,
        }
    }

    /// Whether the key with the fingerprint `print` is meant.
    fn fits(&self, print: &str) -> bool {
        match self {
            Self::Pgp(asked) => print == asked,
            Self::Ssh(part) => {
                let hash = print.strip_prefix("SHA256:").unwrap_or(print);
                is_fingerprint(print) && hash.contains(part.as_str())
            }
        }
    }

    /// The whole fingerprint, as others can be asked for it.
    pub fn whole(&self) -> Result<String, String> {
        let print = match self {
            Self::Pgp(print) => return Ok(print.clone()),
            Self::Ssh(part) => format!("SHA256:{part}"),
        };
        if is_fingerprint(&print) {
            return Ok(print);
        }
        Err(match self.text().bytes().all(|b| b.is_ascii_hexdigit()) {
            true => SHORT_ID.into(),
            false => "others are asked only for a whole fingerprint: SHA256: and 43 characters, \
                      or the 40 or 64 digits of a PGP key"
                .into(),
        })
    }
}

/// What stands behind `SHA256:` in a whole fingerprint or in a part of one,
/// also as the screen shortens it.
fn part(asked: &str) -> Result<&str, String> {
    let part = asked.trim();
    let part = part.trim_end_matches('…').trim_end_matches("...");
    let part = part.strip_prefix("SHA256:").unwrap_or(part);
    let letter = |b: u8| b.is_ascii_alphanumeric() || b == b'+' || b == b'/';
    if !part.bytes().all(letter) {
        return Err("a fingerprint is SHA256: and then letters, digits, + and /".into());
    }
    match part.len() {
        0..LEAST => Err(format!(
            "a part of a fingerprint needs at least {LEAST} characters"
        )),
        _ => Ok(part),
    }
}

/// `aeon identity lookup WORDS`.
pub(super) fn execute(
    root: &Path,
    keys: &dyn Keys,
    net: &dyn Net,
    words: &[String],
) -> Result<Value, String> {
    let (mut print, mut online) = (Vec::new(), false);
    let mut options = BTreeMap::new();
    let mut words = words.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "--online" if !online => online = true,
            "--key" | "--source" | "--save" => {
                let value = words.next().ok_or(WRONG_WORDS)?;
                if options.insert(word, value).is_some() {
                    return Err(WRONG_WORDS.into());
                }
            }
            _ if word.starts_with("--") => return Err(WRONG_WORDS.into()),
            _ => print.push(word),
        }
    }
    let option = |name| options.get(name).copied();
    let asked = match (option("--key"), &print[..]) {
        (Some(file), []) if !online && options.len() == 1 => {
            let print = super::cli::public(Path::new(file))?.fingerprint();
            Asked::parse(&[&print])?
        }
        (None, [_, ..]) if online || options.is_empty() => Asked::parse(&print)?,
        _ => return Err(WRONG_WORDS.into()),
    };
    let name = option("--save");
    if let Some(name) = name {
        super::cli::good_name(name)?;
    }
    let (book, tally) = super::audit::signatures(root)?;
    let mut doc = answer(&book, &Keyrings::load(root), tally, &asked);
    if online {
        let asking = online::execute(root, net, &asked, option("--source"))?;
        doc["online"] = asking.doc;
        if name.is_some() && asking.found.is_none() {
            let why = match online::found(&doc["online"]) {
                Some(true) => "Aeon can't use a key of this kind",
                _ => "no address had the key",
            };
            doc["online"]["not_saved"] = why.into();
        }
        if let (Some(name), Some((key, source))) = (name, asking.found) {
            let note = format!(
                "found at {} on {}, not checked: {}",
                source.name,
                crate::clock::seconds(crate::clock::now()),
                source.url
            );
            let ring = keyring::keep(root, keys, name, &key, &note).map_err(|why| {
                format!("{} has the key, but it is not saved: {why}", source.name)
            })?;
            doc["online"]["saved"] = json!({"name": name, "keyring": ring});
        }
    }
    Ok(doc)
}

/// The exit code for an answer. When nobody has the key and an address could
/// not say, nobody knows. A key that was to be saved and is not, is no success.
pub(super) fn code(doc: &Value) -> i32 {
    let here = doc["matches"].as_array().is_some_and(|all| !all.is_empty());
    let done = doc["online"]["not_saved"].is_null();
    match online::found(&doc["online"]) {
        _ if here && done => 0,
        Some(true) => i32::from(!done),
        Some(false) => NOT_FOUND,
        None => 1,
    }
}

/// A name and where it stands, for the notes.
type Named = (String, String, String);

fn answer(book: &Book, rings: &Keyrings, keys: Vec<Tally>, asked: &Asked) -> Value {
    let fits = |print: &str| asked.fits(print);
    let mut signed: BTreeMap<_, _> = keys
        .into_iter()
        .map(|k| (k.signer.fingerprint.clone(), k))
        .collect();
    let figures = |doc: &mut Value, print: &str| {
        let key = signed.get(print);
        doc["records"] = key.map_or(0, |k| k.records).into();
        doc["first"] = key.map(|k| k.first.as_str()).into();
        doc["last"] = key.map(|k| k.last.as_str()).into();
    };
    let mut matches = Vec::new();
    // Every key with its name, and which of them were asked for.
    let mut names: Vec<Named> = Vec::new();
    let ledger = || "the ledger".to_owned();
    for i in &book.all {
        names.push((i.fingerprint.clone(), i.name.clone(), ledger()));
        if fits(&i.fingerprint) {
            let mut doc = identity(book, i);
            figures(&mut doc, &i.fingerprint);
            matches.push(doc);
        }
    }
    for print in book.recovery_keys.keys() {
        let signer = book.signer(print);
        if fits(print) && signer.role == "recovery key" {
            let counts = book.recovery.values().any(|r| r.fingerprint() == *print);
            let mut doc = signer.json();
            doc["source"] = "ledger".into();
            doc["state"] = if counts { "active" } else { "replaced" }.into();
            figures(&mut doc, print);
            matches.push(doc);
        }
    }
    for ring in rings.iter() {
        for e in &ring.entries {
            if let Some(name) = &e.name {
                let from = format!("the keyring {}", ring.name());
                names.push((e.fingerprint.clone(), name.clone(), from));
            }
            if fits(&e.fingerprint) {
                let mut doc = json!({"source": "keyring", "keyring": ring.name(), "line": e.line,
                    "name": e.name, "options": e.options, "note": e.note, "notice": ring.notice,
                    "fingerprint": e.fingerprint, "method": e.key.describe()});
                figures(&mut doc, &e.fingerprint);
                matches.push(doc);
            }
        }
    }
    let found: BTreeSet<String> = matches
        .iter()
        .filter_map(|m| m["fingerprint"].as_str().map(str::to_owned))
        .collect();
    signed.retain(|print, _| fits(print) && !found.contains(print));
    let nameless: Vec<_> = signed.values().map(Tally::json).collect();
    // A ring that can't be read may be the one that has the key.
    let notices: Vec<_> = rings
        .iter()
        .filter_map(|r| Some(json!({"keyring": r.name(), "notice": r.notice.as_ref()?})))
        .collect();
    json!({"asked": asked.text(), "matches": matches, "notes": notes(book, &found, &names),
        "no_name": nameless, "keyrings": notices})
}

fn identity(book: &Book, i: &Identity) -> Value {
    let mut doc = i.json();
    doc["source"] = "ledger".into();
    doc["kind"] = i.role().into();
    doc["host"] = book.signer(&i.fingerprint).host.into();
    doc["state"] = if i.retired.is_some() {
        "retired"
    } else {
        "active"
    }
    .into();
    doc
}

/// Two names for one key, and one name for two keys. A person whose key was
/// rotated has several with one name, and that is as it should be.
fn notes(book: &Book, found: &BTreeSet<String>, names: &[Named]) -> Vec<String> {
    let first = |print: &str| {
        let owner = book.all.iter().rfind(|i| i.fingerprint == print);
        owner.map(Identity::first)
    };
    let mut out = Vec::new();
    for print in found {
        let mine: Vec<_> = names.iter().filter(|(p, ..)| p == print).collect();
        let mut seen: Vec<&Named> = Vec::new();
        for new in &mine {
            if !seen
                .iter()
                .any(|s| s.1.to_lowercase() == new.1.to_lowercase())
            {
                seen.push(new);
            }
        }
        if seen.len() > 1 {
            let each = seen
                .iter()
                .map(|(_, name, from)| format!("{} in {from}", plain_name(name)));
            let each: Vec<_> = each.collect();
            out.push(format!(
                "one key, {} names: {}",
                seen.len(),
                each.join(", ")
            ));
        }
        for (_, name, _) in &seen {
            for (other, same, from) in names {
                let both = first(other).is_some() && first(other) == first(print);
                if other != print && !both && same.to_lowercase() == name.to_lowercase() {
                    let note = format!(
                        "one name, two keys: {} is also {other} in {from}",
                        plain_name(name)
                    );
                    if !out.contains(&note) {
                        out.push(note);
                    }
                }
            }
        }
    }
    out
}

/// The answer in plain words.
pub(super) fn say(doc: &Value) -> String {
    let text = |v: &Value| v.as_str().map(plain).unwrap_or_default();
    let list = |key: &str| doc[key].as_array().cloned().unwrap_or_default();
    let count = |m: &Value| match m["records"].as_u64().unwrap_or(0) {
        0 => "signed no record here".to_owned(),
        1 => format!("signed 1 record, {}", text(&m["last"])),
        n => format!(
            "signed {n} records, the first {}, the last {}",
            text(&m["first"]),
            text(&m["last"])
        ),
    };
    let mut out = Vec::new();
    for m in list("matches") {
        let name = m["name"]
            .as_str()
            .map_or("without a name".into(), plain_name);
        if m["source"] == "keyring" {
            out.push(format!("{name} · {}", text(&m["fingerprint"])));
            out.push(format!(
                "  from the keyring {}, line {}: not an identity here",
                text(&m["keyring"]),
                m["line"]
            ));
            if let Some(options) = m["options"].as_str() {
                out.push(format!(
                    "  options {}, which grant nothing here",
                    plain(options)
                ));
            }
            out.extend(
                m["note"]
                    .as_str()
                    .map(|note| format!("  {}", keyring::noted(note))),
            );
        } else {
            let mut words = vec![name];
            if m["name"] != m["kind"] && m["kind"] != "recovery key" {
                words.push(text(&m["kind"]));
            }
            if m["kind"] == Kind::Machine.name() {
                let host = m["host"].as_str().map(plain_name);
                words.push(host.unwrap_or("host not known".into()));
            }
            words.push(text(&m["fingerprint"]));
            out.push(words.join(" · "));
            let mut state = text(&m["state"]);
            if m["retired"].is_object() {
                let why = text(&m["retired"]["reason"]);
                state = format!("retired at number {}: {why}", m["retired"]["number"]);
            }
            let vouched = m["vouched_by"].as_array().map(|all| {
                let all: Vec<_> = all
                    .iter()
                    .filter_map(Value::as_str)
                    .map(plain_name)
                    .collect();
                match (all.is_empty(), m["admin"] == true) {
                    (_, true) => ", set up this Aeon".into(),
                    (true, _) => ", nobody vouched for it".into(),
                    _ => format!(", vouched for by {}", all.join(", ")),
                }
            });
            out.push(format!(
                "  from the identities of the ledger{}; {state}",
                vouched.unwrap_or_default()
            ));
        }
        out.push(format!("  {}", count(&m)));
    }
    if out.is_empty() {
        out.push(format!(
            "no name known for {}: no identity here and no attached keyring has such a key",
            text(&doc["asked"])
        ));
        let asked = doc["asked"].as_str().unwrap_or_default();
        if matches!(asked.len(), 8 | 16) && asked.bytes().all(|b| b.is_ascii_hexdigit()) {
            let short = "as the ID of a PGP key it is too short, since two keys can have the same: \
                         give the whole fingerprint";
            out.push(short.into());
        }
    }
    for m in list("no_name") {
        out.push(format!(
            "{}, no name known: {}",
            text(&m["fingerprint"]),
            count(&m)
        ));
    }
    out.extend(list("notes").iter().map(text));
    for ring in list("keyrings") {
        out.push(format!(
            "keyring {}: {}",
            text(&ring["keyring"]),
            text(&ring["notice"])
        ));
    }
    out.extend(online::say(&doc["online"]));
    out.join("\n")
}
