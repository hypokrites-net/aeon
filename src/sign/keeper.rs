// SPDX-License-Identifier: BSD-3-Clause
//! The process that has a software key: it makes the key, keeps it, signs with
//! it and deletes it. It lives for one request and answers with public things
//! only: there is no request for the private key. Where a key of the ledger's
//! readers opened the records' key, that one is in the answer, locked for the
//! process that asked. Nothing else of the program calls in here, but for the
//! few things that files of keys have in common. The security chip is used here too, so that one that hangs
//! can be ended; its keys do not come out even here.
//!
//! A person's key is encrypted with a passphrase, and on Windows the outcome
//! once more for the account (DPAPI, [`BOTH`]). The keys of orchestrators and
//! machines ask nobody: on Windows they are encrypted for the account alone, in
//! a folder that only the account may open, elsewhere files of the account
//! alone, and refused when others may read them. A person's key that an older
//! Aeon made on Windows has a passphrase alone, or the prompt of DPAPI
//! ([`PROMPT`]). A recovery key has a passphrase alone on every system, as it
//! has to open on another computer.

use super::chip::{Begun, Chip, Order, State};
use super::keys::{CHIP, SOFTWARE, kept};
use super::{Method, Public, Purpose, base64, message, to_base64, write};
use crate::seal::{self, readers::Set};
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, Mac};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Where a recovery key is kept, as it is said.
pub(super) const RECOVERY: &str = "recovery key";
/// The way out when a key can't be made in the chip.
const NOTHING_MADE: &str = "No key was made; with --keep software, as in \
     `aeon identity create NAME --kind person --keep software`, Aeon makes one without the chip";

/// The guard of the ledger's recovery key: a passphrase, and
/// ChaCha20-Poly1305 with what is made of it. No recovery key that signs.
const LEDGER: &str = "ledger-recovery";
/// Every passphrase has a new salt and so gives a key that is used once.
const ONCE: [u8; 12] = [0; 12];
#[cfg(not(windows))]
const NO_OWN: &str = "Aeon can't keep a key that opens the ledger on this computer yet: beside \
     the ledger it would be copied with it. Hand one over at each start: --key-stdin, --key-fd N \
     or --key-file FILE";

/// The guards of a key, as its file names them. An Aeon that does not know one
/// says so, before it asks for anything.
pub(super) const PASSPHRASE: &str = "passphrase";
#[cfg(not(windows))]
const PLAIN: &str = "file";
#[cfg(windows)]
pub(super) const ACCOUNT: &str = "account";
/// Encrypted with a passphrase as for `PASSPHRASE`, and that for the account. A
/// copy of the file opens in no other account: nobody can try passphrases on it.
#[cfg(windows)]
pub(super) const BOTH: &str = "account-passphrase";
/// What can be done when the account does not open such a key.
#[cfg(windows)]
const ELSEWHERE: &str = "This key opens only in the account of Windows that made it. Only if that \
     account is gone: the administrator gets a new key with aeon identity recover --file FILE, \
     others are retired and made again";
/// Encrypted for the account, with a prompt of Windows at each use. No key is
/// made so any more: that prompt "will be removed in April 2027", and what was
/// protected with it can't be opened after that. Encryption without a prompt,
/// as for `ACCOUNT`, stays.
/// <https://learn.microsoft.com/en-us/windows/win32/api/dpapi/ns-dpapi-cryptprotect_promptstruct>,
/// dated Nov 2, 2026, read on Dec 24, 2026.
pub(super) const PROMPT: &str = "prompt";
/// What can be done when such a key does not open.
#[cfg(windows)]
const PROMPT_GONE: &str = "This key needs a prompt that Windows removes in April 2027. Before that, \
     move it at the desktop of this computer with aeon identity rotate NAME. After that, the \
     administrator gets a new key with aeon identity recover --file FILE, others are retired and \
     made again";

/// Rounds of PBKDF2 for a new passphrase.
const ROUNDS: u32 = 600_000;
const SHORTEST: usize = 8;

type Seed = Zeroizing<[u8; 32]>;

/// The person at the keyboard.
pub(super) trait Ask {
    /// A passphrase, typed without showing it. `title` says for what.
    fn passphrase(&self, title: &str) -> Result<Zeroizing<String>, String>;
}

/// Answer the one request on the standard input. `root` is the state dir.
pub fn run(root: Option<std::ffi::OsString>) -> i32 {
    let mut text = String::new();
    let read = io::stdin().take(1 << 28).read_to_string(&mut text);
    let answer = match (root, read) {
        (Some(root), Ok(_)) => answer(Path::new(&root), &text, &Terminal),
        _ => json!({"error": "expected a request of Aeon"}),
    };
    match writeln!(io::stdout(), "{answer}") {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

pub(super) fn answer(root: &Path, request: &str, ask: &dyn Ask) -> Value {
    let request: Value = serde_json::from_str(request).unwrap_or_default();
    let keeper = Keeper {
        dir: super::keys::folder(root),
        ask,
        rounds: ROUNDS,
        chip: &*super::chip::system(),
        #[cfg(windows)]
        account: &super::windows::Dpapi,
    };
    keeper
        .answer(&request)
        .unwrap_or_else(|why| json!({"error": why}))
}

pub(super) struct Keeper<'a> {
    pub dir: PathBuf,
    pub ask: &'a dyn Ask,
    pub rounds: u32,
    pub chip: &'a dyn Chip,
    #[cfg(windows)]
    pub account: &'a dyn super::windows::Account,
}

fn no_request() -> String {
    "expected a request of Aeon".into()
}

impl Keeper<'_> {
    pub fn answer(&self, request: &Value) -> Result<Value, String> {
        match request["op"].as_str() {
            Some("make") => self.make(request),
            Some("sign") => self.sign(request),
            Some("chip") => Ok(json!({"chip": self.chip.look().json()})),
            Some("withdraw") => {
                let key = Public::parse(request["key"].as_str().unwrap_or_default())?;
                let file = self.dir.join(super::keys::stem(&key) + ".key");
                let kept = self.read(&file).unwrap_or_default();
                if kept["guard"] == CHIP {
                    let label = kept["label"].as_str().unwrap_or_default();
                    self.chip.withdraw(label)?;
                }
                fs::remove_file(file).map_err(|e| format!("the key's file: {e}"))?;
                Ok(json!({"withdrawn": key.fingerprint()}))
            }
            Some("recovery") => self.recovery(request),
            Some("recover") => self.recover(request),
            Some("reader") => self.new_reader(),
            Some("reader-open") => {
                let set = set(request)?;
                let public = reader(&request["reader"])?;
                self.hand(request, &set, &self.reader(&public)?)
            }
            Some("reader-recovery") => self.ledger_recovery(request),
            Some("reader-recover") => self.ledger_recover(request),
            _ => Err("there is no such request: a key is made, signs and is withdrawn".into()),
        }
    }

    /// Make a recovery key. It goes into the one file that the person names,
    /// outside the state dir: what is lost with that is not lost with it.
    fn recovery(&self, request: &Value) -> Result<Value, String> {
        let file = named(request)?;
        let who = request["who"].as_str().unwrap_or_default();
        outside(file, self.dir.parent(), "recovery key", "lost")?;
        let mut seed: Seed = Zeroizing::new([0; 32]);
        getrandom::fill(&mut seed[..]).map_err(|e| format!("no random numbers: {e}"))?;
        let key = Public::Ed25519(SigningKey::from_bytes(&seed).verifying_key());
        let mut kept = self.locked(
            &seed,
            &format!("New passphrase for the recovery key of {who}"),
        )?;
        kept["v"] = json!(1);
        kept["what"] = json!(format!(
            "The recovery key of {who} for Aeon. When their key is lost: aeon identity recover --file FILE"
        ));
        kept["public"] = json!(key.line());
        new_file(file, &kept.to_string())?;
        Ok(json!({"key": key.line()}))
    }

    /// Sign with a recovery key: only that its person has a new key.
    fn recover(&self, request: &Value) -> Result<Value, String> {
        let text = request["text"]
            .as_str()
            .ok_or("expected a request of Aeon")?;
        let statement: Value = serde_json::from_str(text).unwrap_or_default();
        if statement["event"] != crate::identity::IDENTITY || statement["op"] != "recover" {
            return Err("a recovery key only names a new key of its person".into());
        }
        let file = named(request)?;
        let kept = crate::bounded::read_text(file, 1 << 16)
            .map(Zeroizing::new)
            .map_err(|e| format!("the recovery key: {e}"))?;
        let kept: Value = serde_json::from_str(&kept).unwrap_or_default();
        if kept["guard"] != PASSPHRASE {
            return Err("this file holds no recovery key".into());
        }
        if kept["public"] != request["key"] {
            return Err("this is not the recovery key that the ledger names now".into());
        }
        let items = [(Purpose::Statement, text)];
        let who = statement["name"].as_str().unwrap_or_default();
        let key = Public::parse(request["key"].as_str().unwrap_or_default())?;
        let head = naming(who, &key, RECOVERY);
        let seed = self.unlocked(&kept, &saying(&head, &items))?;
        let made = signature(&SigningKey::from_bytes(&seed), Purpose::Statement, text);
        Ok(json!({"signature": made}))
    }

    /// This computer's own key to the ledger, which opens without a question:
    /// the one that is here, if it still opens, else a new one.
    fn new_reader(&self) -> Result<Value, String> {
        let mut all = super::keys::readers(&self.dir).into_iter();
        if let Some(key) = all.find(|key| self.reader(key).is_ok()) {
            return Ok(json!({"reader": key.line()}));
        }
        #[cfg(not(windows))]
        return Err(NO_OWN.into());
        #[cfg(windows)]
        {
            private_folder(&self.dir)?;
            let key = seal::Private::new()?;
            let public = key.public();
            let secret = self.account.protect(key.expose())?;
            let file = self.dir.join(super::keys::reader_stem(&public));
            let (kept, note) = (file.with_extension("key"), file.with_extension("json"));
            let text = json!({"v": 1, "guard": ACCOUNT, "secret": to_base64(&secret),
                "public": public.line()});
            new_file(&kept, &text.to_string())?;
            // It has to open before anything is locked with it.
            let text = json!({"v": 1, "guard": ACCOUNT, "public": public.line()});
            let done = self
                .reader(&public)
                .and_then(|_| new_file(&note, &text.to_string()));
            if let Err(why) = done {
                let _ = fs::remove_file(kept);
                return Err(why);
            }
            Ok(json!({"reader": public.line()}))
        }
    }

    /// This computer's own key with this public half.
    pub(super) fn reader(&self, public: &seal::Public) -> Result<seal::Private, String> {
        let file = self.dir.join(super::keys::reader_stem(public));
        let file = self.read(&file.with_extension("key"))?;
        let key: Result<seal::Private, String> = match file["guard"].as_str() {
            #[cfg(windows)]
            Some(ACCOUNT) => {
                let secret = file["secret"].as_str().and_then(base64);
                let secret = secret.ok_or("the key's file is damaged")?;
                seal::Private::from_bytes(&self.account.unprotect(&secret, None)?)
            }
            _ => Err("this system does not know how the key is kept".into()),
        };
        let key = key?;
        match key.public() == *public {
            true => Ok(key),
            false => Err("the key's file holds another key".into()),
        }
    }

    /// Open the records' key and lock it for the process that asked. So it is
    /// readable neither in the answer nor in the pipe that takes it there.
    fn hand(&self, request: &Value, set: &Set, key: &seal::Private) -> Result<Value, String> {
        let to = reader(&request["to"])?;
        Ok(json!({"key": set.hand(&set.open(key)?, &to)?}))
    }

    /// Make the ledger's recovery key, in the one file that the person names.
    fn ledger_recovery(&self, request: &Value) -> Result<Value, String> {
        let file = named(request)?;
        outside(file, self.dir.parent(), "recovery key", "lost")?;
        let key = seal::Private::new()?;
        let public = key.public();
        let (salt, word) = self.new_passphrase("New passphrase for the ledger's recovery key")?;
        let secret = seal::encrypt(&word, ONCE, &beside(&public), key.expose())?;
        let kept = json!({"v": 1, "guard": LEDGER, "public": public.line(),
            "secret": to_base64(&secret), "salt": to_base64(&salt), "rounds": self.rounds,
            "what": "The recovery key of an encrypted ledger of Aeon. With its passphrase it \
                     opens the ledger when every other key is lost"});
        new_file(file, &kept.to_string())?;
        Ok(json!({"reader": public.line()}))
    }

    /// Open the records' key with the ledger's recovery key.
    fn ledger_recover(&self, request: &Value) -> Result<Value, String> {
        let set = set(request)?;
        let kept = crate::bounded::read_text(named(request)?, 1 << 16)
            .map_err(|e| format!("the recovery key: {e}"))?;
        let kept: Value = serde_json::from_str(&kept).unwrap_or_default();
        if kept["guard"] != LEDGER {
            return Err("this file holds no recovery key of a ledger".into());
        }
        // What can't work is said before anybody types.
        let public = reader(&kept["public"])?;
        if !set.reads(&public) {
            return Err("this is not the recovery key that the ledger names now".into());
        }
        salted(&kept)?;
        let secret = kept["secret"].as_str().and_then(base64);
        let secret = secret.ok_or("the key's file is damaged")?;
        let typed = self.ask.passphrase(&format!(
            "Recovery key {}. Open the ledger",
            public.fingerprint()
        ))?;
        let word = stretched(&kept, &typed)?;
        let key = seal::decrypt(&word, ONCE, &beside(&public), &secret)
            .ok_or("that is not the passphrase, or the file was changed")?;
        self.hand(request, &set, &seal::Private::from_bytes(&key)?)
    }

    fn make(&self, request: &Value) -> Result<Value, String> {
        let Value::Object(mut first) = request["first"].clone() else {
            return Err(no_request());
        };
        private_folder(&self.dir)?;
        let mut said = Vec::new();
        let keep = self.choose(request, &mut said)?;
        first.insert("keeping".into(), keep.into());
        let first = match keep {
            CHIP => self.in_chip(request, first, &mut said)?,
            _ => self.in_software(request, first)?,
        };
        Ok(json!({"first": first, "said": said}))
    }

    /// Where a new key is kept. Only what was not asked for by name falls
    /// back to software, only when the chip can't be used at all, and that is
    /// said.
    fn choose(&self, request: &Value, said: &mut Vec<String>) -> Result<&'static str, String> {
        let named = match request["keep"].as_str() {
            Some(SOFTWARE) => return Ok(SOFTWARE),
            Some(CHIP) => true,
            None if request["keep"].is_null() => false,
            _ => return Err(no_request()),
        };
        // Windows asks for one in the chip itself, and not on the terminal.
        if request["passphrase"] == true && self.chip.prompts() {
            return match named {
                true => Err("Windows asks for a key in the security chip itself: \
                             leave out --passphrase, or use --keep software"
                    .into()),
                false => Ok(SOFTWARE),
            };
        }
        let found = self.chip.look();
        match found.state {
            State::Ready => Ok(CHIP),
            State::Locked if request["asks"] != true => Ok(CHIP),
            State::Locked => Err(format!("{}. {NOTHING_MADE}", found.why)),
            _ if named => Err(format!("{}. {NOTHING_MADE}", found.why)),
            _ => {
                said.push(format!(
                    "a software key, the weaker kind, as the security chip can't be used: {}",
                    found.why
                ));
                Ok(SOFTWARE)
            }
        }
    }

    /// Write the files of a new key.
    fn keep(
        &self,
        key: &Public,
        mut file: Value,
        request: &Value,
        first: &Map<String, Value>,
    ) -> Result<(), String> {
        let stem = super::keys::stem(key);
        file["v"] = json!(1);
        file["public"] = json!(key.line());
        // Whoever reads it can try passphrases, and a folder that was copied
        // or restored may let others in.
        let private = super::private_new(&self.dir.join(stem.clone() + ".key"));
        written(private, &file.to_string())?;
        // The note says whether Aeon asks for a passphrase, the key's own file
        // how it is encrypted.
        let guard = match file["salt"].is_string() {
            true => PASSPHRASE.into(),
            false => file["guard"].clone(),
        };
        let note = json!({"v": 1, "who": request["who"], "asks": request["asks"] == true,
            "guard": guard, "keeping": first["keeping"], "label": file["label"],
            "kind": first.get("kind"), "public": key.line()});
        new_file(&self.dir.join(stem + ".json"), &note.to_string())
    }

    fn in_software(
        &self,
        request: &Value,
        mut first: Map<String, Value>,
    ) -> Result<Map<String, Value>, String> {
        let asks = request["asks"] == true;
        let who = request["who"].as_str().unwrap_or_default();
        let mut seed: Seed = Zeroizing::new([0; 32]);
        getrandom::fill(&mut seed[..]).map_err(|e| format!("no random numbers: {e}"))?;
        let signer = SigningKey::from_bytes(&seed);
        let key = Public::Ed25519(signer.verifying_key());
        let file = self.guard(&seed, who, asks)?;
        drop(seed);
        self.keep(&key, file, request, &first)?;
        let text = about_itself(&mut first, &key)?;
        first.insert(
            "sig".into(),
            signature(&signer, Purpose::Statement, &text).into(),
        );
        Ok(first)
    }

    /// Make a key in the chip and let it sign. Whatever fails, no key is
    /// left behind, there or here.
    fn in_chip(
        &self,
        request: &Value,
        mut first: Map<String, Value>,
        said: &mut Vec<String>,
    ) -> Result<Map<String, Value>, String> {
        let who = request["who"].as_str().unwrap_or_default();
        let asks = request["asks"] == true;
        let mut file = json!({"guard": CHIP, "asks": asks});
        let mut password = None;
        if asks && !self.chip.prompts() {
            let title = format!(
                "New passphrase for the signing key of {who}, which the security chip asks for"
            );
            let (salt, word) = self.new_passphrase(&title)?;
            file["salt"] = to_base64(&salt).into();
            file["rounds"] = self.rounds.into();
            password = Some(word);
        }
        let password = password.as_ref().map_or(&[][..], |word| &word[..]);
        let known = |label: &str| self.has(label);
        let (begun, label, before) = Begun::new(&self.dir, who, self.chip, known)?;
        said.extend(before);
        let order = Order {
            who,
            label: &label,
            asks,
            password,
        };
        let mut made = None;
        let done = self.chip.make(&order).and_then(|new| {
            file["label"] = new.label.into();
            for (name, value) in new.kept {
                file[name] = value;
            }
            file["public"] = new.key.line().into();
            let text = about_itself(&mut first, &new.key)?;
            let items = [(Purpose::Statement, text.as_str())];
            let sig = self.by_chip(&file, &new.key, &items, password)?;
            first.insert("sig".into(), sig.concat().into());
            let stem = super::keys::stem(&new.key);
            if self.dir.join(stem + ".key").exists() {
                return Err("the security chip gave a key that is here already".into());
            }
            self.keep(made.insert(new.key), file, request, &first)
        });
        if let Err(why) = done {
            if let Some(key) = made {
                let stem = self.dir.join(super::keys::stem(&key));
                for end in ["key", "json"] {
                    let _ = fs::remove_file(stem.with_extension(end));
                }
            }
            // Else the note stays, and the next one clears it away.
            if self.chip.withdraw(&label).is_ok() {
                begun.done();
            }
            return Err(format!("{why}. {NOTHING_MADE}"));
        }
        begun.done();
        Ok(first)
    }

    /// Whether a key of this account has the label.
    fn has(&self, label: &str) -> bool {
        let files = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        files.map(|entry| entry.path()).any(|path| {
            path.extension().is_some_and(|end| end == "key")
                && self.read(&path).is_ok_and(|file| file["label"] == label)
        })
    }

    /// Signatures by the chip. One that does not fit the key is not given on.
    fn by_chip(
        &self,
        file: &Value,
        key: &Public,
        items: &[(Purpose, &str)],
        password: &[u8],
    ) -> Result<Vec<String>, String> {
        let method = match key {
            Public::P256(_) => Method::P256,
            Public::Rsa(_) => Method::RsaPkcs1,
            Public::Ed25519(_) => return Err("the key's file is damaged".into()),
        };
        let messages: Vec<_> = items.iter().map(|(p, text)| message(*p, text)).collect();
        let digests: Vec<[u8; 32]> = messages.iter().map(|m| Sha256::digest(m).into()).collect();
        let says = self.says(key, CHIP, items);
        let made = self.chip.sign(key, file, password, &says, &digests)?;
        let made: Vec<_> = made.iter().map(|sig| write(method, sig)).collect();
        let mut fits = messages.iter().zip(&made);
        if made.len() != items.len() || !fits.all(|(m, sig)| super::verify(key, m, sig).is_ok()) {
            return Err(
                "the security chip gave a signature that does not fit: it is not used".into(),
            );
        }
        Ok(made)
    }

    /// What the person is told: whose key it is, and what it signs.
    fn says(&self, key: &Public, keeping: &str, items: &[(Purpose, &str)]) -> String {
        let note = self.dir.join(super::keys::stem(key) + ".json");
        let note = crate::bounded::read_text(&note, crate::bounded::STATE_MAX);
        let note: Value = serde_json::from_str(&note.unwrap_or_default()).unwrap_or_default();
        // A new key has no note yet; its first word is about itself.
        let first = || serde_json::from_str::<Value>(items.first()?.1).ok();
        let who = match note["who"].as_str() {
            Some(who) => who.to_owned(),
            None => first()
                .and_then(|e| Some(e["name"].as_str()?.to_owned()))
                .unwrap_or_default(),
        };
        saying(&naming(&who, key, keeping), items)
    }

    fn sign(&self, request: &Value) -> Result<Value, String> {
        let key = Public::parse(request["key"].as_str().unwrap_or_default())?;
        let mut items = Vec::new();
        for item in request["items"].as_array().into_iter().flatten() {
            let purpose = item["purpose"].as_str().and_then(Purpose::parse);
            let text = item["text"].as_str();
            items.push(purpose.zip(text).ok_or_else(no_request)?);
        }
        let file = self.read(&self.dir.join(super::keys::stem(&key) + ".key"))?;
        if file["guard"] == CHIP {
            let password = match file["salt"].is_string() {
                true => {
                    salted(&file)?;
                    let typed = self.ask.passphrase(&self.says(&key, CHIP, &items))?;
                    Some(stretched(&file, &typed)?)
                }
                false => None,
            };
            let password = password.as_ref().map_or(&[][..], |word| &word[..]);
            return Ok(json!({"signatures": self.by_chip(&file, &key, &items, password)?}));
        }
        let seed = self.unlocked(&file, &self.says(&key, SOFTWARE, &items))?;
        let signer = SigningKey::from_bytes(&seed);
        if Public::Ed25519(signer.verifying_key()) != key {
            return Err("the key's file holds another key".into());
        }
        let made: Vec<_> = items
            .iter()
            .map(|(purpose, text)| signature(&signer, *purpose, text))
            .collect();
        Ok(json!({"signatures": made}))
    }

    /// The private key as it is written to its file.
    fn guard(&self, seed: &Seed, who: &str, asks: bool) -> Result<Value, String> {
        if asks {
            let title = format!("New passphrase for the signing key of {who}");
            #[cfg(not(windows))]
            return self.locked(seed, &title);
            #[cfg(windows)]
            {
                let (salt, word) = self.new_passphrase(&title)?;
                let secret = self.for_account(&masked(seed, &word)[..])?;
                return Ok(self.salty(BOTH, &secret, &salt));
            }
        }
        #[cfg(windows)]
        let (guard, secret) = (ACCOUNT, self.for_account(&seed[..])?);
        #[cfg(not(windows))]
        let (guard, secret) = (PLAIN, seed);
        Ok(json!({"guard": guard, "secret": to_base64(&secret[..])}))
    }

    /// Encrypted for the account, and opened again to see that it does: a key
    /// that nobody could use is not made.
    #[cfg(windows)]
    fn for_account(&self, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        let made = self.account.protect(bytes).and_then(|made| {
            match self.account.unprotect(&made, None)?[..] == *bytes {
                true => Ok(made),
                false => Err("Windows gave back another key than it got".into()),
            }
        });
        made.map_err(|why| format!("{why}. No key was made"))
    }

    /// The private key encrypted with a new passphrase alone: whoever knows it
    /// opens the file on any computer.
    fn locked(&self, seed: &Seed, title: &str) -> Result<Value, String> {
        let (salt, word) = self.new_passphrase(title)?;
        Ok(self.salty(PASSPHRASE, &masked(seed, &word)[..], &salt))
    }

    /// The file of a key with a passphrase.
    fn salty(&self, guard: &str, secret: &[u8], salt: &[u8]) -> Value {
        json!({"guard": guard, "secret": to_base64(secret), "salt": to_base64(salt),
            "rounds": self.rounds})
    }

    /// A new passphrase, typed twice: its salt, and what is made of both.
    fn new_passphrase(&self, title: &str) -> Result<([u8; 16], Seed), String> {
        let first = self.ask.passphrase(title)?;
        if first.chars().count() < SHORTEST {
            return Err(format!("a passphrase has {SHORTEST} characters or more"));
        }
        if *self.ask.passphrase("The same passphrase again")? != *first {
            return Err("the two passphrases are not the same".into());
        }
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(|e| format!("no random numbers: {e}"))?;
        Ok((salt, pbkdf2(first.as_bytes(), &salt, self.rounds)))
    }

    /// The file of a key, which nobody else may read.
    fn read(&self, path: &Path) -> Result<Value, String> {
        alone(&self.dir)?;
        alone(path)?;
        let text = Zeroizing::new(
            fs::read_to_string(path).map_err(|e| format!("the key is not in this account: {e}"))?,
        );
        Ok(serde_json::from_str(&text).unwrap_or_default())
    }

    /// The private key out of its file. `what` is said where a person is asked.
    fn unlocked(&self, file: &Value, what: &str) -> Result<Seed, String> {
        let bytes = |key: &str| file[key].as_str().and_then(base64).map(Zeroizing::new);
        let secret = bytes("secret").ok_or("the key's file is damaged")?;
        let seed = |bytes: &[u8]| -> Result<Seed, String> {
            let mut seed = Zeroizing::new([0; 32]);
            if bytes.len() != seed.len() {
                return Err("the key's file is damaged".into());
            }
            seed.copy_from_slice(bytes);
            Ok(seed)
        };
        match file["guard"].as_str() {
            #[cfg(windows)]
            Some(ACCOUNT) => seed(&self.account.unprotect(&secret, None)?),
            #[cfg(windows)]
            Some(PROMPT) => match self.account.unprotect(&secret, Some(what)) {
                Err(why) if why != super::windows::SAID_NO => Err(format!("{why}. {PROMPT_GONE}")),
                open => seed(&open?),
            },
            #[cfg(not(windows))]
            Some(PLAIN) => seed(&secret),
            #[cfg(windows)]
            Some(BOTH) => {
                // Where the account does not open it no passphrase does.
                let inner = self.account.unprotect(&secret, None);
                let inner = inner.map_err(|why| format!("{why}. {ELSEWHERE}"))?;
                self.unmasked(file, &seed(&inner)?, what)
            }
            Some(PASSPHRASE) => self.unmasked(file, &seed(&secret)?, what),
            _ => Err("this system does not know how the key is kept".into()),
        }
    }

    /// The private key out of what a passphrase encrypted, which is asked for.
    fn unmasked(&self, file: &Value, kept: &Seed, what: &str) -> Result<Seed, String> {
        // A damaged file is said before anybody types.
        salted(file)?;
        let typed = self.ask.passphrase(what)?;
        let open = masked(kept, &stretched(file, &typed)?);
        // Only the right passphrase gives the key of this file.
        let key = Public::Ed25519(SigningKey::from_bytes(&open).verifying_key());
        match file["public"] == key.line() {
            true => Ok(open),
            false => Err("that is not the passphrase".into()),
        }
    }
}

/// The file that a request names.
fn named(request: &Value) -> Result<&Path, String> {
    let file = request["file"].as_str();
    Ok(Path::new(file.ok_or("the file's name is no text")?))
}

fn reader(line: &Value) -> Result<seal::Public, String> {
    seal::Public::parse(line.as_str().unwrap_or_default())
}

fn set(request: &Value) -> Result<Set, String> {
    serde_json::from_value(request["set"].clone()).map_err(|_| no_request())
}

/// What is bound to the ledger's recovery key: the public half that stands
/// beside it in its file.
fn beside(public: &seal::Public) -> Vec<u8> {
    format!("aeon-ledger-recovery/1\n{}", public.line()).into_bytes()
}

/// Whether a new file for a key can be where a person wants it: not in the
/// state dir `state`, with which it would be `gone`, and not over another file.
pub(crate) fn outside(
    file: &Path,
    state: Option<&Path>,
    what: &str,
    gone: &str,
) -> Result<(), String> {
    let folder = match file.parent().map(fs::canonicalize) {
        Some(Ok(folder)) => folder,
        _ => return Err(format!("the folder for the {what} is not there")),
    };
    let state = state.and_then(|root| root.canonicalize().ok());
    if state.is_some_and(|state| folder.starts_with(state)) {
        return Err(format!(
            "the {what} does not go into Aeon's own folder: it would be {gone} with it. \
             Name a file elsewhere, for example on a USB stick"
        ));
    }
    match file.exists() {
        true => Err("there is a file of this name already: it is not overwritten".into()),
        false => Ok(()),
    }
}

fn signature(key: &SigningKey, purpose: Purpose, text: &str) -> String {
    let made = key.sign(&message(purpose, text));
    write(Method::Ed25519, &made.to_bytes())
}

/// What a new key says about itself, to be signed with it.
fn about_itself(first: &mut Map<String, Value>, key: &Public) -> Result<String, String> {
    first.insert("key".into(), key.line().into());
    first.insert("signer".into(), key.fingerprint().into());
    crate::canonical::to_string(first).map_err(|e| e.to_string())
}

/// Which key it is: whose, its fingerprint and where it lies.
pub(super) fn naming(who: &str, key: &Public, keeping: &str) -> String {
    // Notes of an older Aeon do not say whose own key it is.
    let who = match who {
        "" => String::new(),
        who => format!(" of {}", crate::identity::visible(who)),
    };
    let kept = if keeping == RECOVERY {
        keeping.into()
    } else {
        kept(keeping)
    };
    format!("Key{who}, {} ({kept})", key.fingerprint())
}

/// What the person is asked: with which key, and every statement in words,
/// not in what the calling process says about it.
pub(super) fn saying(head: &str, items: &[(Purpose, &str)]) -> String {
    let lines: Vec<_> = items
        .iter()
        .map(|(purpose, text)| match purpose {
            Purpose::Record => format!("ledger record {}", crate::identity::visible(text)),
            Purpose::Statement => crate::identity::saying(text),
            Purpose::Command => format!("command to Aeon {}", crate::identity::visible(text)),
        })
        .collect();
    format!("{head}. Sign: {}", lines.join("; "))
}

/// The salt and the rounds of a passphrase, as a key's file names them.
fn salted(file: &Value) -> Result<(Vec<u8>, u32), String> {
    let salt = file["salt"].as_str().and_then(base64);
    let rounds = file["rounds"].as_u64().and_then(|n| u32::try_from(n).ok());
    let rounds = rounds.filter(|n| (1..=ROUNDS).contains(n));
    salt.zip(rounds)
        .ok_or_else(|| "the key's file is damaged".into())
}

/// What a typed passphrase makes with those.
fn stretched(file: &Value, typed: &str) -> Result<Seed, String> {
    let (salt, rounds) = salted(file)?;
    Ok(pbkdf2(typed.as_bytes(), &salt, rounds))
}

/// The key and what a passphrase made over each other: done twice it gives
/// the key again. A salt is used for one key only.
pub(super) fn masked(seed: &Seed, word: &Seed) -> Seed {
    let mut out = word.clone();
    for (to, from) in out.iter_mut().zip(seed.iter()) {
        *to ^= from;
    }
    out
}

/// The first block of PBKDF2 with HMAC-SHA256.
pub(super) fn pbkdf2(passphrase: &[u8], salt: &[u8], rounds: u32) -> Seed {
    let Ok(mac) = Hmac::<Sha256>::new_from_slice(passphrase) else {
        unreachable!("HMAC takes a key of any length");
    };
    let round = |data: &[&[u8]]| -> [u8; 32] {
        let mut mac = mac.clone();
        data.iter().for_each(|part| mac.update(part));
        mac.finalize().into_bytes().into()
    };
    let mut last = Zeroizing::new(round(&[salt, &1u32.to_be_bytes()]));
    let mut out = last.clone();
    for _ in 1..rounds {
        *last = round(&[&last[..]]);
        for (to, from) in out.iter_mut().zip(last.iter()) {
            *to ^= from;
        }
    }
    out
}

/// The terminal, also when the standard input is something else.
struct Terminal;

impl Ask for Terminal {
    fn passphrase(&self, title: &str) -> Result<Zeroizing<String>, String> {
        use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
        struct Raw;
        impl Drop for Raw {
            fn drop(&mut self) {
                let _ = disable_raw_mode();
                eprintln!();
            }
        }
        let nowhere = |_| "there is no terminal to ask for the passphrase on".to_owned();
        #[cfg(windows)]
        let mut keys = super::windows::Console::open().map_err(nowhere)?;
        #[cfg(unix)]
        let mut keys = fs::File::open("/dev/tty").map_err(nowhere)?;
        eprint!("{}\nPassphrase: ", title.replace(char::is_control, " "));
        enable_raw_mode().map_err(nowhere)?;
        let _raw = Raw;
        typed(&mut keys)
    }
}

/// Read keys until Enter. Escape and Ctrl+C end it without a passphrase.
pub(super) fn typed(keys: &mut impl Read) -> Result<Zeroizing<String>, String> {
    // Never moved to a larger place, which would leave a copy behind.
    let mut typed = Zeroizing::new(Vec::<u8>::with_capacity(1024));
    let mut overflow = false;
    loop {
        let mut key = Zeroizing::new([0]);
        let read = keys.read(&mut key[..]).map_err(|e| e.to_string())?;
        match key[0] {
            _ if read == 0 => return Err("not signed".into()),
            b'\r' | b'\n' => break,
            3 | 4 | 27 => return Err("not signed".into()),
            8 | 127 => {
                // A whole letter, however many bytes it has.
                while typed.pop().is_some_and(|b| b & 0xc0 == 0x80) {}
            }
            b if b >= 32 && typed.len() < 1024 => typed.push(b),
            // Consume through Enter even on overflow. No suffix should be
            // left in the terminal for the caller.
            b if b >= 32 => overflow = true,
            _ => {}
        }
    }
    if overflow {
        return Err("the passphrase exceeds 1024 bytes".into());
    }
    let text = std::str::from_utf8(&typed).map_err(|_| "the passphrase is no text")?;
    let mut out = String::with_capacity(text.len());
    out.push_str(text);
    Ok(Zeroizing::new(out))
}

/// Make the folder of the keys, for this account alone.
pub(super) fn private_folder(dir: &Path) -> Result<(), String> {
    let failed = |e: io::Error| format!("the folder of the keys: {e}");
    if dir.is_dir() {
        return alone(dir);
    }
    if let Some(root) = dir.parent() {
        fs::create_dir_all(root).map_err(failed)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let made = fs::DirBuilder::new().mode(0o700).create(dir);
        made.map_err(failed)?;
    }
    #[cfg(windows)]
    super::windows::private_dir(dir).map_err(failed)?;
    // A drive that keeps no rights shows here.
    alone(dir)
}

fn new_file(path: &Path, text: &str) -> Result<(), String> {
    #[cfg(unix)]
    let made = super::private_new(path);
    // Here the folder keeps others out.
    #[cfg(windows)]
    let made = fs::File::create_new(path);
    written(made, text)
}

fn written(made: io::Result<fs::File>, text: &str) -> Result<(), String> {
    let write = |mut f: fs::File| f.write_all(text.as_bytes()).and_then(|()| f.sync_all());
    made.and_then(write)
        .map_err(|e| format!("the key's file: {e}"))
}

/// Write a key that nothing encrypts to a new file, which only this account
/// may read. Where the drive keeps no rights, nothing is written.
pub(crate) fn private_file(path: &Path, text: &str) -> Result<(), String> {
    let failed = |e: io::Error| format!("the key's file: {e}");
    let mut file = super::private_new(path).map_err(failed)?;
    let done = mine_alone(&file).and_then(|()| {
        let written = file.write_all(text.as_bytes());
        written.and_then(|()| file.sync_all()).map_err(failed)
    });
    if done.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    done
}

/// Open such a file, unless others may read it.
pub(crate) fn private_open(path: &Path) -> Result<fs::File, String> {
    let failed = |e: io::Error| format!("the key's file: {e}");
    // Opening a pipe would wait for whoever writes to it.
    if !fs::metadata(path).map_err(failed)?.is_file() {
        return Err("the key's file is no ordinary file".into());
    }
    let file = fs::File::open(path).map_err(failed)?;
    mine_alone(&file)?;
    Ok(file)
}

/// Whether nobody but this account and the administrators may read `file`.
fn mine_alone(file: &fs::File) -> Result<(), String> {
    let failed = |e: io::Error| format!("the key's file: {e}");
    #[cfg(unix)]
    let others = {
        use std::os::unix::fs::MetadataExt;
        file.metadata().map_err(failed)?.mode() & 0o077 != 0
    };
    #[cfg(windows)]
    let others = super::windows::others_may_read(file).map_err(failed)?;
    match others {
        true => Err(
            "others may read the key's file, or its drive keeps no rights: it is not used".into(),
        ),
        false => Ok(()),
    }
}

/// Whether only this account may open `path`. On Windows the rights that the
/// file and its folder were made with do that, and nothing looks at them again.
fn alone(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta =
            fs::metadata(path).map_err(|e| format!("the key is not in this account: {e}"))?;
        if meta.mode() & 0o077 != 0 {
            let want = if meta.is_dir() { "0700" } else { "0600" };
            return Err(format!(
                "others may open the {} of the keys, so that it is not used: it has the rights {:04o}, not {want}",
                if meta.is_dir() { "folder" } else { "file" },
                meta.mode() & 0o7777
            ));
        }
    }
    #[cfg(windows)]
    let _ = path;
    Ok(())
}
