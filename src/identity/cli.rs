// SPDX-License-Identifier: BSD-3-Clause
//! `aeon identity`.

use super::act;
use super::fetch::{Curl, Net};
use super::{Book, IDENTITY, Identity, Kind, keyring, lookup, source};
use crate::WRONG_WORDS;
use crate::sign::keys::{self, CHIP, Held, Keys, Made, New, OWN, SOFTWARE};
use crate::sign::{Public, system};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A name fits on a line and in a command.
const LONGEST: usize = 64;

struct Args {
    action: String,
    name: Option<String>,
    options: Map<String, Value>,
}

impl Args {
    fn get(&self, key: &str) -> Option<&str> {
        self.options.get(key).and_then(Value::as_str)
    }

    /// The name that is given, empty where a command takes none.
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    fn passphrase(&self) -> bool {
        self.options.contains_key("passphrase")
    }

    fn kind(&self, default: Option<Kind>) -> Result<Kind, String> {
        let kind = self.get("kind").map_or(default, Kind::parse);
        kind.ok_or_else(|| WRONG_WORDS.into())
    }

    /// Who is one model knows its own work only by saying which.
    fn model(&self, kind: Kind) -> Result<Option<String>, String> {
        match (kind, self.get("model")) {
            (Kind::Orchestrator, None) => Err(
                "an orchestrator says which model it is, so that it does not judge its own work: \
                 --model MODEL, or --model none for a program"
                    .into(),
            ),
            (Kind::Orchestrator, model) => Ok(model.map(str::to_owned)),
            (_, Some(_)) => Err("only an orchestrator has --model".into()),
            (_, None) => Ok(None),
        }
    }
}

/// `aeon identity ARGS`: what to print, and the exit code.
pub fn execute(args: Vec<OsString>) -> Result<(String, i32), String> {
    let mut root = None;
    let mut json = false;
    let mut words = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--root") if root.is_none() => {
                root = Some(PathBuf::from(it.next().ok_or(WRONG_WORDS)?))
            }
            Some("--json") if !json => json = true,
            Some(word) => words.push(word.to_owned()),
            None => return Err(WRONG_WORDS.into()),
        }
    }
    let root = root.unwrap_or_else(crate::store::default_root);
    not_by_a_worker(&words, || worker(&root))?;
    answer(&root, &*system(&root), &Curl, &words, json)
}

/// A worker changes neither identities nor keyrings, nor who is asked.
pub(super) fn not_by_a_worker(
    words: &[String],
    worker: impl FnOnce() -> bool,
) -> Result<(), String> {
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let what = match words[..] {
        ["lookup", ref rest @ ..] if rest.contains(&"--save") => "a worker changes no keyrings",
        [] | ["list" | "lookup", ..] | ["keyring" | "source", "list"] => return Ok(()),
        ["keyring", ..] => "a worker changes no keyrings",
        ["source", ..] => "a worker sets no addresses of keys",
        _ => "a worker has no identity, and makes none",
    };
    match worker() {
        true => Err(format!("{what}: this runs inside a run of Aeon")),
        false => Ok(()),
    }
}

pub(super) fn answer(
    root: &Path,
    keys: &dyn Keys,
    net: &dyn Net,
    words: &[String],
    json: bool,
) -> Result<(String, i32), String> {
    let (doc, say, code): (_, fn(&Value) -> String, _) = match words.split_first() {
        Some((word, rest)) if word == "keyring" => {
            (keyring::execute(root, keys, rest)?, keyring::say, 0)
        }
        Some((word, rest)) if word == "source" => (source::execute(root, rest)?, source::say, 0),
        Some((word, rest)) if word == "lookup" => {
            let doc = lookup::execute(root, keys, net, rest)?;
            let code = lookup::code(&doc);
            (doc, lookup::say, code)
        }
        _ => return Ok((run(root, keys, words, json)?, 0)),
    };
    Ok(match json {
        true => (crate::canonical::text(&doc), code),
        false => (say(&doc), code),
    })
}

/// An action on the identities of this ledger. It asks no network.
pub(crate) fn run(
    root: &Path,
    keys: &dyn Keys,
    words: &[String],
    json: bool,
) -> Result<String, String> {
    let args = parse(words)?;
    let doc = act(root, keys, &args)?;
    Ok(match json {
        true => crate::canonical::text(&doc),
        false => say(&args.action, &doc),
    })
}

fn parse(words: &[String]) -> Result<Args, String> {
    let (action, rest) = words.split_first().ok_or(WRONG_WORDS)?;
    let takes: &[&str] = match action.as_str() {
        "create" => &[
            "--kind",
            "--model",
            "--keep",
            "--public-key",
            "--passphrase",
            "--recovery",
        ],
        "recovery" => &["--file"],
        "recover" => &["--file", "--public-key", "--keep", "--passphrase"],
        "add" => &["--public-key", "--kind", "--model"],
        "rotate" => &["--public-key", "--model", "--keep", "--passphrase"],
        "retire" => &["--reason"],
        "vouch" | "list" | "require" => &[],
        _ => return Err(WRONG_WORDS.into()),
    };
    let mut args = Args {
        action: action.clone(),
        name: None,
        options: Map::new(),
    };
    let mut it = rest.iter();
    while let Some(word) = it.next() {
        if !word.starts_with("--") {
            if args.name.replace(word.clone()).is_some() {
                return Err(WRONG_WORDS.into());
            }
            continue;
        }
        if !takes.contains(&word.as_str()) {
            return Err(WRONG_WORDS.into());
        }
        let value = match word.as_str() {
            "--passphrase" => Value::Bool(true),
            _ => it.next().ok_or(WRONG_WORDS)?.as_str().into(),
        };
        if args.options.insert(word[2..].to_owned(), value).is_some() {
            return Err(WRONG_WORDS.into());
        }
    }
    let named = args.name.is_some();
    if named == matches!(action.as_str(), "list" | "recovery" | "recover") {
        return Err(WRONG_WORDS.into());
    }
    if let Some(name) = &args.name {
        good_name(name)?;
    }
    Ok(args)
}

/// Whether a name fits on a line and in a command.
pub(crate) fn good_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_alphanumeric() || " ._-@+".contains(c);
    let fits = !name.is_empty() && name.trim() == name && name.chars().count() <= LONGEST;
    match fits && name.chars().all(plain) {
        true => Ok(()),
        false => Err(format!(
            "a name has up to {LONGEST} letters, digits, spaces and . _ - @ +"
        )),
    }
}

fn act(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    let own = args.get("public-key").is_some();
    let action = match (args.action.as_str(), args.get("keep")) {
        // The person's own key: they name its public half, and nothing is made.
        ("create", Some(OWN)) if own && !args.passphrase() && args.get("recovery").is_none() => {
            args.kind(None)?;
            "add"
        }
        ("create", _) if own => return Err(WRONG_WORDS.into()),
        (_, Some(_)) if own => return Err(WRONG_WORDS.into()),
        (action, None | Some(CHIP | SOFTWARE)) => action,
        _ => return Err(WRONG_WORDS.into()),
    };
    match action {
        "list" => list(root, keys),
        "create" => create(root, keys, args),
        "recovery" => name_recovery(root, keys, args),
        "recover" => recover(root, keys, args),
        "add" => add(root, keys, args),
        "vouch" => vouch(root, keys, args.name()),
        "retire" => retire(root, keys, args),
        "rotate" => rotate(root, keys, args),
        "require" => require(root, keys, args.name()),
        _ => Err(WRONG_WORDS.into()),
    }
}

/// Who may sign.
fn list(root: &Path, keys: &dyn Keys) -> Result<Value, String> {
    let book = Book::load(root, false)?;
    let ending = ending(&book, keys);
    let here = |i: &Identity| {
        let mut doc = i.json();
        let ends = ending.iter().any(|(_, key)| *key == i.held.key);
        doc["move_before"] = ends.then_some(keys::PROMPT_ENDS).into();
        doc["here"] = keys.holds(&i.held).into();
        doc["label"] = keys.label(&i.held).into();
        let host = book.hosts.of_machine(i.first).map(crate::host::Host::name);
        doc["host"] = host.filter(|_| i.kind == Kind::Machine).into();
        doc
    };
    Ok(
        json!({"identities": book.all.iter().map(here).collect::<Vec<_>>(),
        "require": book.requires(),
        "recovery": recovery(&book),
        "refused": book.refused.iter().filter(|r| r.event == IDENTITY)
            .map(super::Refused::json).collect::<Vec<_>>()}),
    )
}

/// An identity with a new key.
fn create(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    let name = args.name();
    let kind = args.kind(None)?;
    let file = args.get("recovery").map(Path::new);
    let first = kind == Kind::Person && Book::load(root, false)?.persons().next().is_none();
    if file.is_some() && !first {
        return Err("only the first person, the administrator, has a recovery key".into());
    }
    let model = args.model(kind)?;
    let new = act::Create {
        name,
        kind,
        model: model.as_deref(),
        passphrase: args.passphrase(),
        keep: act::keep(kind, args.passphrase(), args.get("keep"))?,
    };
    let mut doc = act::create(root, keys, &new)?;
    if let Some(file) = file {
        act::recovery(root, keys, file)
            .map_err(|why| format!("{name} has a key now, but no recovery key: {why}"))?;
    }
    if first {
        doc["recovery"] = recovery(&Book::load(root, false)?);
    }
    Ok(doc)
}

/// The administrator's recovery key.
fn name_recovery(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    act::recovery(root, keys, Path::new(args.get("file").ok_or(WRONG_WORDS)?))?;
    let book = Book::load(root, false)?;
    Ok(json!({"recovery": recovery(&book)}))
}

/// A new key for the administrator, whose old one is lost.
fn recover(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    let stick = Path::new(args.get("file").ok_or(WRONG_WORDS)?);
    let book = Book::load(root, false)?;
    let at = book.admin().ok_or("nobody is the administrator yet")?;
    let who = &book.all[at];
    let signer = book
        .recovery(at)
        .ok_or_else(|| format!("{} has no recovery key: the ledger names none", who.name))?;
    let (new, said) = fresh(keys, &book, who, args)?;
    if let Err(why) = act::recover(root, keys, stick, who, signer.key(), &new) {
        let _ = keys.withdraw(&new);
        return Err(why);
    }
    if keys.holds(&who.held) {
        keys.withdraw(&who.held)?;
    }
    told(act::shown(root, &new.key.fingerprint())?, said)
}

/// An identity for a key that its person has already.
fn add(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    let name = args.name();
    let file = Path::new(args.get("public-key").ok_or(WRONG_WORDS)?);
    let key = public(file)?;
    let fingerprint = key.fingerprint();
    let held = Held {
        key,
        keeping: OWN.into(),
    };
    let book = Book::load(root, false)?;
    // Its person tells their own account that it has the key.
    if let Some((_, known)) = book.live().find(|(_, i)| i.fingerprint == fingerprint) {
        if known.name != name || known.held.keeping != OWN {
            return Err(format!("this key is the one of {}", known.name));
        }
        keys.adopt(name, &held, file)?;
        return act::shown(root, &fingerprint);
    }
    book.free(name)?;
    let kind = args.kind(Some(Kind::Person))?;
    let model = args.model(kind)?;
    let mut new = json!({"op": "add", "name": name, "kind": kind.name(),
        "key": held.key.line(), "keeping": OWN});
    if let Some(model) = model {
        new["model"] = model.into();
    }
    let first = kind == Kind::Person && book.persons().next().is_none();
    if first {
        keys.adopt(name, &held, file)?;
        let myself = Identity {
            name: name.into(),
            kind,
            fingerprint: fingerprint.clone(),
            held,
            model: None,
            admin: true,
            vouched: Vec::new(),
            vouchers: Vec::new(),
            ts: String::new(),
            number: 0,
            retired: None,
            first: 0,
            recovered: false,
        };
        new["vouches"] = book
            .live()
            .filter(|(_, i)| i.kind == Kind::Machine && keys.holds(&i.held))
            .map(|(_, i)| i.fingerprint.clone())
            .collect::<Vec<_>>()
            .into();
        if let Err(why) = act::say_as(root, keys, &myself, new) {
            let _ = keys.withdraw(&myself.held);
            return Err(why);
        }
    } else {
        act::say(root, keys, None, new)?;
    }
    let mut doc = act::shown(root, &fingerprint)?;
    if first {
        doc["recovery"] = recovery(&Book::load(root, false)?);
    }
    Ok(doc)
}

/// A word for an identity.
fn vouch(root: &Path, keys: &dyn Keys, name: &str) -> Result<Value, String> {
    let book = Book::load(root, false)?;
    let at = book.named(name).ok_or_else(|| nobody(name))?;
    let fingerprint = book.all[at].fingerprint.clone();
    act::vouch(root, keys, &fingerprint, None)?;
    act::shown(root, &fingerprint)
}

/// A key that signs nothing more.
fn retire(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    let name = args.name();
    let book = Book::load(root, false)?;
    let at = book.named(name).ok_or_else(|| nobody(name))?;
    let of = &book.all[at];
    let mut fields = json!({"op": "retire", "of": of.fingerprint, "name": name,
        "kind": of.kind.name()});
    if let Some(reason) = args.get("reason") {
        fields["reason"] = crate::secrets::blank(reason).into();
    }
    match act::mine(&book, keys, Kind::Person, None) {
        Some(_) => act::say(root, keys, None, fields)?,
        None if keys.holds(&of.held) => act::say_as(root, keys, of, fields)?,
        None => return Err("this account has no key that can retire it".into()),
    }
    keys.withdraw(&of.held)?;
    act::shown(root, &of.fingerprint)
}

/// A new key for an identity, named by the old one.
fn rotate(root: &Path, keys: &dyn Keys, args: &Args) -> Result<Value, String> {
    let name = args.name();
    let book = Book::load(root, false)?;
    let at = book.named(name).ok_or_else(|| nobody(name))?;
    let old = &book.all[at];
    if !keys.holds(&old.held) {
        return Err(format!("this account does not have the key of {name}"));
    }
    let mut fields = json!({"op": "rotate", "of": old.fingerprint, "name": name,
        "kind": old.kind.name()});
    if args.get("model").is_some() {
        fields["model"] = args.model(old.kind)?.into();
    }
    // Before there are two keys of a machine: nobody knows the new one.
    let machine = act::working_machine(root, keys);
    let (new, said) = fresh(keys, &book, old, args)?;
    fields["key"] = new.key.line().into();
    fields["keeping"] = new.keeping.as_str().into();
    if let Err(why) = act::say_on(root, keys, old, fields, machine.as_ref()) {
        let _ = keys.withdraw(&new);
        return Err(why);
    }
    keys.withdraw(&old.held)?;
    told(act::shown(root, &new.key.fingerprint())?, said)
}

/// Whether signatures are asked for on everything.
fn require(root: &Path, keys: &dyn Keys, name: &str) -> Result<Value, String> {
    let on = match name {
        "on" => true,
        "off" => false,
        _ => return Err(WRONG_WORDS.into()),
    };
    act::say(root, keys, None, json!({"op": "require", "on": on}))?;
    Ok(json!({"require": on}))
}

/// Another key for `who`: their own where they name one, else a new one. And
/// what they have to know about it.
fn fresh(
    keys: &dyn Keys,
    book: &Book,
    who: &Identity,
    args: &Args,
) -> Result<(Held, Vec<String>), String> {
    if let Some(file) = args.get("public-key").map(Path::new) {
        let held = Held {
            key: public(file)?,
            keeping: OWN.into(),
        };
        // Never overwrite an existing key's notes or withdraw it on rollback.
        if book.known(&held.key.fingerprint()) || keys.holds(&held) {
            return Err("the new key is already in use".into());
        }
        keys.adopt(&who.name, &held, file)?;
        return Ok((held, Vec::new()));
    }
    let mut first = Map::new();
    first.insert("kind".into(), who.kind.name().into());
    first.insert("name".into(), who.name.as_str().into());
    let new = New {
        who: &who.name,
        asks: who.kind == Kind::Person,
        passphrase: args.passphrase(),
        keep: act::keep(who.kind, args.passphrase(), args.get("keep"))?,
    };
    let Made { first, said } = keys.make(&new, first)?;
    let get = |key: &str| first[key].as_str().unwrap_or_default();
    let held = Held {
        key: Public::parse(get("key"))?,
        keeping: get("keeping").into(),
    };
    Ok((held, said))
}

/// `doc` with what the person has to know.
fn told(mut doc: Value, said: Vec<String>) -> Result<Value, String> {
    if !said.is_empty() {
        doc["said"] = said.into();
    }
    Ok(doc)
}

/// `aeon doctor`: what this computer has for keys, and which of them have to
/// be moved. It makes nothing.
pub fn doctor(json: bool) -> Result<String, String> {
    let root = crate::store::default_root();
    look(&root, &*system(&root), json)
}

pub(super) fn look(root: &Path, keys: &dyn Keys, json: bool) -> Result<String, String> {
    // The keys are there without it.
    let chip = keys.chip().unwrap_or_else(crate::sign::chip::silent);
    // Better one too many than none where the ledger can't be read.
    let ending = match Book::load(root, false) {
        Ok(book) => ending(&book, keys),
        Err(_) => keys.ending(),
    };
    Ok(match json {
        true => {
            let ending = ending.iter().map(|(name, key)| {
                json!({"name": name, "fingerprint": key.fingerprint(),
                    "move_before": keys::PROMPT_ENDS})
            });
            crate::canonical::text(&json!({"chip": chip, "move": ending.collect::<Vec<_>>()}))
        }
        false => {
            let ending = ending.iter().map(|(name, key)| {
                let name = name.replace(char::is_control, " ");
                format!(
                    "\nmove the key of {name}, {}, {}",
                    key.fingerprint(),
                    in_time(&name)
                )
            });
            crate::sign::chip::describe(&chip) + &ending.collect::<String>()
        }
    })
}

/// The keys that have to be moved, of those that still sign.
pub(crate) fn ending(book: &Book, keys: &dyn Keys) -> Vec<(String, Public)> {
    let mut all = keys.ending();
    all.retain(|(_, key)| book.live().any(|(_, i)| i.held.key == *key));
    all
}

/// By when and why a key of `name` that needs the prompt of Windows has to be
/// moved ([`keys::PROMPT_ENDS`]), and how.
pub(crate) fn in_time(name: &str) -> String {
    format!(
        "before April 2027: Windows removes the prompt that it needs, and nobody can open it \
         after that. aeon identity rotate \"{name}\" makes the new one in the chip where one \
         works, else with a passphrase"
    )
}

/// The recovery key of the administrator, when they have one.
fn recovery(book: &Book) -> Value {
    let at = book.admin();
    let found = at.and_then(|at| Some((&book.all[at].name, book.recovery(at)?)));
    found.map_or(
        Value::Null,
        |(name, r)| json!({"name": name, "fingerprint": r.fingerprint(), "number": r.number}),
    )
}

/// The one line about the recovery key.
fn recovery_line(doc: &Value) -> String {
    match doc["fingerprint"].as_str() {
        Some(key) => format!(
            "recovery key of {}: {key}, number {}",
            doc["name"].as_str().unwrap_or_default(),
            doc["number"]
        ),
        None => "no recovery key: if the administrator's key is lost, nobody can take its place. \
                 aeon identity recovery --file FILE makes one"
            .into(),
    }
}

fn nobody(name: &str) -> String {
    format!("{name} has no identity here: aeon identity list shows them")
}

/// Whether this program was started inside a run of Aeon. The run says so in
/// a variable; the processes say it too when a worker takes that away.
pub(crate) fn worker(root: &Path) -> bool {
    std::env::var("AEON_FEEDBACK_AGENT").is_ok_and(|agent| !agent.is_empty())
        || crate::run::control::inside(root)
}

pub(crate) fn public(file: &Path) -> Result<Public, String> {
    let text =
        crate::bounded::read_text(file, 1 << 16).map_err(|e| format!("{}: {e}", file.display()))?;
    Public::parse(&text)
}

fn line(i: &Value) -> String {
    let get = |key: &str| i[key].as_str().unwrap_or_default();
    let role = match i["admin"] == true {
        true => "person, administrator".to_owned(),
        false => match i["model"].as_str() {
            Some(model) => format!("{}, model {model}", get("kind")),
            None => get("kind").to_owned(),
        },
    };
    let vouched: Vec<_> = i["vouched_by"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let trust = match (i["admin"] == true, vouched.is_empty()) {
        (true, _) => "set up this Aeon".to_owned(),
        (_, true) => "nobody vouched for it".to_owned(),
        _ => format!("vouched for by {}", vouched.join(", ")),
    };
    let retired = match &i["retired"] {
        Value::Null => "; active".into(),
        r => format!(
            "; retired at number {}: {}",
            r["number"],
            r["reason"].as_str().unwrap_or_default()
        ),
    };
    let again = if i["recovered"] == true {
        format!(
            "; got this key with the recovery key, number {}",
            i["number"]
        )
    } else {
        String::new()
    };
    let label = i["label"].as_str();
    let label = label.map(|l| format!(" as \"{l}\"")).unwrap_or_default();
    let said: String = i["said"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|line| Some(format!("\n  {}", line.as_str()?)))
        .collect();
    let ends = match i["move_before"].is_string() {
        true => format!("\n  move this key {}", in_time(get("name"))),
        false => String::new(),
    };
    let here = if i["here"] == true {
        ", in this account"
    } else {
        ""
    };
    let host = i["host"].as_str().map(|h| format!(", of the host {h}"));
    let host = host.unwrap_or_default();
    format!(
        "{}  ({role})\n  {}  {}, {}{label}{here}{host}\n  {trust}{again}{retired}{ends}{said}",
        get("name"),
        get("fingerprint"),
        get("method"),
        keys::kept(get("keeping")),
    )
    .replace(|c: char| c.is_control() && c != '\n', " ")
}

fn say(action: &str, doc: &Value) -> String {
    if action == "require" {
        return match doc["require"] == true {
            true => "from now on a run counts only with a signed task and a signed result",
            false => "runs count without signatures again",
        }
        .into();
    }
    if action == "recovery" {
        return format!(
            "{}\nKeep its file away from this computer. It opens only with its passphrase.",
            recovery_line(&doc["recovery"])
        );
    }
    let Some(all) = doc["identities"].as_array() else {
        return match doc.get("recovery") {
            Some(recovery) => format!("{}\n{}", line(doc), recovery_line(recovery)),
            None => line(doc),
        };
    };
    let mut out: Vec<_> = all.iter().map(line).collect();
    if out.is_empty() {
        out.push("nobody has an identity yet: the first decision of a person makes theirs".into());
    }
    if all.iter().any(|i| i["admin"] == true) {
        out.push(recovery_line(&doc["recovery"]));
    }
    for r in doc["refused"].as_array().into_iter().flatten() {
        out.push(format!(
            "refused: number {}: {}",
            r["number"],
            r["why"].as_str().unwrap_or_default()
        ));
    }
    if doc["require"] == true {
        out.push("signatures are asked for on everything".into());
    }
    out.join("\n")
}
