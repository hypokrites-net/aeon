// SPDX-License-Identifier: BSD-3-Clause
//! Keys in memory, in the place of the key store, the SSH agent and the
//! person at the prompt.

use super::keys::{CHIP, Held, Item, Keys, Made, New, SOFTWARE};
use super::{Method, Public, Purpose, keeper, message, write};
use crate::seal::{self, readers::Set};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
#[cfg(windows)]
use zeroize::Zeroizing;

struct Key {
    secret: SigningKey,
    who: String,
    keeping: &'static str,
    asks: bool,
    machine: bool,
    /// It needs the prompt that Windows removes.
    ends: bool,
    /// Its files are there, and this account can't open them.
    shut: bool,
}

/// What Windows encrypts for the account, made up: no unit test encrypts
/// anything for the account that runs it.
#[cfg(windows)]
#[derive(Default)]
pub struct Account {
    /// Which account it is: none opens what another encrypted.
    pub number: u8,
    /// Why nothing is encrypted.
    pub refuses: Option<&'static str>,
    /// What comes out is not what went in.
    pub spoils: bool,
    /// What the person was asked, in order.
    pub asked: Mutex<Vec<String>>,
    /// Why nothing opens that needs a prompt.
    pub fails: Mutex<Option<String>>,
}

#[cfg(windows)]
pub static ACCOUNT: Account = Account {
    number: 0,
    refuses: None,
    spoils: false,
    asked: Mutex::new(Vec::new()),
    fails: Mutex::new(None),
};

#[cfg(windows)]
impl Account {
    /// The bytes as they are encrypted, with a prompt or without one.
    pub fn locked(&self, bytes: &[u8], prompt: bool) -> Vec<u8> {
        let hidden = bytes.iter().map(|byte| byte ^ 0x5a);
        let head = [u8::from(prompt), self.number];
        head.into_iter().chain(hidden).collect()
    }
}

#[cfg(windows)]
impl super::windows::Account for Account {
    fn protect(&self, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        match self.refuses {
            Some(why) => Err(why.into()),
            None => Ok(Zeroizing::new(self.locked(bytes, false))),
        }
    }

    fn unprotect(&self, bytes: &[u8], prompt: Option<&str>) -> Result<Zeroizing<Vec<u8>>, String> {
        let ([asks, number], hidden) = bytes.split_first_chunk().ok_or("nothing there")?;
        if *number != self.number {
            return Err("Windows did not open the key: another account's".into());
        }
        if (*asks == 1) != prompt.is_some() {
            return Err("asked for in another way than it was made".into());
        }
        if let Some(prompt) = prompt {
            self.asked.lock().unwrap().push(prompt.to_owned());
            if let Some(why) = self.fails.lock().unwrap().clone() {
                return Err(why);
            }
        }
        let mut open: Vec<_> = hidden.iter().map(|byte| byte ^ 0x5a).collect();
        if self.spoils {
            open.reverse();
        }
        Ok(Zeroizing::new(open))
    }
}

#[derive(Default)]
pub struct Fake {
    keys: Mutex<HashMap<String, Key>>,
    /// The recovery keys, by the file the person named.
    pub files: Mutex<HashMap<PathBuf, SigningKey>>,
    /// This computer's own keys to the ledger.
    pub readers: Mutex<Vec<seal::Private>>,
    /// The ledger's recovery keys, by the file.
    pub reader_files: Mutex<HashMap<PathBuf, seal::Private>>,
    /// What the person was asked, in order.
    pub asked: Mutex<Vec<String>>,
    /// Why no signature is given.
    pub fails: Mutex<Option<String>>,
    /// Whether the person says no when they are asked.
    no: AtomicBool,
    /// How often no signature is given before one is.
    pub stumbles: Mutex<u32>,
    terminal: AtomicBool,
    /// Whether this computer has a security chip that works.
    pub works: AtomicBool,
    /// What there is in place of an answer of that one.
    pub silent: Mutex<Option<&'static str>>,
    /// It fails with this once a key was made.
    later: Mutex<Option<String>>,
}

impl Fake {
    /// The one of a state dir, the same for the length of a test.
    pub fn of(root: &Path) -> Arc<Self> {
        type All = Mutex<HashMap<PathBuf, Arc<Fake>>>;
        static ALL: OnceLock<All> = OnceLock::new();
        let mut all = ALL.get_or_init(Mutex::default).lock().unwrap();
        all.entry(root.to_owned()).or_default().clone()
    }

    pub fn fail(&self, why: Option<&str>) {
        *self.fails.lock().unwrap() = why.map(str::to_owned);
    }

    pub fn fail_after_make(&self, why: &str) {
        *self.later.lock().unwrap() = Some(why.to_owned());
    }

    /// Whether the person says no from now on. Other keys sign.
    pub fn say_no(&self, no: bool) {
        self.no.store(no, Ordering::Relaxed);
    }

    /// Whether it asks on the terminal.
    pub fn terminal(&self, on: bool) {
        self.terminal.store(on, Ordering::Relaxed);
    }

    pub fn questions(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// As if an older Aeon had made the key, with the prompt of Windows.
    pub fn made_with_prompt(&self, key: &Public) {
        let mut keys = self.keys.lock().unwrap();
        keys.get_mut(&key.fingerprint()).unwrap().ends = true;
    }

    /// As if all keys so far had come from another account, with their files.
    pub fn shut(&self) {
        let mut keys = self.keys.lock().unwrap();
        keys.values_mut().for_each(|key| key.shut = true);
    }

    /// The same for the machine's key alone.
    pub fn shut_machine(&self) {
        let mut keys = self.keys.lock().unwrap();
        let machines = keys.values_mut().filter(|key| key.machine);
        machines.for_each(|key| key.shut = true);
    }

    /// Put a key in that another account made.
    pub fn insert(&self, secret: SigningKey, asks: bool) -> Held {
        self.put(secret, "", asks, SOFTWARE)
    }

    fn put(&self, secret: SigningKey, who: &str, asks: bool, keeping: &'static str) -> Held {
        let key = Public::Ed25519(secret.verifying_key());
        self.keys.lock().unwrap().insert(
            key.fingerprint(),
            Key {
                secret,
                who: who.into(),
                keeping,
                asks,
                machine: false,
                ends: false,
                shut: false,
            },
        );
        Held {
            key,
            keeping: keeping.into(),
        }
    }
}

impl Keys for Fake {
    fn make(&self, new: &New, mut first: Map<String, Value>) -> Result<Made, String> {
        if let Some(why) = self.fails.lock().unwrap().clone() {
            return Err(why);
        }
        let mut said = Vec::new();
        let keeping = match (new.keep, self.works.load(Ordering::Relaxed)) {
            (Some(SOFTWARE), _) => SOFTWARE,
            (_, true) => CHIP,
            (None, _) => {
                said.push("a software key: no chip".to_owned());
                SOFTWARE
            }
            _ => return Err("no chip".into()),
        };
        if new.asks {
            let mut asked = self.asked.lock().unwrap();
            asked.push(format!("a new key for {}", new.who));
        }
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let held = self.put(SigningKey::from_bytes(&seed), new.who, new.asks, keeping);
        let fingerprint = held.key.fingerprint();
        first.insert("keeping".into(), keeping.into());
        first.insert("key".into(), held.key.line().into());
        first.insert("signer".into(), fingerprint.clone().into());
        let mut keys = self.keys.lock().unwrap();
        let key = keys.get_mut(&fingerprint).unwrap();
        key.machine = first["kind"] == "machine";
        let text = crate::identity::statement(&first);
        let made = key.secret.sign(&message(Purpose::Statement, &text));
        first.insert(
            "sig".into(),
            write(Method::Ed25519, &made.to_bytes()).into(),
        );
        if let Some(why) = self.later.lock().unwrap().take() {
            self.fail(Some(&why));
        }
        Ok(Made { first, said })
    }

    fn chip(&self) -> Result<Value, String> {
        if let Some(why) = *self.silent.lock().unwrap() {
            return Err(why.into());
        }
        Ok(match self.works.load(Ordering::Relaxed) {
            true => json!({"state": "ready", "version": "2.0"}),
            false => json!({"state": "absent", "why": "no chip"}),
        })
    }

    fn label(&self, key: &Held) -> Option<String> {
        let keys = self.keys.lock().unwrap();
        let key = keys.get(&key.key.fingerprint())?;
        (key.keeping == CHIP).then(|| format!("Aeon {}", key.who))
    }

    fn holds(&self, key: &Held) -> bool {
        self.keys
            .lock()
            .unwrap()
            .contains_key(&key.key.fingerprint())
    }

    fn sign(&self, key: &Held, items: &[Item], _: Option<Duration>) -> Result<Vec<String>, String> {
        if let Some(why) = self.fails.lock().unwrap().clone() {
            return Err(why);
        }
        let mut stumbles = self.stumbles.lock().unwrap();
        if *stumbles > 0 {
            *stumbles -= 1;
            return Err("not in time".into());
        }
        let keys = self.keys.lock().unwrap();
        let of = &key.key;
        let key = keys.get(&of.fingerprint()).ok_or("no such key")?;
        if key.shut {
            return Err("this key opens only in another account".into());
        }
        if key.asks {
            let items: Vec<_> = items.iter().map(|i| (i.purpose, &*i.text)).collect();
            let head = keeper::naming(&key.who, of, key.keeping);
            self.asked
                .lock()
                .unwrap()
                .push(keeper::saying(&head, &items));
            if self.no.load(Ordering::Relaxed) {
                return Err("not signed".into());
            }
        }
        let sign = |i: &Item| {
            let made = key.secret.sign(&message(i.purpose, &i.text));
            write(Method::Ed25519, &made.to_bytes())
        };
        Ok(items.iter().map(sign).collect())
    }

    fn machine(&self) -> Option<Held> {
        let keys = self.keys.lock().unwrap();
        let key = keys.values().find(|k| k.machine)?;
        Some(Held {
            key: Public::Ed25519(key.secret.verifying_key()),
            keeping: key.keeping.into(),
        })
    }

    fn ending(&self) -> Vec<(String, Public)> {
        let keys = self.keys.lock().unwrap();
        let ends = keys.values().filter(|key| key.ends);
        ends.map(|key| (key.who.clone(), Public::Ed25519(key.secret.verifying_key())))
            .collect()
    }

    fn adopt(&self, _: &str, _: &Held, _: &Path) -> Result<(), String> {
        Ok(())
    }

    fn withdraw(&self, key: &Held) -> Result<(), String> {
        self.keys.lock().unwrap().remove(&key.key.fingerprint());
        Ok(())
    }

    fn recovery(&self, who: &str, file: &Path) -> Result<Public, String> {
        if let Some(why) = self.fails.lock().unwrap().clone() {
            return Err(why);
        }
        let asked = format!("a recovery key for {who}");
        self.asked.lock().unwrap().push(asked);
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let secret = SigningKey::from_bytes(&seed);
        let key = Public::Ed25519(secret.verifying_key());
        let mut files = self.files.lock().unwrap();
        files.insert(file.to_owned(), secret);
        Ok(key)
    }

    fn recover(&self, file: &Path, key: &Public, text: &str) -> Result<String, String> {
        if let Some(why) = self.fails.lock().unwrap().clone() {
            return Err(why);
        }
        let files = self.files.lock().unwrap();
        let secret = files.get(file).ok_or("no such file")?;
        let head = keeper::naming("Ana", key, keeper::RECOVERY);
        let said = keeper::saying(&head, &[(Purpose::Statement, text)]);
        self.asked.lock().unwrap().push(said);
        let made = secret.sign(&message(Purpose::Statement, text));
        Ok(write(Method::Ed25519, &made.to_bytes()))
    }

    fn on_terminal(&self, _: &Held) -> bool {
        self.terminal.load(Ordering::Relaxed)
    }

    fn readers(&self) -> Vec<seal::Public> {
        let keys = self.readers.lock().unwrap();
        keys.iter().map(seal::Private::public).collect()
    }

    fn reader(&self) -> Result<seal::Public, String> {
        let mut keys = self.readers.lock().unwrap();
        if keys.is_empty() {
            keys.push(seal::Private::new()?);
        }
        Ok(keys[0].public())
    }

    fn open_set(&self, set: &Set, reader: &seal::Public) -> Result<seal::Private, String> {
        if let Some(why) = self.fails.lock().unwrap().clone() {
            return Err(why);
        }
        let keys = self.readers.lock().unwrap();
        let key = keys.iter().find(|key| key.public() == *reader);
        set.open(key.ok_or("no such key")?)
    }

    fn reader_recovery(&self, file: &Path) -> Result<seal::Public, String> {
        let key = seal::Private::new()?;
        let public = key.public();
        let mut files = self.reader_files.lock().unwrap();
        files.insert(file.to_owned(), key);
        Ok(public)
    }

    fn recover_set(&self, set: &Set, file: &Path) -> Result<seal::Private, String> {
        self.asked.lock().unwrap().push("open the ledger".into());
        let files = self.reader_files.lock().unwrap();
        set.open(files.get(file).ok_or("no such file")?)
    }
}
