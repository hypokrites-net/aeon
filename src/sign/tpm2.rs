// SPDX-License-Identifier: BSD-3-Clause
//! The few commands of a TPM 2.0 that a signing key needs (TCG, Trusted
//! Platform Module Library, parts 2 and 3). A key is made below the storage
//! key that the chip derives from its owner's seed, and leaves the chip only
//! encrypted for that: Aeon keeps this in the key's file, so that nothing is
//! left behind in the chip and it never fills up. A cleared chip has another
//! seed and opens none of them.
//!
//! Every reply is read within its own bounds and has to be exactly what was
//! asked for. A passphrase is not told to the chip, only what was derived
//! from it; that does go over the wires to a chip of its own.

use super::Public;
use super::chip::{BUSY, FULL, Found, GONE, LOCKED, ONLY_SHA1, State};
use zeroize::Zeroizing;

/// A connection to a chip.
pub(super) trait Talk {
    /// Hand over one command and get the whole reply.
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, String>;
}

/// No reply is longer, and no part of one that is kept.
pub(super) const LONGEST: usize = 4096;

const PLAIN: u16 = 0x8001;
const SESSIONS: u16 = 0x8002;
const CREATE_PRIMARY: u32 = 0x131;
const CREATE: u32 = 0x153;
const LOAD: u32 = 0x157;
const SIGN: u32 = 0x15d;
const GET_CAPABILITY: u32 = 0x17a;

const OWNER: u32 = 0x4000_0001;
const NOBODY: u32 = 0x4000_0007;
/// The session of a password.
const PASSWORD: u32 = 0x4000_0009;

const ECC: u16 = 0x23;
const SHA256: u16 = 0x0b;
const AES: u16 = 0x06;
const CFB: u16 = 0x43;
const NONE: u16 = 0x10;
const ECDSA: u16 = 0x18;
const P256: u16 = 0x03;
/// A signature's ticket for a hash that the chip did not make itself.
const HASHCHECK: u16 = 0x8024;

/// Never leaves this chip or its parent, made by the chip itself, used with
/// its own password.
const STAYS: u32 = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6;
/// Wrong passwords for other keys do not lock it.
const NO_LOCK: u32 = 1 << 10;
const RESTRICTED: u32 = 1 << 16;
const DECRYPTS: u32 = 1 << 17;
const SIGNS: u32 = 1 << 18;

const ALGORITHMS: u32 = 0;
const PROPERTIES: u32 = 6;
const CURVES: u32 = 8;
const MAKER: u32 = 0x105;
const PERMANENT: u32 = 0x200;
const SINCE_START: u32 = 0x201;

/// Why a command gave nothing: the chip's own code, or a reply that is none.
#[derive(Debug, PartialEq)]
pub(super) enum Fault {
    Code(u32),
    Text(String),
}

fn damaged() -> Fault {
    Fault::Text("the security chip's answer is damaged: it is not used".into())
}

impl Fault {
    fn say(self) -> String {
        match self {
            Self::Code(code) => say(code),
            Self::Text(why) => why,
        }
    }

    /// The code without the number of the parameter or handle it is about.
    fn code(&self) -> Option<u32> {
        match self {
            Self::Code(code) => Some(plain(*code)),
            Self::Text(_) => None,
        }
    }
}

fn plain(code: u32) -> u32 {
    match code & 0x80 {
        0 => code,
        _ if code > 0xfff => code,
        _ => code & 0xbf,
    }
}

const WRONG_CURVE: u32 = 0xa6;
const INTEGRITY: u32 = 0x9f;
const WRONG_PASSWORD: [u32; 2] = [0x8e, 0xa2];

/// A code of the chip in words.
pub(super) fn say(code: u32) -> String {
    match plain(code) {
        0x921 => LOCKED.into(),
        c if WRONG_PASSWORD.contains(&c) => {
            "that is not the passphrase. After several wrong ones the security chip locks itself \
             for a while"
                .into()
        }
        0x100 | 0x120 | 0x85 => {
            "the security chip is switched off in the computer's firmware".into()
        }
        INTEGRITY => GONE.into(),
        0x14b | 0x902..=0x906 => FULL.into(),
        0x101 => "the security chip failed its own test: start the computer again".into(),
        0x908 | 0x90a | 0x920 | 0x922 | 0x923 => BUSY.into(),
        0x83 => ONLY_SHA1.into(),
        WRONG_CURVE => "the security chip has no keys of the kind ECDSA P-256".into(),
        _ => format!("the security chip refused with the code {code:#05x}"),
    }
}

/// The parts of a reply.
struct Reply<'a>(&'a [u8]);

impl<'a> Reply<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Fault> {
        let (part, rest) = self.0.split_at_checked(len).ok_or_else(damaged)?;
        self.0 = rest;
        Ok(part)
    }

    fn number(&mut self, len: usize) -> Result<u32, Fault> {
        let bytes = self.take(len)?;
        Ok(bytes.iter().fold(0, |n, b| n << 8 | u32::from(*b)))
    }

    fn sized(&mut self) -> Result<&'a [u8], Fault> {
        let len = self.number(2)? as usize;
        self.take(len)
    }

    fn end(&self) -> Result<(), Fault> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(damaged()),
        }
    }
}

fn sized(out: &mut Vec<u8>, part: &[u8]) {
    out.extend((part.len() as u16).to_be_bytes());
    out.extend(part);
}

fn numbers(out: &mut Vec<u8>, all: &[u16]) {
    all.iter().for_each(|n| out.extend(n.to_be_bytes()));
}

/// What a command works on, with the password of that.
type On<'a> = Option<(u32, &'a [u8])>;

fn command(code: u32, on: On, params: &[u8]) -> Zeroizing<Vec<u8>> {
    // Never moved to a larger place, which would leave a password behind.
    let mut out = Zeroizing::new(Vec::with_capacity(params.len() + 256));
    out.extend(if on.is_some() { SESSIONS } else { PLAIN }.to_be_bytes());
    out.extend([0; 4]);
    out.extend(code.to_be_bytes());
    if let Some((handle, password)) = on {
        out.extend(handle.to_be_bytes());
        out.extend((9 + password.len() as u32).to_be_bytes());
        out.extend(PASSWORD.to_be_bytes());
        sized(&mut out, &[]);
        out.push(0);
        sized(&mut out, password);
    }
    out.extend(params);
    let len = out.len() as u32;
    out[2..6].copy_from_slice(&len.to_be_bytes());
    out
}

/// What stands in the reply to a command: the handle when it gives one, and
/// its parameters.
fn reply(bytes: &[u8], sessions: bool, handle: bool) -> Result<(u32, &[u8]), Fault> {
    if bytes.len() > LONGEST {
        return Err(damaged());
    }
    let mut read = Reply(bytes);
    let (tag, len, code) = (read.number(2)?, read.number(4)?, read.number(4)?);
    if len as usize != bytes.len() {
        return Err(damaged());
    }
    if code != 0 {
        return Err(Fault::Code(code));
    }
    if tag != u32::from(if sessions { SESSIONS } else { PLAIN }) {
        return Err(damaged());
    }
    let handle = if handle { read.number(4)? } else { 0 };
    if !sessions {
        return Ok((handle, read.0));
    }
    let len = read.number(4)? as usize;
    let params = read.take(len)?;
    // What a password's session answers: nothing.
    let (nonce, _, proof) = (read.sized()?, read.number(1)?, read.sized()?);
    if !nonce.is_empty() || !proof.is_empty() {
        return Err(damaged());
    }
    read.end()?;
    Ok((handle, params))
}

fn run(
    chip: &mut dyn Talk,
    code: u32,
    on: On,
    params: &[u8],
    handle: bool,
) -> Result<(u32, Vec<u8>), Fault> {
    let bytes = chip.send(&command(code, on, params)).map_err(Fault::Text)?;
    let (handle, params) = reply(&bytes, on.is_some(), handle)?;
    Ok((handle, params.to_vec()))
}

/// The items of a capability from `from` on: numbers of these lengths each.
fn capability(
    chip: &mut dyn Talk,
    kind: u32,
    from: u32,
    count: u32,
    lengths: (usize, usize),
) -> Result<Vec<(u32, u32)>, Fault> {
    let params = [kind, from, count].map(u32::to_be_bytes).concat();
    let (_, bytes) = run(chip, GET_CAPABILITY, None, &params, false)?;
    let mut read = Reply(&bytes);
    let (_, of, found) = (read.number(1)?, read.number(4)?, read.number(4)?);
    if of != kind || found > count {
        return Err(damaged());
    }
    let mut out = Vec::new();
    for _ in 0..found {
        out.push((read.number(lengths.0)?, read.number(lengths.1)?));
    }
    read.end()?;
    Ok(out)
}

/// What the chip is and can do. It is only asked, nothing is made.
pub(super) fn look(chip: &mut dyn Talk) -> Found {
    let mut found = Found {
        version: "2.0".into(),
        ..Found::default()
    };
    let (state, why) = match able(chip, &mut found.maker) {
        Ok(able) => able,
        Err(fault) => match fault.code() {
            Some(0x100 | 0x120 | 0x85) => (State::Off, fault.say()),
            _ => (State::Failed, fault.say()),
        },
    };
    (found.state, found.why) = (state, why);
    found
}

fn able(chip: &mut dyn Talk, maker: &mut String) -> Result<(State, String), Fault> {
    let property = |all: Vec<(u32, u32)>, of: u32| all.into_iter().find(|(p, _)| *p == of);
    let name = property(capability(chip, PROPERTIES, MAKER, 1, (4, 4))?, MAKER);
    let letters = name.map_or([0; 4], |(_, name)| name.to_be_bytes());
    *maker = letters
        .into_iter()
        .filter(u8::is_ascii_graphic)
        .map(char::from)
        .collect();
    let now = capability(chip, PROPERTIES, PERMANENT, 2, (4, 4))?;
    let flags = |of| property(now.clone(), of).map(|(_, flags)| flags);
    let (Some(permanent), Some(started)) = (flags(PERMANENT), flags(SINCE_START)) else {
        return Err(damaged());
    };
    let mut has = |kind, what: u16, second| {
        let found = capability(chip, kind, u32::from(what), 1, (2, second))?;
        Ok::<_, Fault>(found.first().is_some_and(|(n, _)| *n == u32::from(what)))
    };
    Ok(if started & 1 << 1 == 0 {
        (State::Off, say(0x120))
    } else if !has(ALGORITHMS, SHA256, 4)? {
        (State::Unfit, ONLY_SHA1.into())
    } else if !has(ALGORITHMS, ECDSA, 4)? || !has(CURVES, P256, 0)? {
        (State::Unfit, say(WRONG_CURVE))
    } else if permanent & 1 << 9 != 0 {
        (State::Locked, LOCKED.into())
    } else {
        (State::Ready, String::new())
    })
}

/// A public area without the point at its end.
fn area(attributes: u32, rest: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    numbers(&mut out, &[ECC, SHA256]);
    out.extend(attributes.to_be_bytes());
    // No policy.
    sized(&mut out, &[]);
    numbers(&mut out, rest);
    out
}

/// The signing key. One with a password locks after wrong ones.
fn signing(password: &[u8]) -> Vec<u8> {
    let lock = if password.is_empty() { NO_LOCK } else { 0 };
    area(STAYS | SIGNS | lock, &[NONE, ECDSA, SHA256, P256, NONE])
}

fn new_key(area: &[u8], password: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(256));
    out.extend((4 + password.len() as u16).to_be_bytes());
    sized(&mut out, password);
    sized(&mut out, &[]);
    // The chip chooses the point.
    sized(&mut out, &[area, &[0; 4]].concat());
    sized(&mut out, &[]);
    out.extend([0; 4]);
    out
}

/// The storage key, the same each time until the chip is cleared.
fn parent(chip: &mut dyn Talk) -> Result<u32, String> {
    let area = area(
        STAYS | NO_LOCK | RESTRICTED | DECRYPTS,
        &[AES, 128, CFB, NONE, P256, NONE],
    );
    match run(
        chip,
        CREATE_PRIMARY,
        Some((OWNER, &[])),
        &new_key(&area, &[]),
        true,
    ) {
        Ok((handle, _)) => Ok(handle),
        Err(fault) if fault.code().is_some_and(|c| WRONG_PASSWORD.contains(&c)) => Err(
            "the security chip's owner set a password of their own for it, so that Aeon can make and use no keys there"
                .into(),
        ),
        Err(fault) => Err(fault.say()),
    }
}

/// The key in a public area that has to be `area` and a point.
fn point(bytes: &[u8], area: &[u8]) -> Result<Public, Fault> {
    let mut read = Reply(bytes.strip_prefix(area).ok_or_else(damaged)?);
    let mut point = vec![4];
    for _ in 0..2 {
        point.extend(padded(read.sized()?)?);
    }
    read.end()?;
    let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&point);
    key.map(Public::P256).map_err(|_| damaged())
}

/// A number of a point or signature, with the zeros in front that a chip
/// may leave out.
fn padded(number: &[u8]) -> Result<[u8; 32], Fault> {
    let mut out = [0; 32];
    let at = out.len().checked_sub(number.len()).ok_or_else(damaged)?;
    out[at..].copy_from_slice(number);
    Ok(out)
}

/// A key as it is kept outside of the chip: encrypted by it.
#[derive(Debug, PartialEq)]
pub(super) struct Wrapped {
    pub private: Vec<u8>,
    pub public: Vec<u8>,
}

impl Wrapped {
    /// The name that the chip itself gives the key.
    pub fn name(&self) -> String {
        format!("{SHA256:04x}{}", crate::chain::sha256(&self.public))
    }
}

/// Make a signing key that opens with `password`, or by itself when that is
/// empty.
pub(super) fn make(chip: &mut dyn Talk, password: &[u8]) -> Result<(Public, Wrapped), String> {
    let parent = parent(chip)?;
    let area = signing(password);
    let made = run(
        chip,
        CREATE,
        Some((parent, &[])),
        &new_key(&area, password),
        false,
    );
    let (_, bytes) = made.map_err(Fault::say)?;
    let read = |bytes: &[u8]| {
        let mut read = Reply(bytes);
        let (private, public) = (read.sized()?, read.sized()?);
        // How it was made: data, hash and ticket, which nobody asks for.
        let _ = (read.sized()?, read.sized()?);
        let _ = (read.number(2)?, read.number(4)?, read.sized()?);
        read.end()?;
        if private.is_empty() {
            return Err(damaged());
        }
        let wrapped = Wrapped {
            private: private.to_vec(),
            public: public.to_vec(),
        };
        Ok((point(public, &area)?, wrapped))
    };
    read(&bytes).map_err(Fault::say)
}

/// Sign each digest: `r` and `s`, 32 bytes each.
pub(super) fn sign(
    chip: &mut dyn Talk,
    key: &Wrapped,
    password: &[u8],
    digests: &[[u8; 32]],
) -> Result<Vec<Vec<u8>>, String> {
    let parent = parent(chip)?;
    let mut params = Vec::new();
    sized(&mut params, &key.private);
    sized(&mut params, &key.public);
    let loaded = run(chip, LOAD, Some((parent, &[])), &params, true);
    let (handle, _) = loaded.map_err(|fault| match fault.code() {
        // The parent is another one than when the key was made.
        Some(INTEGRITY) => GONE.into(),
        _ => fault.say(),
    })?;
    let mut one = |digest: &[u8; 32]| {
        let mut params = Vec::new();
        sized(&mut params, digest);
        // The way of signing is the key's own.
        numbers(&mut params, &[NONE, HASHCHECK]);
        params.extend(NOBODY.to_be_bytes());
        sized(&mut params, &[]);
        let (_, bytes) = run(chip, SIGN, Some((handle, password)), &params, false)?;
        let mut read = Reply(&bytes);
        if (read.number(2)?, read.number(2)?) != (ECDSA.into(), SHA256.into()) {
            return Err(damaged());
        }
        let made = [padded(read.sized()?)?, padded(read.sized()?)?].concat();
        read.end()?;
        Ok(made)
    };
    let made: Result<Vec<_>, Fault> = digests.iter().map(&mut one).collect();
    made.map_err(Fault::say)
}
