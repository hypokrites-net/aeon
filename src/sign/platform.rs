// SPDX-License-Identifier: BSD-3-Clause
//! Keys in the security chip under Windows: what is asked of its key store
//! (the Microsoft Platform Crypto Provider), and what its answers have to be.
//! The calls themselves are in [`super::ncrypt`].
//!
//! With a TPM 2.0 a key is ECDSA P-256, with a TPM 1.2 RSA with 2048 bits;
//! what is signed is a SHA-256 in both. Windows itself asks a person at each
//! use, and shows them the key's name and what it is for.

use super::chip::{
    ABSENT, BUSY, Chip, FULL, Found, GONE, LABEL, LOCKED, Made, ONLY_SHA1, Order, State,
};
use super::{Public, tpm2};
use serde_json::{Map, Value};

/// A property of a new key.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Set {
    Number(&'static str, u32),
    /// Windows asks the person: with these flags, title, name and text.
    Prompt(u32, String, String, String),
}

/// How a key signs.
#[derive(Debug, PartialEq)]
pub(super) struct How<'a> {
    /// PKCS#1 v1.5 with SHA-256, else as the key itself says.
    pub rsa: bool,
    /// What Windows tells the person. None: it must not ask.
    pub says: Option<&'a str>,
}

/// The calls that are made. An error is the code that Windows gave.
pub(super) trait Store {
    /// The version of the chip: 1 is 1.2, 2 is 2.0.
    fn version(&self) -> Result<u32, u32>;
    /// A connection to the chip itself.
    fn chip(&self) -> Result<Box<dyn tpm2::Talk>, u32>;
    /// Whether the provider keeps keys in hardware.
    fn hardware(&self) -> Result<bool, u32>;
    /// Never over a key that is there.
    fn create(&self, algorithm: &str, label: &str, set: &[Set]) -> Result<(), u32>;
    /// The first number of a property of a key.
    fn number(&self, label: &str, property: &str) -> Result<u32, u32>;
    fn public(&self, label: &str, form: &str) -> Result<Vec<u8>, u32>;
    fn sign(&self, label: &str, how: &How, digests: &[[u8; 32]]) -> Result<Vec<Vec<u8>>, u32>;
    fn delete(&self, label: &str) -> Result<(), u32>;
}

pub(super) const LENGTH: &str = "Length";
pub(super) const EXPORT: &str = "Export Policy";
pub(super) const USAGE: &str = "Key Usage";
pub(super) const PROMPT: &str = "UI Policy";
const SIGNING: u32 = 2;
/// NCRYPT_UI_FORCE_HIGH_PROTECTION_FLAG: the key opens only with a word of
/// its person, which the chip itself checks.
const PROTECT: u32 = 2;

/// Not there.
const MISSING: [u32; 3] = [0x8009_0016, 0x8009_000d, 0x8009_0011];
/// It knows no such way to sign.
const NO_WAY: [u32; 3] = [0x8009_0008, 0x8009_0029, 0x8029_0405];
const SAID_NO: [u32; 3] = [0x8009_0036, 0x8010_006e, 0x8007_04c7];

/// A code of Windows in words.
pub(super) fn say(code: u32) -> String {
    match code {
        c if SAID_NO.contains(&c) => "not signed".into(),
        c if MISSING.contains(&c) => GONE.into(),
        // A key of another chip, or from before it was cleared.
        0x8029_040e => GONE.into(),
        // A TPM 1.2 after wrong passwords.
        0x8028_0803 => LOCKED.into(),
        0x8009_0023 | 0x8028_400a => FULL.into(),
        0x8028_4009 | 0x8028_400b => BUSY.into(),
        0x8028_0006 | 0x8028_0007 => tpm2::say(0x120),
        0x8009_0030 | 0x8029_0401 | 0x8028_4016 => {
            "the security chip is not ready: Windows has not set it up yet".into()
        }
        0x8009_0022 | 0x8009_002e => "the key asks its person, and here nobody may be asked".into(),
        0x8009_0033 | 0x8029_0408 => tpm2::say(0x8e),
        // The codes of a TPM 2.0 itself.
        c if c >> 16 == 0x8028 && c & 0xffff >= 0x80 && c & 0xf000 == 0 => tpm2::say(c & 0xfff),
        c => format!("Windows says no for the security chip, with the code {c:#010x}"),
    }
}

/// What Windows says of the chip when it can't be asked itself.
fn unknown(code: u32) -> Found {
    let (state, why) = match code {
        0x8028_400f | 0x8009_0035 => {
            return Found::not(State::Absent, ABSENT);
        }
        0x8028_4008 | 0x8028_4010 => (
            State::Off,
            "the service of Windows for the security chip does not run".into(),
        ),
        0x8028_0006 | 0x8028_0007 => (State::Off, say(code)),
        0x8028_4012 => (
            State::NoRight,
            "this account has no right to the security chip".into(),
        ),
        _ => (State::Failed, say(code)),
    };
    Found::not(state, &why)
}

/// The key in what Windows exports of its public half.
pub(super) fn exported(blob: &[u8]) -> Result<Public, String> {
    let damaged = || "the security chip's answer is damaged: it is not used".to_owned();
    let number = |at: usize| -> Option<usize> {
        let bytes = blob.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
    };
    let (Some(magic), Some(len)) = (blob.get(..4), number(4)) else {
        return Err(damaged());
    };
    match magic {
        // The two numbers of the point, and nothing behind them.
        b"ECS1" if len == 32 => {
            let point = [&[4], &blob[8..]].concat();
            let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&point);
            key.map(Public::P256).map_err(|_| damaged())
        }
        b"RSA1" => {
            let (e, n) = number(8).zip(number(12)).ok_or_else(damaged)?;
            // Without the two primes, which would be the private half.
            if len != 2048 || n != 256 || !(1..=8).contains(&e) || blob.len() != 24 + e + n {
                return Err(damaged());
            }
            let (e, n) = blob[24..].split_at(e);
            Public::rsa(n, e)
        }
        _ => Err(damaged()),
    }
}

pub(super) struct Platform<S>(pub S);

impl<S: Store> Platform<S> {
    fn public(&self, label: &str, rsa: bool) -> Result<Public, String> {
        let form = if rsa {
            "RSAPUBLICBLOB"
        } else {
            "ECCPUBLICBLOB"
        };
        exported(&self.0.public(label, form).map_err(say)?)
    }

    /// Whether the new key is what was asked for.
    fn check(&self, new: &Order, rsa: bool) -> Result<Public, String> {
        let number = |property| self.0.number(new.label, property).map_err(say);
        if number(EXPORT)? != 0 {
            return Err("the security chip made a key that can be copied: it is not used".into());
        }
        // A key without a prompt has no such property.
        if new.asks && self.0.number(new.label, PROMPT).unwrap_or(0) & PROTECT == 0 {
            return Err(
                "Windows would not ask before this key is used: it is not used. \
                 --keep software makes one with a passphrase"
                    .into(),
            );
        }
        self.public(new.label, rsa)
    }
}

impl<S: Store> Chip for Platform<S> {
    fn look(&self) -> Found {
        let version = match self.0.version() {
            Ok(version) => version,
            Err(code) => return unknown(code),
        };
        let mut found = match (version, self.0.chip()) {
            (2, Ok(mut chip)) => tpm2::look(&mut *chip),
            // It is asked only through the key store then.
            (1 | 2, _) => Found {
                version: if version == 1 { "1.2" } else { "2.0" }.into(),
                ..Found::not(State::Ready, "")
            },
            _ => return Found::not(State::Failed, "Windows does not know this security chip"),
        };
        if matches!(found.state, State::Ready | State::Locked) {
            let not = match self.0.hardware() {
                Ok(true) => return found,
                Ok(false) => "Windows would keep the keys outside of the security chip".into(),
                Err(code) => say(code),
            };
            (found.state, found.why) = (State::Failed, not);
        }
        found
    }

    fn prompts(&self) -> bool {
        true
    }

    fn make(&self, new: &Order) -> Result<Made, String> {
        let rsa = self.0.version().map_err(|code| unknown(code).why)? == 1;
        let mut set = vec![Set::Number(EXPORT, 0), Set::Number(USAGE, SIGNING)];
        if rsa {
            set.push(Set::Number(LENGTH, 2048));
        }
        if new.asks {
            set.push(Set::Prompt(
                PROTECT,
                "A new signing key for Aeon".into(),
                new.label.into(),
                format!("The signing key of {} for Aeon", new.who),
            ));
        }
        let algorithm = if rsa { "RSA" } else { "ECDSA_P256" };
        let made = self.0.create(algorithm, new.label, &set);
        made.map_err(|code| match say(code) {
            why if MISSING.contains(&code) => format!("no key was made: {why}"),
            why => why,
        })?;
        let key = self.check(new, rsa)?;
        Ok(Made {
            key,
            label: new.label.into(),
            kept: Map::new(),
        })
    }

    fn sign(
        &self,
        of: &Public,
        file: &Value,
        _: &[u8],
        says: &str,
        digests: &[[u8; 32]],
    ) -> Result<Vec<Vec<u8>>, String> {
        let label = file["label"].as_str().unwrap_or_default();
        let rsa = matches!(of, Public::Rsa(_));
        if self.public(label, rsa)? != *of {
            return Err("the security chip has another key with this label: it is not used".into());
        }
        let how = How {
            rsa,
            says: (file["asks"] != false).then_some(says),
        };
        self.0
            .sign(label, &how, digests)
            .map_err(|code| match rsa && NO_WAY.contains(&code) {
                true => ONLY_SHA1.into(),
                false => say(code),
            })
    }

    fn withdraw(&self, label: &str) -> Result<(), String> {
        if !label.starts_with(LABEL) {
            return Err("this is no key of Aeon: it is not deleted".into());
        }
        match self.0.delete(label) {
            Err(code) if !MISSING.contains(&code) => Err(format!(
                "the key {label:?} is still in the security chip: {}",
                say(code)
            )),
            _ => Ok(()),
        }
    }
}
