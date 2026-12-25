// SPDX-License-Identifier: BSD-3-Clause
//! `aeon identity lookup FINGERPRINT --online`: the addresses that are set
//! are asked for the key. No answer is believed. Aeon computes the
//! fingerprint of each key that came and drops those that do not have it;
//! the name beside the one that fits is what somebody wrote there.

use super::fetch::Net;
use super::keyring::{self, Key};
use super::lookup::Asked;
use super::source::{Form, Source};
use super::{pgp, source};
use serde_json::{Value, json};
use std::path::Path;

/// What one address had.
#[derive(Default)]
struct Told {
    hit: Option<Hit>,
    /// Keys with another fingerprint, which are dropped.
    others: usize,
    /// The main key that came because this one is its subkey, as it says.
    subkey_of: Option<String>,
    /// Lines without any key.
    unread: usize,
}

struct Hit {
    /// Or the kind of a key that Aeon can't use, and why.
    key: Result<Key, (String, String)>,
    name: Option<String>,
    line: Option<usize>,
}

/// What came of asking all of them.
pub(super) struct Asking {
    pub doc: Value,
    /// The key, and the first address that had it.
    pub found: Option<(Key, Source)>,
}

/// The addresses that fit the fingerprint, and the others, each with why.
type Chosen = (Vec<Source>, Vec<(Source, &'static str)>);

fn choose(root: &Path, asked: &Asked, only: Option<&str>) -> Result<Chosen, String> {
    let mut all = source::load(root)?;
    if let Some(name) = only {
        all.retain(|s| s.is(name));
        if all.is_empty() {
            return Err(source::unknown(name));
        }
    }
    if all.is_empty() {
        return Err(
            "no address is set, so nobody was asked: aeon identity source add NAME URL".into(),
        );
    }
    let form = asked.form();
    let why = match form {
        Form::Ssh => "a PGP server knows no key by an SSH fingerprint",
        Form::Pgp => "a list of SSH keys has no key with a PGP fingerprint",
    };
    let (fit, not): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| s.kind == form);
    let not: Vec<_> = not.into_iter().map(|s| (s, why)).collect();
    if fit.is_empty() {
        let names: Vec<_> = not.iter().map(|(s, _)| s.name.as_str()).collect();
        return Err(format!("nobody was asked, not {}: {why}", names.join(", ")));
    }
    Ok((fit, not))
}

/// What the person reads before the first request.
fn plan((fit, not): &Chosen, print: &str) -> String {
    let mut out = vec!["asking over the network:".to_owned()];
    for s in fit {
        let learns = match s.kind {
            Form::Ssh => "the whole list, so it does not learn which key you look for",
            Form::Pgp => "it learns the fingerprint",
        };
        out.push(format!("  {}: {} ({learns})", s.name, s.request(print)));
    }
    out.extend(not.iter().map(|(s, why)| not_asked(&s.name, why)));
    out.join("\n")
}

fn not_asked(name: &str, why: &str) -> String {
    format!("  {name} is not asked: {why}")
}

/// Ask the address `s` for the key with the fingerprint `print`.
fn ask(net: &dyn Net, s: &Source, print: &str) -> Result<Told, String> {
    let page = net.get(&s.request(print))?;
    let mut told = Told::default();
    match (s.kind, page) {
        // A server that has no such key says it so. A list is just not there.
        (Form::Pgp, None) => {}
        (Form::Ssh, None) => return Err("there is no page at its address".into()),
        (Form::Ssh, Some(page)) => {
            let (entries, skipped) = keyring::read(&String::from_utf8_lossy(&page))
                .map_err(|_| "it sent a private key: nothing of it was kept")?;
            for e in entries {
                let line = Some(e.line);
                told.take(e.fingerprint == print, Ok(e.key), e.name, line);
            }
            for s in skipped {
                match s.other {
                    Some(key) => {
                        let fits = key.fingerprint == print;
                        told.take(fits, Err((key.kind, s.why)), key.name, Some(s.line));
                    }
                    None => told.unread += 1,
                }
            }
            if told.hit.is_none() && told.others == 0 && told.unread > 0 {
                return Err("there is no public key in its answer".into());
            }
        }
        (Form::Pgp, Some(page)) => {
            let all = pgp::read(&String::from_utf8_lossy(&page))?;
            for mut key in all.keys {
                let main = key.fingerprint();
                if std::mem::take(&mut key.subkeys).contains(&print.to_owned()) {
                    told.subkey_of = Some(main.clone());
                }
                told.take(main == print, Ok(Key::Pgp(key)), None, None);
            }
            if told.hit.is_none() && told.subkey_of.is_none() && all.unread > 0 {
                return Err("it sent a PGP key that Aeon can't read".into());
            }
        }
    }
    Ok(told)
}

impl Told {
    /// Take a key that came, the first that `fits`.
    fn take(
        &mut self,
        fits: bool,
        key: Result<Key, (String, String)>,
        name: Option<String>,
        line: Option<usize>,
    ) {
        if !fits {
            self.others += 1;
        } else if self.hit.is_none() {
            self.hit = Some(Hit { key, name, line });
        }
    }
}

/// Ask all that fit, or the one called `only`, after the person was told.
pub(super) fn execute(
    root: &Path,
    net: &dyn Net,
    asked: &Asked,
    only: Option<&str>,
) -> Result<Asking, String> {
    let print = asked.whole()?;
    let chosen = choose(root, asked, only)?;
    net.tell(&plan(&chosen, &print));
    let mut found = None;
    let mut answers = Vec::new();
    for s in chosen.0 {
        let told = ask(net, &s, &print);
        let (state, why) = match &told {
            Ok(Told { hit: Some(_), .. }) => ("found", None),
            Ok(_) => ("not found", None),
            Err(why) => ("failed", Some(why.clone())),
        };
        let told = told.unwrap_or_default();
        answers.push(
            json!({"source": s.name, "kind": s.kind.name(), "url": s.url,
            "state": state, "why": why, "others": told.others, "unread": told.unread,
            "subkey_of": told.subkey_of,
            "key": told.hit.as_ref().map(|hit| shown(hit, &print))}),
        );
        if let (None, Some(Ok(key))) = (&found, told.hit.map(|hit| hit.key)) {
            found = Some((key, s));
        }
    }
    let not = chosen.1.iter();
    let not: Vec<_> = not
        .map(|(s, why)| json!({"source": s.name, "why": why}))
        .collect();
    let doc = json!({"answers": answers, "not_asked": not});
    Ok(Asking { doc, found })
}

fn shown(hit: &Hit, print: &str) -> Value {
    let method = match &hit.key {
        Ok(key) => key.describe(),
        Err((kind, _)) => kind.clone(),
    };
    let mut doc = json!({"fingerprint": print, "method": method,
        "name": hit.name, "line": hit.line, "checked": false});
    match &hit.key {
        Err((_, why)) => doc["unusable"] = why.as_str().into(),
        Ok(Key::Ssh(key)) => doc["public_key"] = key.line().into(),
        Ok(Key::Pgp(key)) => {
            doc["user_ids"] = key.ids.as_slice().into();
            doc["more_user_ids"] = key.more.into();
        }
    }
    doc
}

/// Whether an address had the key, or None: one of them could not say.
pub(super) fn found(doc: &Value) -> Option<bool> {
    let is = |state: &str| {
        let mut all = doc["answers"].as_array().into_iter().flatten();
        all.any(|a| a["state"] == state)
    };
    match (is("found"), is("failed")) {
        (true, _) => Some(true),
        (_, false) => Some(false),
        _ => None,
    }
}

/// The answers in plain words, a line each.
pub(super) fn say(doc: &Value) -> Vec<String> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut out = Vec::new();
    for a in list(&doc["answers"]) {
        let (source, key) = (text(&a["source"]), &a["key"]);
        let others = a["others"].as_u64().unwrap_or(0);
        match a["state"].as_str() {
            Some("found") => {
                let print = text(&key["fingerprint"]);
                let name = match a["kind"] == "pgp" {
                    true => "a PGP key".into(),
                    false => key["name"].as_str().unwrap_or("without a name").to_owned(),
                };
                out.push(format!("{name}, found at {source}, not checked · {print}"));
                let method = text(&key["method"]);
                match key["line"].as_u64() {
                    Some(line) => {
                        out.push(format!("  {method}, line {line} of {}", text(&a["url"])))
                    }
                    None => out.push(format!("  {method}; no signature in it was checked")),
                }
                let unusable = key["unusable"].as_str();
                out.extend(unusable.map(|why| format!("  Aeon can't use it: {why}")));
                let ids = list(&key["user_ids"]);
                if !ids.is_empty() {
                    out.push("  its user IDs, which anyone may have written:".into());
                    out.extend(ids.iter().map(|id| format!("    {}", text(id))));
                } else if a["kind"] == "pgp" {
                    out.push("  it came without a user ID".into());
                }
                if let Some(more @ 1..) = key["more_user_ids"].as_u64() {
                    out.push(format!("    and {more} more"));
                }
            }
            Some("failed") => out.push(format!("{source} gave no answer: {}", text(&a["why"]))),
            _ if a["subkey_of"].is_string() => out.push(format!(
                "{source} sent the key {}, which says that this is a subkey of it. Aeon looks up \
                 main keys only: ask for that one",
                text(&a["subkey_of"])
            )),
            _ if a["kind"] == "pgp" && others > 0 => out.push(format!(
                "{source} sent another key than the one asked for, which was dropped"
            )),
            _ if a["kind"] == "pgp" => out.push(format!("{source} has no such key")),
            _ => out.push(format!("{source} has no such key among its {others}")),
        }
        match a["unread"].as_u64() {
            None | Some(0) => {}
            Some(1) => out.push(format!("  1 line of {source} has no key in it")),
            Some(n) => out.push(format!("  {n} lines of {source} have no key in them")),
        }
    }
    for s in list(&doc["not_asked"]) {
        out.push(
            not_asked(&text(&s["source"]), &text(&s["why"]))
                .trim_start()
                .to_owned(),
        );
    }
    if found(doc) == Some(true) {
        out.push("What was found is a name for a fingerprint and grants nothing here".into());
    }
    if let Some(why) = doc["not_saved"].as_str() {
        out.push(format!("nothing was saved: {why}"));
    }
    if let Some(name) = doc["saved"]["name"].as_str() {
        out.push(format!(
            "saved as {name} in the keyring {}",
            text(&doc["saved"]["keyring"])
        ));
    }
    out
}
