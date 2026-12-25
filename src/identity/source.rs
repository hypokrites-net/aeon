// SPDX-License-Identifier: BSD-3-Clause
//! `aeon identity source`: the addresses where `aeon identity lookup
//! --online` may look for a key. There is none until somebody sets one, and
//! setting one asks nobody. They stay on this computer, in [`FILE`], and are
//! no records: an address can have the name of an account in it.

use super::who::plain;
use crate::WRONG_WORDS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// Which addresses there are, in the state dir.
const FILE: &str = "key-sources.json";
/// A larger file is no list of addresses.
const LARGEST: u64 = 1 << 20;
/// A longer address is a mistake.
const LONGEST: usize = 300;
const HTTPS: &str = "https://";

/// What is at an address, and so how it is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Form {
    /// A page of public keys for SSH. It is fetched whole.
    Ssh,
    /// A key server for PGP keys (HKP), which is asked for one.
    Pgp,
}

impl Form {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Pgp => "pgp",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        [Self::Ssh, Self::Pgp]
            .into_iter()
            .find(|f| f.name() == name)
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Ssh => "SSH list",
            Self::Pgp => "PGP server",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Source {
    pub name: String,
    pub kind: Form,
    pub url: String,
    ts: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    sources: Vec<Source>,
}

/// The part of `url` behind its server. An error says what is wrong with it,
/// and nothing of what stands in it: that may be a password.
fn path(url: &str) -> Result<&str, &'static str> {
    let rest = url
        .strip_prefix(HTTPS)
        .ok_or("an address begins with https://, as no other is safe on its way")?;
    if rest.contains('@') {
        return Err("an address has no user and no password in it");
    }
    if rest.contains(['?', '#']) {
        return Err("an address has no ? and no # in it");
    }
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~+/:".contains(&b);
    if !rest.bytes().all(plain) || url.len() > LONGEST {
        return Err("an address has up to 300 letters without accents, digits and - . _ ~ + / :");
    }
    let (server, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (host, port) = match server.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (server, None),
    };
    let digits = |port: &str| port.bytes().all(|b| b.is_ascii_digit());
    if port.is_some_and(|p| !digits(p) || !matches!(p.parse::<u16>(), Ok(1..)))
        || path.contains(':')
    {
        return Err("a : in an address stands only before the number of a port");
    }
    let label = |l: &str| {
        let plain = l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        plain && (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-')
    };
    let last = host.rsplit('.').next().unwrap_or_default();
    // A number, however it is written, ends in a part that begins with a digit.
    let named = host.contains('.')
        && host.split('.').all(label)
        && last.starts_with(|c: char| c.is_ascii_alphabetic())
        && !last.eq_ignore_ascii_case("localhost");
    match named {
        true => Ok(path),
        false => Err(
            "an address names its server as in keys.example.org: no number and not this computer",
        ),
    }
}

impl Source {
    fn new(name: &str, url: &str, kind: Option<Form>) -> Result<Self, String> {
        let root = ["", "/"].contains(&path(url)?);
        // A server without more is no page of keys.
        let kind = kind.unwrap_or(if root { Form::Pgp } else { Form::Ssh });
        let url = match kind {
            Form::Pgp => url.trim_end_matches('/'),
            Form::Ssh => url,
        };
        let new = Self {
            name: name.to_owned(),
            kind,
            url: url.to_owned(),
            ts: crate::clock::stamp(),
        };
        new.check()?;
        Ok(new)
    }

    /// Whether it may be asked. The file could have been changed by hand.
    fn check(&self) -> Result<(), String> {
        super::cli::good_name(&self.name)?;
        match (self.kind, path(&self.url)?) {
            (Form::Pgp, "") | (Form::Ssh, _) => Ok(()),
            (Form::Pgp, _) => Err("a PGP server is given without a path, as in \
                 https://keys.example.org: Aeon adds the one that all of them have"
                .into()),
        }
    }

    /// What is asked for to find `fingerprint`.
    pub fn request(&self, fingerprint: &str) -> String {
        match self.kind {
            Form::Ssh => self.url.clone(),
            Form::Pgp => format!(
                "{}/pks/lookup?op=get&options=mr&search=0x{fingerprint}",
                self.url
            ),
        }
    }

    pub fn is(&self, name: &str) -> bool {
        self.name.to_lowercase() == name.to_lowercase()
    }

    fn json(&self) -> Value {
        json!({"name": self.name, "kind": self.kind.name(), "url": self.url,
            "ts": plain(&self.ts)})
    }
}

/// The addresses that are set.
pub(super) fn load(root: &Path) -> Result<Vec<Source>, String> {
    let text = match crate::bounded::read_text(&root.join(FILE), LARGEST) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{FILE}: {e}")),
    };
    let wrong = |e: serde_json::Error| format!("{FILE}: {}", plain(&e.to_string()));
    let kept: Kept = serde_json::from_str(&text).map_err(wrong)?;
    for source in &kept.sources {
        let wrong = |why| format!("{FILE}: {}: {why}", plain(&source.name));
        source.check().map_err(wrong)?;
    }
    Ok(kept.sources)
}

/// Change the list, one program at a time.
fn change(
    root: &Path,
    new: impl FnOnce(&mut Vec<Source>) -> Result<(), String>,
) -> Result<(), String> {
    let path = root.join(FILE);
    let _held = crate::files::change(&path).map_err(|e| e.to_string())?;
    let mut sources = load(root)?;
    new(&mut sources)?;
    let text = crate::canonical::to_string(&Kept { sources }).map_err(|e| e.to_string())? + "\n";
    crate::files::replace(&path, text.as_bytes()).map_err(|e| e.to_string())
}

/// `aeon identity source WORDS`.
pub(super) fn execute(root: &Path, words: &[String]) -> Result<Value, String> {
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let form = |name| Form::parse(name).map(Some).ok_or(WRONG_WORDS);
    let (name, url, kind) = match words[..] {
        ["list"] => {
            let all = load(root)?;
            return Ok(json!({"sources": all.iter().map(Source::json).collect::<Vec<_>>()}));
        }
        ["remove", name] => {
            change(root, |all| {
                let at = all.iter().position(|s| s.is(name));
                all.remove(at.ok_or_else(|| unknown(name))?);
                Ok(())
            })?;
            return Ok(json!({"removed": name}));
        }
        ["add", "--kind", kind, name, url]
        | ["add", name, "--kind", kind, url]
        | ["add", name, url, "--kind", kind] => (name, url, form(kind)?),
        ["add", name, url] => (name, url, None),
        _ => return Err(WRONG_WORDS.into()),
    };
    let new = Source::new(name, url, kind)?;
    change(root, |all| {
        if let Some(old) = all.iter().find(|s| s.is(name)) {
            return Err(format!(
                "{} is there already: {}. Remove it first, or take another name",
                old.name, old.url
            ));
        }
        all.push(new.clone());
        Ok(())
    })?;
    Ok(json!({"added": new.json()}))
}

pub(super) fn unknown(name: &str) -> String {
    format!(
        "no address is set as {}: aeon identity source list shows them",
        plain(name)
    )
}

/// What a command of [`execute`] did, in plain words.
pub(super) fn say(doc: &Value) -> String {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let one = |s: &Value| {
        let kind = Form::parse(&text(&s["kind"])).map_or("", Form::describe);
        format!("{}  {kind}  {}", text(&s["name"]), text(&s["url"]))
    };
    if let Some(name) = doc["removed"].as_str() {
        return format!("{} is removed", plain(name));
    }
    if let Some(new) = doc.get("added") {
        return format!(
            "added {}\nIt is asked only by aeon identity lookup FINGERPRINT --online",
            one(new)
        );
    }
    let all = doc["sources"].as_array().map_or(&[][..], Vec::as_slice);
    match all.is_empty() {
        true => "no address is set: aeon identity source add NAME URL".into(),
        false => all.iter().map(one).collect::<Vec<_>>().join("\n"),
    }
}
