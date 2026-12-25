// SPDX-License-Identifier: BSD-3-Clause
//! Locking a text so that only a reader opens it: single-shot HPKE (RFC 9180)
//! in its base mode with X25519, HKDF-SHA256 and ChaCha20-Poly1305.
//!
//! Whoever has the public half of a key locks with it, and needs no secret for
//! that; the private half opens. Every text gets a key of its own, made for it
//! alone, so that no nonce is used twice. What a text is locked for
//! ([`Use`]) and where it stands ([`Place`]) are bound to it: a text that was
//! moved to another place, or is given out as something else, does not open.
//!
//! Locking says nothing about who locked. That is what signatures are for
//! ([`crate::sign`]), and a key here never signs.
//!
//! Who may read, and the keys of the readers: [`readers`].

pub mod readers;
#[cfg(test)]
mod tests;

use crate::sign::{base64, to_base64};
use chacha20poly1305::aead::{Aead as _, KeyInit, Payload};
use hpke::rand_core::{Infallible, TryCryptoRng, TryRng};
use hpke::{Deserializable, Kem as _, OpModeR, OpModeS, Serializable};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fmt;
use zeroize::Zeroizing;

type Kem = hpke::kem::X25519HkdfSha256;
type Kdf = hpke::kdf::HkdfSha256;
type Cipher = hpke::aead::ChaCha20Poly1305;

/// How a text is locked. Every locked text names it, as signatures do.
pub const METHOD: &str = "hpke-x25519-sha256-chacha20poly1305";
/// The kind of a public key.
const PUBLIC: &str = "x25519";
/// What a private one starts with where it is written down at all. The filter
/// for secrets knows it ([`crate::secrets`]).
const PRIVATE: &str = "AEON-READER-KEY-";
/// A record is filled to a multiple of this, so that its length says little.
const STEP: usize = 512;
/// The length of a key, and of the public half that stands before every
/// locked text.
const KEY: usize = 32;

/// 32 bytes that nobody else may know. They stay in one place and are wiped
/// there.
pub(crate) type Secret = Zeroizing<[u8; KEY]>;

pub(crate) fn random() -> Result<Secret, String> {
    let mut bytes = Zeroizing::new([0; KEY]);
    getrandom::fill(&mut bytes[..]).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(bytes)
}

/// The half of a key that locks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Public([u8; KEY]);

impl Public {
    /// `x25519 BASE64`, as [`Public::line`] writes it. A private key given by
    /// mistake is refused.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.contains(PRIVATE) || text.contains("PRIVATE KEY") {
            return Err(
                "this is a private key: give only its public half. Nothing was kept".into(),
            );
        }
        let data = text.strip_prefix(PUBLIC).and_then(|t| t.strip_prefix(' '));
        let Some(data) = data else {
            return Err(format!(
                "expected the public half of a reader's key, `{PUBLIC} ...`"
            ));
        };
        let bytes = base64(data).and_then(|b| b.try_into().ok());
        bytes
            .map(Self)
            .ok_or_else(|| "the public key is damaged".into())
    }

    pub fn line(&self) -> String {
        format!("{PUBLIC} {}", to_base64(&self.0))
    }

    /// Short enough to compare by eye.
    pub fn fingerprint(&self) -> String {
        let hash = to_base64(&Sha256::digest(self.0));
        format!("SHA256:{}", hash.trim_end_matches('='))
    }
}

impl fmt::Debug for Public {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.line())
    }
}

impl TryFrom<String> for Public {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text)
    }
}

impl From<Public> for String {
    fn from(key: Public) -> Self {
        key.line()
    }
}

/// The half of a key that opens. It is wiped from memory when it is dropped,
/// and nothing prints it. It lies behind a pointer: handing it on leaves no
/// copy behind.
pub struct Private(Box<Secret>);

impl Private {
    /// A new key, made as RFC 9180 says (7.1.3).
    pub fn new() -> Result<Self, String> {
        Ok(Self::derived(&random()?))
    }

    fn derived(from: &Secret) -> Self {
        let (key, _) = Kem::derive_keypair(&from[..]);
        let mut out = Box::new(Zeroizing::new([0; KEY]));
        key.write_exact(&mut out[..]);
        Self(out)
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() != KEY {
            return Err("the key is damaged".into());
        }
        let mut out = Box::new(Zeroizing::new([0; KEY]));
        out.copy_from_slice(bytes);
        Ok(Self(out))
    }

    /// The key itself, for what encrypts it.
    pub(crate) fn expose(&self) -> &[u8; KEY] {
        &self.0
    }

    fn key(&self) -> <Kem as hpke::Kem>::PrivateKey {
        let Ok(key) = Deserializable::from_bytes(self.expose()) else {
            unreachable!("every {KEY} bytes are a key of X25519");
        };
        key
    }

    pub fn public(&self) -> Public {
        Public(Kem::sk_to_pk(&self.key()).to_bytes().into())
    }

    /// The one line of the key's file. Only what makes that file asks for it.
    /// In hex, which is one word for every filter: a `/` of Base64 could end it.
    pub(crate) fn line(&self) -> Zeroizing<String> {
        let mut out = Zeroizing::new(String::with_capacity(PRIVATE.len() + 2 * KEY));
        out.push_str(PRIVATE);
        for half in self.expose().iter().flat_map(|b| [b >> 4, b & 15]) {
            out.extend(char::from_digit(half.into(), 16));
        }
        out
    }

    /// Out of the line that [`Private::line`] wrote. The error never repeats
    /// what was there.
    pub(crate) fn parse(line: &str) -> Result<Self, String> {
        let data = line.strip_prefix(PRIVATE);
        let data = data.ok_or("this is no reader's key of Aeon")?;
        let mut key = Box::new(Zeroizing::new([0; KEY]));
        let mut digits = data.chars().map(|c| match c {
            '0'..='9' | 'a'..='f' => c.to_digit(16),
            _ => None,
        });
        for to in key.iter_mut() {
            let two = digits.next().flatten().zip(digits.next().flatten());
            let (high, low) = two.ok_or("the key is damaged")?;
            *to = (high << 4 | low) as u8;
        }
        match digits.next() {
            None => Ok(Self(key)),
            Some(_) => Err("the key is damaged".into()),
        }
    }
}

impl fmt::Debug for Private {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "private half of {:?}", self.public())
    }
}

/// What a text is locked for. A text for one use does not open for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// The text of a record.
    Record,
    /// The records' key, for one reader or for the next records' key.
    Key,
    /// The records' key on its way out of the process that opened it.
    Answer,
}

impl Use {
    fn info(self) -> &'static [u8] {
        match self {
            Self::Record => b"aeon-seal-record/1",
            Self::Key => b"aeon-seal-key/1",
            Self::Answer => b"aeon-seal-answer/1",
        }
    }
}

/// The random bytes for one lock, taken before it starts: a system that gives
/// none is an error then, and not the end of the program inside HPKE.
struct Once {
    bytes: Option<Secret>,
    /// More was asked for than there is.
    short: bool,
}

impl TryRng for Once {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        self.short = true;
        Ok(0)
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        self.short = true;
        Ok(0)
    }

    fn try_fill_bytes(&mut self, to: &mut [u8]) -> Result<(), Infallible> {
        match self.bytes.take() {
            Some(bytes) if to.len() == bytes.len() => to.copy_from_slice(&bytes[..]),
            _ => {
                self.short = true;
                to.fill(0);
            }
        }
        Ok(())
    }
}

impl TryCryptoRng for Once {}

/// The bytes of a locked text: the public half that HPKE made for it, then
/// the encrypted text with its tag.
fn seal(
    random: Secret,
    to: &Public,
    info: &[u8],
    bound: &[u8],
    text: &[u8],
) -> Result<Vec<u8>, String> {
    let failed = |_| "the text could not be locked: the public key fits no private one".to_owned();
    let key = Deserializable::from_bytes(&to.0).map_err(failed)?;
    let mut once = Once {
        bytes: Some(random),
        short: false,
    };
    let (own, locked) = hpke::single_shot_seal_with_rng::<Cipher, Kdf, Kem>(
        &OpModeS::Base,
        &key,
        info,
        text,
        bound,
        &mut once,
    )
    .map_err(failed)?;
    if once.short {
        return Err("the text could not be locked: too few random numbers".into());
    }
    Ok([&own.to_bytes()[..], &locked].concat())
}

fn unseal(
    key: &Private,
    info: &[u8],
    bound: &[u8],
    locked: &[u8],
) -> Result<Zeroizing<Vec<u8>>, String> {
    let shut = || {
        "it does not open: it was locked for another key or another place, or it was changed"
            .to_owned()
    };
    let (own, locked) = locked.split_at_checked(KEY).ok_or_else(shut)?;
    let own = Deserializable::from_bytes(own).map_err(|_| shut())?;
    hpke::single_shot_open::<Cipher, Kdf, Kem>(
        &OpModeR::Base,
        &key.key(),
        &own,
        info,
        locked,
        bound,
    )
    .map(Zeroizing::new)
    .map_err(|_| shut())
}

/// Lock `text` for the one who has the private half of `to`. `bound` is not
/// kept: who opens it has to give the same.
pub(crate) fn lock_bytes(
    what: Use,
    to: &Public,
    bound: &[u8],
    text: &[u8],
) -> Result<String, String> {
    let locked = seal(random()?, to, what.info(), bound, text)?;
    Ok(format!("{METHOD} {}", to_base64(&locked)))
}

pub(crate) fn open_bytes(
    what: Use,
    key: &Private,
    bound: &[u8],
    locked: &str,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let data = match locked.split_once(' ') {
        Some((METHOD, data)) => data,
        _ => return Err("this Aeon does not know how the text is locked".into()),
    };
    let data = base64(data).ok_or("the locked text is damaged")?;
    unseal(key, what.info(), bound, &data)
}

/// Where a record stands: what is in the clear on its line and bound to its
/// text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place<'a> {
    /// `lmchain`, the form of the chain.
    pub chain: &'a str,
    /// `lmseq`, the record's number.
    pub seq: u64,
    /// `lmprev`, the hash of the record before.
    pub prev: &'a str,
    /// `ts`, in seconds.
    pub ts: &'a str,
    /// `lmkey`, the number of the records' key ([`readers::Set`]).
    pub key: u64,
}

impl Place<'_> {
    fn bound(&self) -> String {
        crate::canonical::text(&json!({"lmchain": self.chain, "lmseq": self.seq,
            "lmprev": self.prev, "ts": self.ts, "lmkey": self.key}))
    }
}

/// Lock the text of a record: `lmbox` of its line. It is filled with spaces,
/// so it must not end in one; JSON never does.
pub fn lock(to: &Public, place: &Place, text: &str) -> Result<String, String> {
    if text.ends_with(' ') {
        return Err("a record that ends in a space can't be locked".into());
    }
    let long = text.len().next_multiple_of(STEP).max(STEP);
    let mut filled = Zeroizing::new(Vec::with_capacity(long));
    filled.extend(text.as_bytes());
    filled.resize(long, b' ');
    lock_bytes(Use::Record, to, place.bound().as_bytes(), &filled)
}

/// The text of a record out of its `lmbox`.
pub fn open(key: &Private, place: &Place, locked: &str) -> Result<Zeroizing<String>, String> {
    let filled = open_bytes(Use::Record, key, place.bound().as_bytes(), locked)?;
    let text = std::str::from_utf8(&filled).map_err(|_| "the record is no text")?;
    Ok(Zeroizing::new(text.trim_end_matches(' ').to_owned()))
}

/// Encrypt with a key that both sides have (RFC 8439). A key and a nonce are
/// used together once only.
pub(crate) fn encrypt(
    key: &Secret,
    nonce: [u8; 12],
    bound: &[u8],
    text: &[u8],
) -> Result<Vec<u8>, String> {
    let cipher = chacha20poly1305::ChaCha20Poly1305::new((&**key).into());
    let text = Payload {
        msg: text,
        aad: bound,
    };
    let made = cipher.encrypt(&nonce.into(), text);
    made.map_err(|_| "the text is too long to be encrypted".into())
}

/// None when the key is another one, or anything was changed.
pub(crate) fn decrypt(
    key: &Secret,
    nonce: [u8; 12],
    bound: &[u8],
    locked: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    let cipher = chacha20poly1305::ChaCha20Poly1305::new((&**key).into());
    let locked = Payload {
        msg: locked,
        aad: bound,
    };
    let text = cipher.decrypt(&nonce.into(), locked).ok()?;
    Some(Zeroizing::new(text))
}
