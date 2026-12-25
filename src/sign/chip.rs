// SPDX-License-Identifier: BSD-3-Clause
//! Keys in the computer's security chip (TPM), which makes them and never
//! gives them out. Windows keeps them through its own key store
//! ([`super::platform`]), Linux through the kernel's resource manager
//! ([`super::tpm2`]). A chip is used only in the process of a key
//! ([`super::keeper`]).
//!
//! A TPM 1.2 is used under Windows only. Under Linux its keys would need
//! ownership of the chip, the whole device for one program, and sessions
//! that prove a password with SHA-1, all written by hand here and tried on no
//! chip: that is worse than the software key it would replace.

use super::Public;
use serde_json::{Map, Value, json};
use std::fs::{File, TryLockError};
use std::io::{Read, Seek, Write};
use std::path::Path;

pub(super) const LOCKED: &str = "the security chip is locked after wrong passphrases or PINs. It \
     opens again by itself after a while, often some hours";
pub(super) const GONE: &str = "the security chip does not know this key any more: it was cleared or \
     exchanged, or the system was set up anew. Nothing was signed, and no other key takes its \
     place by itself: the administrator gets a new one with aeon identity recover --file FILE, \
     others are retired and made again";
pub(super) const FULL: &str = "the security chip has no room for this now: close other programs \
     that use it, or remove keys in it that nobody needs";
pub(super) const BUSY: &str = "the security chip is busy: try again in a moment";
pub(super) const ONLY_SHA1: &str = "the security chip signs only with SHA-1, which can be forged: \
     it is not used for signing";
#[cfg(any(target_os = "linux", test))]
const NO_1_2: &str = "the security chip is a TPM 1.2, which Aeon uses under Windows only";
pub(super) const ABSENT: &str =
    "this computer has no security chip, or it is switched off in the firmware";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum State {
    Ready,
    /// It signs, but not with a key that has a passphrase.
    Locked,
    Absent,
    Off,
    NoRight,
    /// It can't do what a signature needs.
    Unfit,
    #[default]
    Failed,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Locked => "locked",
            Self::Absent => "absent",
            Self::Off => "off",
            Self::NoRight => "no-right",
            Self::Unfit => "unfit",
            Self::Failed => "failed",
        }
    }
}

/// What chip there is.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Found {
    /// `2.0` or `1.2`, empty when nobody knows.
    pub version: String,
    /// The letters by which the TCG knows its maker.
    pub maker: String,
    pub state: State,
    /// Why it can't be used now, or not at all.
    pub why: String,
}

impl Found {
    pub fn not(state: State, why: &str) -> Self {
        Self {
            state,
            why: why.into(),
            ..Self::default()
        }
    }

    /// The kind of the keys it makes for Aeon.
    fn keys(&self) -> Option<&'static str> {
        let works = matches!(self.state, State::Ready | State::Locked);
        works.then_some(match self.version.as_str() {
            "1.2" => "RSA 2048 bits, signatures with SHA-256",
            _ => "ECDSA P-256, signatures with SHA-256",
        })
    }

    pub fn json(&self) -> Value {
        let known = |text: &str| (!text.is_empty()).then(|| text.to_owned());
        json!({"state": self.state.name(), "version": known(&self.version),
            "maker": known(&self.maker), "keys": self.keys(), "why": known(&self.why)})
    }
}

/// A key to be made. Each system needs a part of it.
#[allow(dead_code)]
pub(super) struct Order<'a> {
    pub who: &'a str,
    /// What Aeon calls it where the system keeps names.
    pub label: &'a str,
    /// It is used only with a word of its person.
    pub asks: bool,
    /// What the key opens with where Aeon asks for the passphrase itself,
    /// empty where the system does or nobody is asked.
    pub password: &'a [u8],
}

/// What Aeon keeps of a new key: its public half, the computer's own label
/// for it, and what else is needed to find it again.
#[derive(Debug, PartialEq)]
pub(super) struct Made {
    pub key: Public,
    pub label: String,
    pub kept: Map<String, Value>,
}

pub(super) trait Chip {
    /// Ask what it can do. Nothing is made.
    fn look(&self) -> Found;

    /// Whether the system asks the person itself, in a window of its own.
    fn prompts(&self) -> bool;

    fn make(&self, new: &Order) -> Result<Made, String>;

    /// Sign the SHA-256 digests with the key `of` whose file is `file`.
    /// `says` is what the person is told where the system asks.
    fn sign(
        &self,
        of: &Public,
        file: &Value,
        password: &[u8],
        says: &str,
        digests: &[[u8; 32]],
    ) -> Result<Vec<Vec<u8>>, String>;

    /// Delete the key with this label, when it is there.
    fn withdraw(&self, label: &str) -> Result<(), String>;
}

/// Where nothing is known about chips, and in unit tests.
#[cfg(any(test, not(any(windows, target_os = "linux"))))]
pub(super) struct Nowhere;

#[cfg(any(test, not(any(windows, target_os = "linux"))))]
impl Chip for Nowhere {
    fn look(&self) -> Found {
        Found::not(State::Absent, ABSENT)
    }

    fn prompts(&self) -> bool {
        false
    }

    fn make(&self, _: &Order) -> Result<Made, String> {
        Err(ABSENT.into())
    }

    fn sign(
        &self,
        _: &Public,
        _: &Value,
        _: &[u8],
        _: &str,
        _: &[[u8; 32]],
    ) -> Result<Vec<Vec<u8>>, String> {
        Err(ABSENT.into())
    }

    fn withdraw(&self, _: &str) -> Result<(), String> {
        Err(ABSENT.into())
    }
}

/// The chip of this computer. No unit test gets it.
pub(super) fn system() -> Box<dyn Chip> {
    #[cfg(all(windows, not(test)))]
    return Box::new(super::platform::Platform(super::ncrypt::Windows));
    #[cfg(all(target_os = "linux", not(test)))]
    return Box::new(Linux(open));
    #[cfg(any(test, not(any(windows, target_os = "linux"))))]
    Box::new(Nowhere)
}

/// A TPM 2.0 behind a device that is opened anew for each piece of work.
#[cfg(any(target_os = "linux", test))]
pub(super) struct Linux<F>(pub F);

#[cfg(any(target_os = "linux", test))]
impl<T: super::tpm2::Talk, F: Fn() -> Result<T, Found>> Linux<F> {
    fn open(&self) -> Result<T, String> {
        (self.0)().map_err(|found| found.why)
    }
}

#[cfg(any(target_os = "linux", test))]
impl<T: super::tpm2::Talk, F: Fn() -> Result<T, Found>> Chip for Linux<F> {
    fn look(&self) -> Found {
        match (self.0)() {
            Ok(mut chip) => super::tpm2::look(&mut chip),
            Err(found) => found,
        }
    }

    fn prompts(&self) -> bool {
        false
    }

    fn make(&self, new: &Order) -> Result<Made, String> {
        if new.asks == new.password.is_empty() {
            return Err("a key that asks needs a passphrase".into());
        }
        let (key, wrapped) = super::tpm2::make(&mut self.open()?, new.password)?;
        let mut kept = Map::new();
        for (name, bytes) in [
            ("tpm_private", &wrapped.private),
            ("tpm_public", &wrapped.public),
        ] {
            kept.insert(name.into(), super::to_base64(bytes).into());
        }
        Ok(Made {
            key,
            label: wrapped.name(),
            kept,
        })
    }

    fn sign(
        &self,
        _: &Public,
        file: &Value,
        password: &[u8],
        _: &str,
        digests: &[[u8; 32]],
    ) -> Result<Vec<Vec<u8>>, String> {
        let part = |name: &str| {
            let bytes = file[name].as_str().and_then(super::base64);
            bytes.ok_or("the key's file is damaged")
        };
        let key = super::tpm2::Wrapped {
            private: part("tpm_private")?,
            public: part("tpm_public")?,
        };
        super::tpm2::sign(&mut self.open()?, &key, password, digests)
    }

    /// The chip keeps nothing of a key: without its file it is gone.
    fn withdraw(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// The kernel's resource manager: programs do not meet in the chip.
#[cfg(target_os = "linux")]
const DEVICE: &str = "/dev/tpmrm0";

#[cfg(target_os = "linux")]
#[cfg_attr(test, allow(dead_code))]
fn open() -> Result<File, Found> {
    let open = File::options().read(true).write(true).open(DEVICE);
    open.map_err(|e| {
        let class = Path::new("/sys/class/tpm/tpm0");
        let version = std::fs::read_to_string(class.join("tpm_version_major"));
        // An older kernel does not say it.
        let version = version.unwrap_or_else(|_| "?".into());
        unopened(&e, class.exists().then_some(version.trim()))
    })
}

/// Why the device did not open. `chip` is the version of the chip that the
/// kernel knows.
#[cfg(any(target_os = "linux", test))]
pub(super) fn unopened(e: &std::io::Error, chip: Option<&str>) -> Found {
    use std::io::ErrorKind;
    let version = match chip {
        Some("1") => "1.2",
        Some("2") => "2.0",
        _ => "",
    };
    let (state, why) = match (e.kind(), chip) {
        (_, Some("1")) => (State::Unfit, NO_1_2.to_owned()),
        (ErrorKind::PermissionDenied, _) => (
            State::NoRight,
            "this account has no right to the security chip: who administers this computer can \
             add it to the group of /dev/tpmrm0, often `tss`"
                .into(),
        ),
        (ErrorKind::NotFound, None) => (State::Absent, ABSENT.into()),
        (ErrorKind::NotFound, Some(_)) => (
            State::Failed,
            "the kernel knows a security chip, but offers no /dev/tpmrm0: it is a TPM 1.2, or the \
             kernel is older than 4.12"
                .into(),
        ),
        _ => (State::Failed, format!("the security chip: {e}")),
    };
    Found {
        version: version.into(),
        ..Found::not(state, &why)
    }
}

#[cfg(target_os = "linux")]
impl super::tpm2::Talk for File {
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, String> {
        let failed = |e: std::io::Error| format!("the security chip: {e}");
        // One command is one write, one reply one read.
        let sent = self.write(command).map_err(failed)?;
        if sent != command.len() {
            return Err("the security chip took half a command".into());
        }
        let mut out = vec![0; super::tpm2::LONGEST];
        let len = self.read(&mut out).map_err(failed)?;
        out.truncate(len);
        Ok(out)
    }
}

/// All labels of Aeon begin so. No other key is ever deleted.
pub(super) const LABEL: &str = "Aeon ";

/// The key that is being made: a note of its label, there before the key is
/// and until its own files are. When Aeon stops in between, the next one
/// finds the note and deletes the key. Locked for as long as that takes.
pub(super) struct Begun(File);

fn noted(e: std::io::Error) -> String {
    format!("the note of the new key: {e}")
}

impl Begun {
    /// `known`: whether a key has its files. The label for a new one, and
    /// what was cleared away before, for the person.
    pub fn new(
        dir: &Path,
        who: &str,
        chip: &dyn Chip,
        known: impl Fn(&str) -> bool,
    ) -> Result<(Self, String, Option<String>), String> {
        let mut open = File::options();
        let open = open.read(true).write(true).create(true).truncate(false);
        let mut file = open.open(dir.join("chip.begun")).map_err(noted)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err("another key is being made in the security chip: wait for it".into());
            }
            Err(TryLockError::Error(e)) => return Err(noted(e)),
        }
        let mut old = Vec::new();
        Read::take(&mut file, 1024)
            .read_to_end(&mut old)
            .map_err(noted)?;
        let old = String::from_utf8(old).unwrap_or_default();
        let mut said = None;
        if old.starts_with(LABEL) && !known(&old) {
            let shown = crate::identity::visible(&old);
            chip.withdraw(&old).map_err(|why| {
                format!("the key \"{shown}\" was begun before and never finished, and is still in the security chip: {why}")
            })?;
            said = Some(format!(
                "the key \"{shown}\" was begun before and never finished: nobody ever had it, and it is gone now"
            ));
        }
        let mut word = [0; 4];
        getrandom::fill(&mut word).map_err(|e| format!("no random numbers: {e}"))?;
        let plain = |c: char| match c.is_alphanumeric() || " ._-@+".contains(c) {
            true => c,
            false => '_',
        };
        let who: String = who.chars().take(64).map(plain).collect();
        let label = format!("{LABEL}{who} {:08x}", u32::from_be_bytes(word));
        let mut begun = Self(file);
        begun.write(&label).map_err(noted)?;
        Ok((begun, label, said))
    }

    fn write(&mut self, text: &str) -> std::io::Result<()> {
        self.0.set_len(0)?;
        self.0.rewind()?;
        self.0.write_all(text.as_bytes())?;
        self.0.sync_all()
    }

    /// Its files are there, or the key is not.
    pub fn done(mut self) {
        let _ = self.write("");
    }
}

/// The state of a chip that could not be asked.
const NO_ANSWER: &str = "no-answer";

/// Such a chip, by what was said in place of an answer.
pub(crate) fn silent(why: String) -> Value {
    // No key was asked.
    let why = match why == super::keys::LATE {
        true => "the security chip did not answer in time".to_owned(),
        false => why,
    };
    json!({"state": NO_ANSWER, "version": null, "maker": null, "keys": null, "why": why})
}

/// What `aeon doctor` says of a chip.
pub(crate) fn describe(chip: &Value) -> String {
    let get = |key: &str| chip[key].as_str();
    let mut out = String::from("security chip: ");
    out += &match (get("version"), get("maker")) {
        (Some(version), Some(maker)) => format!("TPM {version} (maker {maker}), "),
        (Some(version), None) => format!("TPM {version}, "),
        _ => String::new(),
    };
    out += get("state").unwrap_or("failed");
    for (word, key) in [
        ("\n  it is used for keys of the kind ", "keys"),
        ("\n  ", "why"),
    ] {
        if let Some(text) = get(key) {
            out += word;
            out += text;
        }
    }
    out += match get("state") {
        Some("ready") => "\nnew keys are made in the chip",
        Some("locked") => {
            "\nnew keys of persons wait until it opens; --keep software makes one without it"
        }
        Some(NO_ANSWER) => "\n--keep software makes a new key without asking the chip",
        _ => "\nnew keys are software keys",
    };
    out
}
