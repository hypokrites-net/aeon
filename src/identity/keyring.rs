// SPDX-License-Identifier: BSD-3-Clause
//! Files of public keys that the user attached, to look up whose a
//! fingerprint is: SSH's `allowed_signers`, or public key lines as in
//! `authorized_keys`. A key in one is a name for a fingerprint and nothing
//! more. It signs nothing that counts, decides nothing and vouches for
//! nobody; [`Book`](super::Book) never sees it.
//!
//! One such file is Aeon's own ([`OWN_FILE`]): the keys that were found online
//! and saved. It may have PGP keys, too, each on a line as those for SSH.
//!
//! The paths stay on this computer, in [`FILE`]. The ledger's records of the
//! kind [`EVENT`] have the name and the SHA-256, and no path.

use super::who::{plain, plain_cut, plain_name};
use super::{Signer, pgp};
use crate::WRONG_WORDS;
use crate::sign::{self, Public, Purpose, Wire};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The event kind of attaching and detaching one.
pub const EVENT: &str = "keyring";
/// Which files are attached, in the state dir.
const FILE: &str = "keyrings.json";
/// A larger file is no list of keys.
const LARGEST: u64 = 1 << 20;
/// Characters of what stands behind a key.
const NOTE: usize = 200;
/// What stands in the files of private keys: of SSH and PEM, PuTTY and age.
const PRIVATE: [&str; 3] = ["PRIVATE KEY", "Private-Lines:", "AGE-SECRET-KEY-"];
/// The keyring of the keys that were found online: its name, and its file in
/// the state dir.
const OWN: &str = "found";
const OWN_FILE: &str = "found-keys";
const OWN_HEAD: &str = "# Public keys that aeon identity lookup --online --save found. Nobody \
                        checked whose they are.\n";

/// One attached file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Ring {
    name: String,
    /// A file in the state dir has only its name here.
    path: PathBuf,
    /// Of the file as it was when it was attached.
    sha256: String,
    ts: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    keyrings: Vec<Ring>,
}

/// A key, which is only looked up here.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Key {
    Ssh(Public),
    Pgp(pgp::Key),
}

impl Key {
    pub fn fingerprint(&self) -> String {
        match self {
            Self::Ssh(key) => key.fingerprint(),
            Self::Pgp(key) => key.fingerprint(),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Ssh(key) => key.describe(),
            Self::Pgp(key) => key.describe(),
        }
    }

    /// Its two words in a line of a file.
    fn line(&self) -> String {
        match self {
            Self::Ssh(key) => key.line(),
            Self::Pgp(key) => format!("{} {}", pgp::WORD, key.data()),
        }
    }
}

/// A key in a file.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub line: usize,
    /// The principals or the comment, as the file has them.
    pub name: Option<String>,
    /// What SSH would do with the key. Here it only shows.
    pub options: Option<String>,
    /// What stands behind the key, where that is not its name.
    pub note: Option<String>,
    pub key: Key,
    pub fingerprint: String,
}

/// A line that holds no key Aeon can use.
#[derive(Clone, Debug)]
pub(super) struct Skipped {
    pub line: usize,
    pub why: String,
    pub other: Option<Other>,
}

/// A key for SSH that Aeon can't use, for example one of a kind it does not
/// know. The fingerprint needs no more than its bytes.
#[derive(Clone, Debug)]
pub(super) struct Other {
    pub name: Option<String>,
    pub kind: String,
    pub fingerprint: String,
}

/// What stands in a line with a key.
struct Row<'a> {
    kind: &'a str,
    data: &'a str,
    name: Option<String>,
    options: Option<String>,
    note: Option<String>,
}

/// An attached file as it is now.
#[derive(Clone, Debug)]
pub(super) struct Loaded {
    ring: Ring,
    path: PathBuf,
    pub entries: Vec<Entry>,
    skipped: Vec<Skipped>,
    /// It is not the file that was attached, or can't be read: how so.
    pub notice: Option<String>,
}

/// All attached files.
#[derive(Clone, Debug, Default)]
pub(crate) struct Keyrings(Vec<Loaded>);

/// The words of a line; a quoted part may hold spaces and stays in its word.
fn words(line: &str) -> Vec<&str> {
    let (mut out, mut from) = (Vec::new(), None);
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in line.char_indices() {
        if c.is_whitespace() && !quoted {
            out.extend(from.take().map(|from| &line[from..at]));
            continue;
        }
        from.get_or_insert(at);
        if c == '"' && !escaped {
            quoted = !quoted;
        }
        escaped = c == '\\' && !escaped;
    }
    out.extend(from.map(|from| &line[from..]));
    out
}

/// Whether the word before a key is a list of options, as `authorized_keys`
/// has there, and not the principals of `allowed_signers`.
fn is_options(word: &str) -> bool {
    const FLAGS: [&str; 14] = [
        "cert-authority",
        "restrict",
        "pty",
        "no-pty",
        "user-rc",
        "no-user-rc",
        "agent-forwarding",
        "no-agent-forwarding",
        "port-forwarding",
        "no-port-forwarding",
        "x11-forwarding",
        "no-x11-forwarding",
        "verify-required",
        "no-touch-required",
    ];
    let first = word.split(',').next().unwrap_or_default();
    let flag = first.to_ascii_lowercase();
    FLAGS.contains(&flag.as_str()) || first.contains("=\"")
}

/// The parts of one line, or why it has no key. What stands in the line is
/// never a part of the reason.
fn row(line: &str) -> Result<Row<'_>, String> {
    let words = words(line);
    let kind = |w: &&str| {
        let ssh = ["ssh-", "ecdsa-", "sk-"]
            .iter()
            .any(|kind| w.starts_with(kind));
        ssh || *w == pgp::WORD
    };
    let at = words.iter().take(3).position(kind);
    let at = at.ok_or("it has no key of a kind that SSH has")?;
    let data = words.get(at + 1).ok_or("the public key is damaged")?;
    let comment = words[at + 2..].join(" ");
    let (name, options, note) = match words[..at] {
        [principals, options] => (principals, Some(options), comment.as_str()),
        [options] if is_options(options) => (comment.as_str(), Some(options), ""),
        [principals] => (principals, None, comment.as_str()),
        _ => (comment.as_str(), None, ""),
    };
    let name = plain_name(name.trim_matches('"'));
    Ok(Row {
        kind: words[at],
        data,
        name: (!name.is_empty()).then_some(name),
        options: options.map(plain),
        note: (!note.is_empty()).then(|| plain_cut(note, NOTE)),
    })
}

impl Row<'_> {
    fn key(&self) -> Result<Key, String> {
        match self.kind {
            pgp::WORD => pgp::Key::parse(self.data).map(Key::Pgp),
            kind => Public::parse(&format!("{kind} {}", self.data)).map(Key::Ssh),
        }
    }

    /// When Aeon can't use the key: which one it is.
    fn other(self) -> Option<Other> {
        let blob = sign::base64(self.data)?;
        let whole = Wire(&blob).text() == Some(self.kind);
        whole.then(|| Other {
            name: self.name,
            kind: plain_name(self.kind),
            fingerprint: sign::fingerprint(&blob),
        })
    }
}

/// The keys of a file, and the lines without one. Of a file that holds a
/// private key nothing is taken.
pub(super) fn read(text: &str) -> Result<(Vec<Entry>, Vec<Skipped>), String> {
    if PRIVATE.iter().any(|mark| text.contains(mark)) {
        return Err(
            "it holds a private key: attach only public keys. Nothing of it was kept".into(),
        );
    }
    let (mut entries, mut skipped) = (Vec::new(), Vec::new());
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let row = row(line);
        let line = i + 1;
        let (why, other) = match row.map(|row| (row.key(), row)) {
            Ok((Ok(key), row)) => {
                entries.push(Entry {
                    line,
                    name: row.name,
                    options: row.options,
                    note: row.note,
                    fingerprint: key.fingerprint(),
                    key,
                });
                continue;
            }
            Ok((Err(why), row)) => (why, row.other()),
            Err(why) => (why, None),
        };
        skipped.push(Skipped { line, why, other });
    }
    Ok((entries, skipped))
}

fn kept(root: &Path) -> Result<Kept, String> {
    match crate::bounded::read_text(&root.join(FILE), LARGEST) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Kept::default()),
        Err(e) => Err(format!("{FILE}: {e}")),
    }
}

fn save(root: &Path, all: &Kept) -> Result<(), String> {
    let text = crate::canonical::to_string(all).map_err(|e| e.to_string())? + "\n";
    crate::files::replace(&root.join(FILE), text.as_bytes()).map_err(|e| e.to_string())
}

impl Ring {
    /// Whether it is another file than the one that was attached: how so.
    fn changed(&self, text: &str) -> Option<String> {
        let ts = plain(&self.ts);
        let other = crate::chain::sha256(text.as_bytes()) != self.sha256;
        other.then(|| format!("the file has changed since it was attached on {ts}"))
    }
}

impl Loaded {
    /// A file that only the settings name. Nothing says what it held before.
    fn named(root: &Path, path: PathBuf) -> Self {
        let name = path.file_name().map(|s| s.to_string_lossy());
        let text = crate::bounded::read_text(&path, LARGEST);
        let ring = Ring {
            name: plain(&name.unwrap_or_default()),
            sha256: text.map_or(String::new(), |t| crate::chain::sha256(t.as_bytes())),
            ts: String::new(),
            path,
        };
        Self::of(root, ring)
    }

    fn of(root: &Path, ring: Ring) -> Self {
        let mut out = Self {
            entries: Vec::new(),
            skipped: Vec::new(),
            notice: None,
            // One with a whole path stays as it is.
            path: root.join(&ring.path),
            ring,
        };
        let text = match crate::bounded::read_text(&out.path, LARGEST) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                out.notice = Some("the file is gone".into());
                return out;
            }
            Err(e) => {
                out.notice = Some(format!("the file can't be read: {}", e.kind()));
                return out;
            }
        };
        out.notice = out.ring.changed(&text);
        match read(&text) {
            Ok((entries, skipped)) => (out.entries, out.skipped) = (entries, skipped),
            Err(why) => out.notice = Some(why),
        }
        out
    }

    pub fn name(&self) -> &str {
        &self.ring.name
    }

    fn json(&self) -> Value {
        let entry = |e: &Entry| {
            json!({"line": e.line, "name": e.name, "options": e.options, "note": e.note,
                "fingerprint": e.fingerprint, "method": e.key.describe()})
        };
        let skipped = |s: &Skipped| json!({"line": s.line, "why": s.why});
        json!({"name": self.ring.name, "path": self.path.to_string_lossy(), "sha256": self.ring.sha256,
            "ts": self.ring.ts, "notice": self.notice,
            "keys": self.entries.iter().map(entry).collect::<Vec<_>>(),
            "skipped": self.skipped.iter().map(skipped).collect::<Vec<_>>()})
    }
}

impl Keyrings {
    /// Read the attached files and those that the settings of this account
    /// name, and no other. One that can't be read has no keys and says why.
    pub fn load(root: &Path) -> Self {
        let all = kept(root).unwrap_or_default().keyrings;
        let more = crate::settings::here().paths("ledger.keyrings");
        let more = more
            .into_iter()
            .filter(|p| !all.iter().any(|r| r.path == *p));
        let more: Vec<_> = more.map(|path| Loaded::named(root, path)).collect();
        let all = all.into_iter().map(|ring| Loaded::of(root, ring));
        Self(all.chain(more).collect())
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Loaded> {
        self.0.iter()
    }

    /// The first key with this fingerprint, one with a name before others.
    /// Records are signed with no other than those for SSH.
    fn find(&self, fingerprint: &str) -> Option<(&Loaded, &Entry, &Public)> {
        let all = self
            .iter()
            .flat_map(|r| r.entries.iter().map(move |e| (r, e)));
        let mut all = all.filter_map(|(r, e)| match &e.key {
            Key::Ssh(key) if e.fingerprint == fingerprint => Some((r, e, key)),
            _ => None,
        });
        let first = all.next()?;
        match first.1.name {
            Some(_) => Some(first),
            None => all.find(|(_, e, _)| e.name.is_some()).or(Some(first)),
        }
    }

    /// Say of a key that is no identity here what a keyring calls it.
    pub fn name(&self, mut signer: Signer) -> Signer {
        if signer.name.is_none()
            && let Some((ring, entry, _)) = self.find(&signer.fingerprint)
        {
            signer.name.clone_from(&entry.name);
            signer.keyring = Some(ring.name().to_owned());
        }
        signer
    }

    /// Whether the signature of `e` fits the key a keyring has for it. None:
    /// no keyring has it.
    pub(super) fn fits(&self, e: &Value, fingerprint: &str) -> Option<Result<(), String>> {
        let (ring, _, key) = self.find(fingerprint)?;
        let (message, sig) = match (e["sig"].as_str(), e) {
            (Some(sig), Value::Object(map)) => {
                let message = sign::message(Purpose::Statement, &super::statement(map));
                (message, sig.trim())
            }
            _ => {
                let sig = e["lmsig"].as_str().unwrap_or_default();
                let sig = sig.split_once(' ').map_or("", |(_, sig)| sig);
                (sign::message(Purpose::Record, &super::placed(e)), sig)
            }
        };
        let good = sign::verify(key, &message, sig);
        Some(good.map_err(|why| format!("{why} (key from the keyring {})", ring.name())))
    }
}

/// Note it in the ledger, with the machine's signature where it has a key.
fn record(root: &Path, keys: &dyn crate::sign::Keys, event: Value) -> Result<(), String> {
    let Value::Object(mut event) = event else {
        return Err("a record is an object".into());
    };
    crate::host::stamp(root, &mut event);
    let book = super::Book::load(root, false)?;
    let machine = super::signing(&book, keys);
    crate::store::record::append_signed(root, event, machine.as_ref())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Change the list of files and say so in the ledger, both or neither.
fn change(
    root: &Path,
    keys: &dyn crate::sign::Keys,
    new: impl FnOnce(&mut Kept) -> Result<Value, String>,
) -> Result<(), String> {
    let _held = super::deciding(root).map_err(|e| e.to_string())?;
    change_held(root, keys, new)
}

/// The same for one who holds the lock already.
fn change_held(
    root: &Path,
    keys: &dyn crate::sign::Keys,
    new: impl FnOnce(&mut Kept) -> Result<Value, String>,
) -> Result<(), String> {
    let mut all = kept(root)?;
    let old = Kept {
        keyrings: all.keyrings.clone(),
    };
    let event = new(&mut all)?;
    save(root, &all)?;
    record(root, keys, event).map_err(|why| match save(root, &old) {
        Ok(()) => why,
        Err(more) => format!("{why}; {more}"),
    })
}

/// `aeon identity keyring WORDS`.
pub(super) fn execute(
    root: &Path,
    keys: &dyn crate::sign::Keys,
    words: &[String],
) -> Result<Value, String> {
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["attach", file] => attach(root, keys, file, None),
        ["attach", file, "--name", name] | ["attach", "--name", name, file] => {
            attach(root, keys, file, Some(name))
        }
        ["detach", name] => {
            change(root, keys, |all| {
                let at = all.keyrings.iter().position(|r| r.name == name);
                let at = at.ok_or_else(|| format!("no keyring {} is attached", plain(name)))?;
                all.keyrings.remove(at);
                Ok(json!({"event": EVENT, "op": "detach", "name": name}))
            })?;
            Ok(json!({"detached": name}))
        }
        ["list"] => {
            kept(root)?;
            let all = Keyrings::load(root);
            Ok(json!({"keyrings": all.iter().map(Loaded::json).collect::<Vec<_>>()}))
        }
        _ => Err(WRONG_WORDS.into()),
    }
}

fn attach(
    root: &Path,
    keys: &dyn crate::sign::Keys,
    file: &str,
    name: Option<&str>,
) -> Result<Value, String> {
    let path = std::path::absolute(file).map_err(|e| format!("{}: {}", plain(file), e.kind()))?;
    let stem = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = name.map_or(stem.unwrap_or_default(), str::to_owned);
    super::cli::good_name(&name)
        .map_err(|why| format!("{why}: give the keyring another one with --name"))?;
    let refuse = |why: String| format!("{name}: {why}");
    let text = crate::bounded::read_text(&path, LARGEST).map_err(|e| e.to_string())?;
    // However it was written, Aeon's own file is that one.
    let whole = |path: &Path| std::fs::canonicalize(path).ok();
    let path = match whole(&path).is_some_and(|p| whole(&root.join(OWN_FILE)) == Some(p)) {
        true => OWN_FILE.into(),
        false => path,
    };
    let (entries, _) = read(&text).map_err(refuse)?;
    if entries.is_empty() {
        return Err(refuse(
            "there is no public key in it that Aeon can read".into(),
        ));
    }
    let ring = Ring {
        name: name.clone(),
        path,
        sha256: crate::chain::sha256(text.as_bytes()),
        ts: crate::clock::stamp(),
    };
    let new = ring.clone();
    change(root, keys, |all| {
        // The same once more takes the file as it is now.
        let same = |r: &Ring| r.name.to_lowercase() == new.name.to_lowercase();
        if let Some(old) = all.keyrings.iter().find(|r| same(r) || r.path == new.path)
            && (old.name != new.name || old.path != new.path)
        {
            return Err(match old.path == new.path {
                true => format!("the file is attached already, as {}", old.name),
                false => format!(
                    "another file is attached as {}: give this one another name with --name",
                    old.name
                ),
            });
        }
        Ok(put(all, new, entries.len()))
    })?;
    Ok(json!({"attached": Loaded::of(root, ring).json()}))
}

/// Put `new`, a file with so many `keys`, in the place of the one with its
/// name. The record of that.
fn put(all: &mut Kept, new: Ring, keys: usize) -> Value {
    let event = json!({"event": EVENT, "op": "attach", "name": new.name,
        "sha256": new.sha256, "keys": keys});
    all.keyrings.retain(|r| r.name != new.name);
    all.keyrings.push(new);
    event
}

/// Put `key`, which was found online, as `name` into the keyring of Aeon's
/// own, in the place of the same key there, and attach that as it is then.
/// `name` is a [good one](super::cli::good_name). The name of the keyring.
pub(super) fn keep(
    root: &Path,
    keys: &dyn crate::sign::Keys,
    name: &str,
    key: &Key,
    note: &str,
) -> Result<String, String> {
    let path = root.join(OWN_FILE);
    let _held = super::deciding(root).map_err(|e| e.to_string())?;
    let all = kept(root)?.keyrings;
    let ring = all.iter().find(|r| r.path == Path::new(OWN_FILE));
    let old = match crate::bounded::read_text(&path, LARGEST) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    // What somebody else wrote there is not taken for ours, nor lost.
    let again = |name: &str| {
        let path = plain(&path.to_string_lossy());
        format!("look at it, then aeon identity keyring attach \"{path}\" --name \"{name}\"")
    };
    match (ring, &old) {
        (Some(ring), Some(text)) => {
            if let Some(why) = ring.changed(text) {
                return Err(format!("{OWN_FILE}: {why}: {}", again(&ring.name)));
            }
        }
        (None, Some(_)) => {
            let again = again(OWN);
            return Err(format!("{OWN_FILE} is there and not attached: {again}"));
        }
        (None, None) if all.iter().any(|r| r.name.to_lowercase() == OWN) => {
            return Err(format!(
                "another file is attached as {OWN}, the name of Aeon's own keyring: attach that \
                 one under another name"
            ));
        }
        _ => {}
    }
    let mut text = String::new();
    let print = key.fingerprint();
    for line in old.as_deref().unwrap_or(OWN_HEAD).lines() {
        let same = |row: Row| row.key().is_ok_and(|key| key.fingerprint() == print);
        if line.trim_start().starts_with('#') || !row(line).is_ok_and(same) {
            text += &format!("{line}\n");
        }
    }
    text += &format!("\"{name}\" {} {note}\n", key.line());
    if text.len() as u64 > LARGEST {
        return Err(format!("{OWN_FILE} is full"));
    }
    let (entries, _) = read(&text)?;
    let new = Ring {
        name: ring.map_or(OWN, |r| &r.name).to_owned(),
        path: OWN_FILE.into(),
        sha256: crate::chain::sha256(text.as_bytes()),
        ts: crate::clock::stamp(),
    };
    let ring = new.name.clone();
    crate::files::replace(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    let done = change_held(root, keys, |all| Ok(put(all, new, entries.len())));
    if done.is_err() {
        let _ = match old {
            Some(old) => crate::files::replace(&path, old.as_bytes()),
            None => std::fs::remove_file(&path),
        };
    }
    done.map(|()| ring)
}

/// What stands behind a key, so that nobody takes it for a word of Aeon's.
pub(super) fn noted(note: &str) -> String {
    format!("noted there: \"{}\"", note.replace('"', "'"))
}

/// What a command of [`execute`] did, in plain words.
pub(super) fn say(doc: &Value) -> String {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let one = |ring: &Value| {
        let keys = ring["keys"].as_array().map_or(&[][..], Vec::as_slice);
        let s = if keys.len() == 1 { "" } else { "s" };
        let mut out = vec![format!(
            "{}  {} key{s}, only to look up names  {}",
            text(&ring["name"]),
            keys.len(),
            plain(&text(&ring["path"]))
        )];
        out.extend(ring["notice"].as_str().map(|n| format!("  {n}")));
        for key in keys {
            let options = key["options"].as_str();
            let options = options.map(|o| format!("  options {o}, which grant nothing here"));
            out.push(format!(
                "  line {}  {}  {}{}",
                key["line"],
                text(&key["fingerprint"]),
                key["name"].as_str().unwrap_or("without a name"),
                options.unwrap_or_default()
            ));
            out.extend(
                key["note"]
                    .as_str()
                    .map(|note| format!("    {}", noted(note))),
            );
        }
        for line in ring["skipped"].as_array().into_iter().flatten() {
            out.push(format!(
                "  line {} skipped: {}",
                line["line"],
                text(&line["why"])
            ));
        }
        out.join("\n")
    };
    if let Some(name) = doc["detached"].as_str() {
        return format!("{name} is detached; its file is as it was");
    }
    if let Some(ring) = doc.get("attached") {
        return format!("attached {}", one(ring));
    }
    let all = doc["keyrings"].as_array().map_or(&[][..], Vec::as_slice);
    match all.is_empty() {
        true => "no keyring is attached: aeon identity keyring attach FILE".into(),
        false => all.iter().map(one).collect::<Vec<_>>().join("\n"),
    }
}
