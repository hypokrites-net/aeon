// SPDX-License-Identifier: BSD-3-Clause
//! Where private keys are, seen from outside: [`Keys`] makes one, signs with
//! it and withdraws it, and never gives it out. Behind it stand the software
//! keys, each used in a short-lived process of its own ([`super::keeper`]),
//! and a person's own key for SSH ([`super::agent`]). A key in the security
//! chip ([`super::chip`]) is used in such a process, too.

use super::keeper::{naming, saying};
use super::{Public, Purpose, agent};
use crate::seal::{self, readers::Set};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// How a private key is kept, as identity records say it.
pub const SOFTWARE: &str = "software";
pub const OWN: &str = "own";
pub const CHIP: &str = "chip";

/// The month in which Windows removes the prompt that some keys of persons
/// need ([`super::keeper::PROMPT`]). It names no day.
pub const PROMPT_ENDS: &str = "2027-04";

/// Said wherever a key is shown.
pub fn kept(keeping: &str) -> String {
    match keeping {
        SOFTWARE => "software key".into(),
        OWN => "own SSH key".into(),
        CHIP => "key in the security chip".into(),
        other => format!("key kept as {other}"),
    }
}

/// A key by its public half, and how the private one is kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub key: Public,
    pub keeping: String,
}

/// Something to be signed.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub purpose: Purpose,
    pub text: String,
}

/// A key to be made.
#[derive(Clone, Copy, Debug)]
pub struct New<'a> {
    pub who: &'a str,
    /// It asks the person each time it is used.
    pub asks: bool,
    /// A software key with a passphrase, also where the system itself asks
    /// for one in the chip.
    pub passphrase: bool,
    /// [`CHIP`] or [`SOFTWARE`]. None: in the chip where one works, else as
    /// software, which is said.
    pub keep: Option<&'a str>,
}

#[derive(Clone, Debug)]
pub struct Made {
    /// What the key signed first.
    pub first: Map<String, Value>,
    /// What the person has to know about how it was made.
    pub said: Vec<String>,
}

/// The only way to a private key.
pub trait Keys: Send + Sync {
    /// Make a key. `first` is what it signs first, about itself: it comes
    /// back with `keeping`, `key`, `signer` and `sig`.
    fn make(&self, new: &New, first: Map<String, Value>) -> Result<Made, String>;

    /// What security chip there is and what it can do, as JSON.
    fn chip(&self) -> Result<Value, String>;

    /// What the computer calls the key where it lies.
    fn label(&self, key: &Held) -> Option<String>;

    /// Whether this account can sign with it.
    fn holds(&self, key: &Held) -> bool;

    /// One signature for each item, as [`super::write`] writes them. With a
    /// `limit` it never takes longer.
    fn sign(
        &self,
        key: &Held,
        items: &[Item],
        limit: Option<Duration>,
    ) -> Result<Vec<String>, String>;

    /// The key of this machine, when it has one.
    fn machine(&self) -> Option<Held>;

    /// The keys of this account that can't be opened any more from
    /// [`PROMPT_ENDS`] on, each with the name of its person.
    fn ending(&self) -> Vec<(String, Public)>;

    /// Remember that the private half of `key` is `who`'s own, and where its
    /// public half lies.
    fn adopt(&self, who: &str, key: &Held, file: &Path) -> Result<(), String>;

    /// Delete the private half, where it is kept here.
    fn withdraw(&self, key: &Held) -> Result<(), String>;

    /// Make the recovery key of `who` and write it to `file`, encrypted with
    /// a passphrase. Its public half.
    fn recovery(&self, who: &str, file: &Path) -> Result<Public, String>;

    /// Sign the statement `text` with the recovery key in `file`, which has
    /// the public half `key`. It signs nothing but that its person has a new
    /// key.
    fn recover(&self, file: &Path, key: &Public, text: &str) -> Result<String, String>;

    /// Whether it asks on the terminal.
    fn on_terminal(&self, key: &Held) -> bool;

    /// The public halves of this computer's own keys to the ledger.
    fn readers(&self) -> Vec<seal::Public>;

    /// This computer's own key to the ledger, made when there is none that
    /// opens. It never asks.
    fn reader(&self) -> Result<seal::Public, String>;

    /// The records' key of `set`, opened with the own key `reader`.
    fn open_set(&self, set: &Set, reader: &seal::Public) -> Result<seal::Private, String>;

    /// Make the ledger's recovery key and write it to `file`, encrypted with a
    /// passphrase. Its public half.
    fn reader_recovery(&self, file: &Path) -> Result<seal::Public, String>;

    /// The records' key of `set`, opened with the recovery key in `file`.
    fn recover_set(&self, set: &Set, file: &Path) -> Result<seal::Private, String>;
}

/// The keys of this account in the state dir `root`.
pub(crate) fn system(root: &Path) -> Arc<dyn Keys> {
    let keys = System {
        root: root.to_owned(),
    };
    #[cfg(not(test))]
    let keys = Arc::new(keys);
    // Unit tests start no processes and touch no key of the account that
    // runs them: they get keys in memory.
    #[cfg(test)]
    let keys = super::fake::Fake::of(&keys.root);
    keys
}

/// The folder of the software keys.
pub(super) fn folder(root: &Path) -> PathBuf {
    root.join("keys")
}

/// The name of a key's files: its fingerprint, without what no file may have.
pub(super) fn stem(key: &Public) -> String {
    crate::chain::sha256(&key.blob())
}

/// The name of the files of an own key to the ledger, without their end.
pub(super) fn reader_stem(key: &seal::Public) -> String {
    format!("reader-{}", crate::chain::sha256(key.line().as_bytes()))
}

/// The own keys to the ledger in the folder of the keys that this system knows
/// how to open.
pub(super) fn readers(dir: &Path) -> Vec<seal::Public> {
    #[cfg(windows)]
    let guard = Some(super::keeper::ACCOUNT);
    #[cfg(not(windows))]
    let guard: Option<&str> = None;
    let public = |(path, note): (PathBuf, Value)| {
        let known = path.file_name()?.to_str()?.starts_with("reader-")
            && guard.is_some_and(|guard| note["guard"] == guard);
        known.then(|| seal::Public::parse(note["public"].as_str()?).ok())?
    };
    all_notes(dir).filter_map(public).collect()
}

/// The keys in the folder of the keys that need the prompt which Windows
/// removes, each with the name of its person.
pub(super) fn ending(dir: &Path) -> Vec<(String, Public)> {
    let ends = |(path, note): (PathBuf, Value)| {
        let here = note["guard"] == super::keeper::PROMPT && path.with_extension("key").is_file();
        let who = note["who"].as_str().unwrap_or_default().to_owned();
        here.then(|| Some((who, Public::parse(note["public"].as_str()?).ok()?)))?
    };
    all_notes(dir).filter_map(ends).collect()
}

/// Every note in the folder of the keys, in the order of their names.
fn all_notes(dir: &Path) -> impl Iterator<Item = (PathBuf, Value)> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<_> = files.map(|entry| entry.path()).collect();
    files.sort();
    files.into_iter().filter_map(|path| {
        let note = path.extension().is_some_and(|end| end == "json");
        let text = note.then(|| crate::bounded::read_text(&path, crate::bounded::STATE_MAX));
        let note = serde_json::from_str(&text?.ok()?).ok()?;
        Some((path, note))
    })
}

/// What the main process reads about a key: who has it, how it asks, where
/// the public half of a person's own key is.
fn notes(root: &Path, key: &Public) -> PathBuf {
    folder(root).join(stem(key) + ".json")
}

struct System {
    root: PathBuf,
}

/// The process of a key took longer than it may.
pub(crate) const LATE: &str = "the key did not answer in time";

/// The argument that makes this program the keeper of a key.
pub const KEEPER: &str = "--internal-key";

impl System {
    /// Ask the process that uses the key. It gets the request on its standard
    /// input and answers with one JSON object.
    fn ask(&self, request: Value, asks: bool, limit: Option<Duration>) -> Result<Value, String> {
        // Its file may be one that the account can change.
        crate::rights::may_start().map_err(|e| format!("the key's process: {e}"))?;
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = Command::new(program);
        command
            .arg(KEEPER)
            .arg(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if !asks {
            crate::quiet::no_window(&mut command).stderr(Stdio::null());
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("the key's process: {e}"))?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let (send, answer) = mpsc::channel();
        let text = request.to_string();
        std::thread::spawn(move || {
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(text.as_bytes());
            }
            let mut out = Vec::new();
            if let Some(mut stdout) = stdout {
                let _ = stdout.read_to_end(&mut out);
            }
            let _ = send.send(out);
        });
        let out = match limit {
            Some(limit) => answer.recv_timeout(limit).ok(),
            None => answer.recv().ok(),
        };
        if out.is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
        let Some(out) = out else {
            return Err(LATE.into());
        };
        let answer: Value = serde_json::from_slice(&out)
            .map_err(|_| "the key's process ended without an answer".to_owned())?;
        match answer["error"].as_str() {
            Some(why) => Err(why.to_owned()),
            None => Ok(answer),
        }
    }

    /// Have a records' key opened. It comes back locked for a key that is
    /// made here for this one answer.
    fn opened(
        &self,
        mut request: Value,
        set: &Set,
        limit: Option<Duration>,
    ) -> Result<seal::Private, String> {
        let mine = seal::Private::new()?;
        request["set"] = json!(set);
        request["to"] = mine.public().line().into();
        let answer = self.ask(request, limit.is_none(), limit)?;
        set.handed(&mine, answer["key"].as_str().unwrap_or_default())
    }

    /// Whether the key's process asks for its passphrase on the terminal.
    fn typed(&self, note: &Value) -> bool {
        note["guard"] == super::keeper::PASSPHRASE
    }

    fn note(&self, key: &Public) -> Option<Value> {
        let path = notes(&self.root, key);
        let text = crate::bounded::read_text(&path, crate::bounded::STATE_MAX).ok()?;
        serde_json::from_str(&text).ok()
    }
}

impl Keys for System {
    fn make(&self, new: &New, first: Map<String, Value>) -> Result<Made, String> {
        let request = json!({"op": "make", "who": new.who, "asks": new.asks,
            "passphrase": new.passphrase, "keep": new.keep, "first": first});
        // An old chip takes a minute for an RSA key.
        let seconds = if new.keep == Some(SOFTWARE) { 10 } else { 180 };
        let limit = (!new.asks).then_some(Duration::from_secs(seconds));
        let mut answer = self.ask(request, new.asks, limit)?;
        let said = serde_json::from_value(answer["said"].take()).unwrap_or_default();
        match answer["first"].take() {
            Value::Object(first) => Ok(Made { first, said }),
            _ => Err("the key's process gave no key".into()),
        }
    }

    fn chip(&self) -> Result<Value, String> {
        let limit = Some(Duration::from_secs(30));
        Ok(self.ask(json!({"op": "chip"}), false, limit)?["chip"].take())
    }

    fn label(&self, key: &Held) -> Option<String> {
        self.note(&key.key)?["label"].as_str().map(str::to_owned)
    }

    fn holds(&self, key: &Held) -> bool {
        match key.keeping.as_str() {
            SOFTWARE | CHIP => folder(&self.root).join(stem(&key.key) + ".key").is_file(),
            OWN => self.note(&key.key).is_some(),
            _ => false,
        }
    }

    fn sign(
        &self,
        key: &Held,
        items: &[Item],
        limit: Option<Duration>,
    ) -> Result<Vec<String>, String> {
        let note = self.note(&key.key).unwrap_or_default();
        let who = note["who"].as_str().unwrap_or_default();
        // A passphrase is asked for with these words. Where a window asks,
        // or another program, they stand on the terminal beside that; a view
        // that has the terminal for itself is not written over.
        let view = crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
        if limit.is_none() && note["asks"] != false && !self.typed(&note) && !view {
            let items: Vec<_> = items.iter().map(|i| (i.purpose, &*i.text)).collect();
            eprintln!("{}", saying(&naming(who, &key.key, &key.keeping), &items));
        }
        match key.keeping.as_str() {
            SOFTWARE | CHIP => {
                let asks = note["asks"] != false;
                let items: Vec<_> = items
                    .iter()
                    .map(|i| json!({"purpose": i.purpose.name(), "text": i.text}))
                    .collect();
                let request = json!({"op": "sign", "key": key.key.line(), "items": items});
                let answer = self.ask(request, asks, limit)?;
                serde_json::from_value(answer["signatures"].clone())
                    .ok()
                    .filter(|s: &Vec<String>| s.len() == items.len())
                    .ok_or_else(|| "the key's process gave no signature".into())
            }
            OWN => {
                let file = note["public_key_file"].as_str().map(PathBuf::from);
                agent::sign(&key.key, file, items, limit)
            }
            other => Err(format!("this Aeon cannot use a {}", kept(other))),
        }
    }

    fn machine(&self) -> Option<Held> {
        all_notes(&folder(&self.root)).find_map(|(_, note)| {
            let held = Held {
                key: Public::parse(note["public"].as_str()?).ok()?,
                keeping: note["keeping"].as_str().unwrap_or(SOFTWARE).into(),
            };
            (note["kind"] == "machine" && self.holds(&held)).then_some(held)
        })
    }

    fn ending(&self) -> Vec<(String, Public)> {
        ending(&folder(&self.root))
    }

    fn adopt(&self, who: &str, key: &Held, file: &Path) -> Result<(), String> {
        super::keeper::private_folder(&folder(&self.root))?;
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let note =
            json!({"v": 1, "who": who, "asks": true, "public_key_file": file.to_string_lossy()});
        fs::write(notes(&self.root, &key.key), note.to_string()).map_err(|e| e.to_string())
    }

    fn withdraw(&self, key: &Held) -> Result<(), String> {
        if key.keeping != OWN && self.holds(key) {
            let request = json!({"op": "withdraw", "key": key.key.line()});
            self.ask(request, false, Some(Duration::from_secs(30)))?;
        }
        match fs::remove_file(notes(&self.root, &key.key)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    fn recovery(&self, who: &str, file: &Path) -> Result<Public, String> {
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let request = json!({"op": "recovery", "who": who, "file": file.to_str()});
        let answer = self.ask(request, true, None)?;
        Public::parse(answer["key"].as_str().unwrap_or_default())
    }

    fn recover(&self, file: &Path, key: &Public, text: &str) -> Result<String, String> {
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let request = json!({"op": "recover", "file": file.to_str(), "key": key.line(),
            "text": text});
        let answer = self.ask(request, true, None)?;
        let made = answer["signature"].as_str();
        made.map(str::to_owned)
            .ok_or_else(|| "the key's process gave no signature".into())
    }

    fn on_terminal(&self, key: &Held) -> bool {
        let note = self.note(&key.key).unwrap_or_default();
        key.keeping == OWN || self.typed(&note)
    }

    fn readers(&self) -> Vec<seal::Public> {
        readers(&folder(&self.root))
    }

    fn reader(&self) -> Result<seal::Public, String> {
        let limit = Some(Duration::from_secs(30));
        let answer = self.ask(json!({"op": "reader"}), false, limit)?;
        seal::Public::parse(answer["reader"].as_str().unwrap_or_default())
    }

    fn open_set(&self, set: &Set, reader: &seal::Public) -> Result<seal::Private, String> {
        let request = json!({"op": "reader-open", "reader": reader.line()});
        self.opened(request, set, Some(Duration::from_secs(30)))
    }

    fn reader_recovery(&self, file: &Path) -> Result<seal::Public, String> {
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let request = json!({"op": "reader-recovery", "file": file.to_str()});
        let answer = self.ask(request, true, None)?;
        seal::Public::parse(answer["reader"].as_str().unwrap_or_default())
    }

    fn recover_set(&self, set: &Set, file: &Path) -> Result<seal::Private, String> {
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let request = json!({"op": "reader-recover", "file": file.to_str()});
        self.opened(request, set, None)
    }
}
