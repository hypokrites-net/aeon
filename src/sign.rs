// SPDX-License-Identifier: BSD-3-Clause
//! Signatures: which methods there are, how a public key is read, and the
//! check of a signature. Only public halves appear here. A private key stays
//! behind [`Keys`]: this process hands over what is to be signed and gets the
//! signature back.
//!
//! What is signed starts with the purpose, so that a signature made for one
//! thing is never one for another ([`Purpose`]).

pub(crate) mod agent;
pub(crate) mod chip;
pub mod keeper;
pub mod keys;
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod ncrypt;
#[cfg(any(windows, test))]
mod platform;
// Windows has a key store above the chip, which is only asked what it can.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[cfg(any(windows, target_os = "linux", test))]
mod tpm2;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(test)]
mod chip_tests;
#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;

pub use keys::KEEPER;
pub(crate) use keys::{Held, Keys, system};
#[cfg(windows)]
pub(crate) use windows::account;
#[cfg(all(windows, test))]
pub(crate) use windows::{new_file as file_with_rights, others_may_read};

/// Make a new file that only its owner may open, to be written.
pub(crate) fn private_new(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    return windows::private_file(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut open = std::fs::File::options();
        open.write(true).create_new(true).mode(0o600).open(path)
    }
}

use rsa::BigUint;
use rsa::traits::PublicKeyParts;
use sha2::{Digest, Sha256, Sha512};
use std::fmt;
use zeroize::Zeroizing;

/// The namespace of signatures made with a key for SSH.
pub(crate) const NAMESPACE: &str = "aeon-ledger";
/// A shorter RSA key can be broken.
const RSA_BITS: usize = 2048;
/// More would only make every check slow.
const RSA_MOST: usize = 8192;

/// What a signature is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Something a person, an orchestrator or a machine says: a decision, a
    /// task, an identity. It names the chain and the record it was made after.
    Statement,
    /// A record with its place in the chain.
    Record,
    /// A command that comes from elsewhere, in its envelope.
    Command,
}

impl Purpose {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Statement => "statement",
            Self::Record => "record",
            Self::Command => "command",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        [Self::Statement, Self::Record, Self::Command]
            .into_iter()
            .find(|p| p.name() == name)
    }
}

/// Whether `path`, where Aeon keeps its state, belongs to the account that
/// runs this program. One that is not there yet will.
pub(crate) fn owned(path: &std::path::Path) -> std::io::Result<bool> {
    if !path.try_exists()? {
        return Ok(true);
    }
    #[cfg(windows)]
    return windows::owned(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let me = std::fs::metadata("/proc/self")?.uid();
        Ok(std::fs::metadata(path)?.uid() == me)
    }
}

/// Make a folder that only this account may open. One that is there stays as
/// it is.
pub(crate) fn own_folder(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(above) = path.parent() {
        std::fs::create_dir_all(above)?;
    }
    #[cfg(windows)]
    return windows::private_dir(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
}

/// Whether a new recovery key can be written to `file`: not into the ledger's
/// own folder, and not over another file.
pub(crate) fn recovery_place(file: &std::path::Path, root: &std::path::Path) -> Result<(), String> {
    keeper::outside(file, Some(root), "recovery key", "lost")
}

/// Whether another account may change what is in this folder. None: the system
/// that it lies on does not say it here, as with a disk of Windows in WSL.
pub(crate) fn others_may_write(dir: &std::path::Path) -> std::io::Result<Option<bool>> {
    #[cfg(windows)]
    return windows::others_may_write(dir).map(Some);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = std::fs::metadata(dir)?.mode();
        Ok(own_rights(dir).then_some(mode & 0o022 != 0))
    }
}

/// Whether the disk of `dir` keeps the rights of this system.
#[cfg(unix)]
fn own_rights(dir: &std::path::Path) -> bool {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    let on = |line: &str| {
        let mut words = line.split(' ').skip(1);
        let (at, kind) = (
            words.next()?.replace("\\040", " "),
            words.next()?.to_owned(),
        );
        dir.starts_with(&at).then_some((at.len(), kind))
    };
    // Of two at one place the last one holds.
    let of = mounts.lines().filter_map(on).max_by_key(|(long, _)| *long);
    let foreign = ["9p", "drvfs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk"];
    of.is_none_or(|(_, kind)| !foreign.contains(&&*kind))
}

/// The bytes that are signed for `text`.
pub(crate) fn message(purpose: Purpose, text: &str) -> Vec<u8> {
    format!("aeon-{}/1\n{text}", purpose.name()).into_bytes()
}

/// How a signature is made. Every signature names its method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Ed25519,
    /// ECDSA over P-256 with SHA-256; `r` and `s`, 32 bytes each.
    P256,
    RsaPss,
    RsaPkcs1,
    /// Made with a key for SSH, in the form of `ssh-keygen -Y sign`: with one
    /// of the kinds of key above.
    Ssh,
}

impl Method {
    pub const ALL: [Self; 5] = [
        Self::Ed25519,
        Self::P256,
        Self::RsaPss,
        Self::RsaPkcs1,
        Self::Ssh,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::P256 => "ecdsa-p256-sha256",
            Self::RsaPss => "rsa-pss-sha256",
            Self::RsaPkcs1 => "rsa-pkcs1-sha256",
            Self::Ssh => "sshsig",
        }
    }
}

/// The public half of a key.
#[derive(Clone, PartialEq)]
pub enum Public {
    Ed25519(ed25519_dalek::VerifyingKey),
    P256(p256::ecdsa::VerifyingKey),
    Rsa(rsa::RsaPublicKey),
}

impl fmt::Debug for Public {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.line())
    }
}

impl Public {
    /// A public key as SSH writes it, `ssh-ed25519 AAAA... comment`. A
    /// private key given by mistake is refused.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.contains("PRIVATE KEY") {
            return Err(
                "this is a private key: give only the public half (the .pub file). Nothing was kept"
                    .into(),
            );
        }
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'));
        let line = lines.next().unwrap_or_default();
        let mut words = line.split_whitespace();
        let (Some(kind), Some(data), None) = (words.next(), words.next(), lines.next()) else {
            return Err(
                "expected one public key as SSH writes it, for example `ssh-ed25519 AAAA... name`"
                    .into(),
            );
        };
        let blob = base64(data).ok_or("the public key is damaged")?;
        let mut read = Wire(&blob);
        if read.text() != Some(kind) {
            return Err("the public key is damaged".into());
        }
        let key = Self::read(kind, &mut read)?;
        match read.0.is_empty() {
            true => Ok(key),
            false => Err("the public key is damaged".into()),
        }
    }

    fn read(kind: &str, data: &mut Wire) -> Result<Self, String> {
        let damaged = || "the public key is damaged".to_owned();
        match kind {
            "ssh-ed25519" => {
                let bytes = data.bytes().and_then(|b| b.try_into().ok());
                let key = ed25519_dalek::VerifyingKey::from_bytes(&bytes.ok_or_else(damaged)?);
                let key = key.map_err(|_| damaged())?;
                match key.is_weak() {
                    true => Err("this public key fits any signature".into()),
                    false => Ok(Self::Ed25519(key)),
                }
            }
            "ecdsa-sha2-nistp256" => {
                if data.text() != Some("nistp256") {
                    return Err(damaged());
                }
                let point = data.bytes().ok_or_else(damaged)?;
                p256::ecdsa::VerifyingKey::from_sec1_bytes(point)
                    .map(Self::P256)
                    .map_err(|_| damaged())
            }
            "ssh-rsa" => {
                let e = data.bytes().ok_or_else(damaged)?;
                let n = data.bytes().ok_or_else(damaged)?;
                Self::rsa(n, e)
            }
            other => Err(format!(
                "a key of the kind {} is not known here: use Ed25519, ECDSA P-256 or RSA from {RSA_BITS} bits",
                shown(other)
            )),
        }
    }

    pub(crate) fn rsa(n: &[u8], e: &[u8]) -> Result<Self, String> {
        let n = BigUint::from_bytes_be(n);
        let bits = n.bits();
        if !(RSA_BITS..=RSA_MOST).contains(&bits) {
            return Err(format!(
                "an RSA key needs {RSA_BITS} to {RSA_MOST} bits; this one has {bits}"
            ));
        }
        rsa::RsaPublicKey::new_with_max_size(n, BigUint::from_bytes_be(e), RSA_MOST)
            .map(Self::Rsa)
            .map_err(|_| "the public key is damaged".into())
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Ed25519(_) => "ssh-ed25519",
            Self::P256(_) => "ecdsa-sha2-nistp256",
            Self::Rsa(_) => "ssh-rsa",
        }
    }

    /// What it is, for a person.
    pub fn describe(&self) -> String {
        match self {
            Self::Ed25519(_) => "Ed25519".into(),
            Self::P256(_) => "ECDSA P-256".into(),
            Self::Rsa(key) => format!("RSA {} bits", key.n().bits()),
        }
    }

    pub(crate) fn blob(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, self.kind().as_bytes());
        match self {
            Self::Ed25519(key) => put(&mut out, key.as_bytes()),
            Self::P256(key) => {
                put(&mut out, b"nistp256");
                put(&mut out, key.to_encoded_point(false).as_bytes());
            }
            Self::Rsa(key) => {
                for n in [key.e(), key.n()] {
                    let bytes = n.to_bytes_be();
                    // A leading one bit would make it negative.
                    let zero = bytes.first().is_some_and(|b| b & 0x80 != 0);
                    put(
                        &mut out,
                        &[&vec![0; usize::from(zero)], &bytes[..]].concat(),
                    );
                }
            }
        }
        out
    }

    /// The key on one line, as SSH writes it, without a comment.
    pub fn line(&self) -> String {
        format!("{} {}", self.kind(), to_base64(&self.blob()))
    }

    /// The fingerprint that `ssh-keygen -l` prints of it, too.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.blob())
    }
}

/// The fingerprint of the bytes of a public key for SSH, of whatever kind.
pub(crate) fn fingerprint(blob: &[u8]) -> String {
    let hash = to_base64(&Sha256::digest(blob));
    format!("SHA256:{}", hash.trim_end_matches('='))
}

/// A word from outside in a message.
fn shown(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).take(40).collect();
    format!("{text:?}")
}

/// A signature as records keep it: `METHOD BASE64`.
pub(crate) fn write(method: Method, signature: &[u8]) -> String {
    format!("{} {}", method.name(), to_base64(signature))
}

/// Check `signature`, `METHOD BASE64`, of `message` with `key`. The error
/// says why it is refused; nothing that stands in it can end the program.
pub fn verify(key: &Public, message: &[u8], signature: &str) -> Result<(), String> {
    let (name, data) = signature.split_once(' ').unwrap_or((signature, ""));
    let Some(method) = Method::ALL.into_iter().find(|m| m.name() == name) else {
        return Err(format!("the signature's method {} is unknown", shown(name)));
    };
    let bytes = base64(data).ok_or("the signature is damaged")?;
    let fits = match (method, key) {
        (Method::Ed25519, Public::Ed25519(key)) => ed25519(key, message, &bytes),
        (Method::P256, Public::P256(key)) => {
            p256::ecdsa::Signature::from_slice(&bytes).is_ok_and(|s| ecdsa(key, message, &s))
        }
        (Method::RsaPss, Public::Rsa(key)) => {
            use rsa::signature::Verifier;
            rsa::pss::Signature::try_from(&bytes[..]).is_ok_and(|s| {
                rsa::pss::VerifyingKey::<Sha256>::new(key.clone())
                    .verify(message, &s)
                    .is_ok()
            })
        }
        (Method::RsaPkcs1, Public::Rsa(key)) => pkcs1::<Sha256>(key, message, &bytes),
        (Method::Ssh, _) => return ssh(key, message, &bytes),
        _ => return Err("the signature was made with another kind of key".into()),
    };
    match fits {
        true => Ok(()),
        false => Err("the signature does not fit".into()),
    }
}

fn ed25519(key: &ed25519_dalek::VerifyingKey, message: &[u8], bytes: &[u8]) -> bool {
    ed25519_dalek::Signature::from_slice(bytes)
        .is_ok_and(|s| key.verify_strict(message, &s).is_ok())
}

fn ecdsa(key: &p256::ecdsa::VerifyingKey, message: &[u8], s: &p256::ecdsa::Signature) -> bool {
    use p256::ecdsa::signature::Verifier;
    key.verify(message, s).is_ok()
}

fn pkcs1<D>(key: &rsa::RsaPublicKey, message: &[u8], bytes: &[u8]) -> bool
where
    D: Digest + rsa::pkcs8::AssociatedOid,
{
    use rsa::signature::Verifier;
    rsa::pkcs1v15::Signature::try_from(bytes).is_ok_and(|s| {
        rsa::pkcs1v15::VerifyingKey::<D>::new(key.clone())
            .verify(message, &s)
            .is_ok()
    })
}

const MAGIC: &[u8] = b"SSHSIG";

/// What a key for SSH signs for `message`: the form of `ssh-keygen -Y sign`.
pub(crate) fn ssh_data(message: &[u8], hash: &str) -> Option<Vec<u8>> {
    let digest = match hash {
        "sha256" => Sha256::digest(message).to_vec(),
        "sha512" => Sha512::digest(message).to_vec(),
        _ => return None,
    };
    let mut out = MAGIC.to_vec();
    for part in [NAMESPACE.as_bytes(), b"", hash.as_bytes(), &digest] {
        put(&mut out, part);
    }
    Some(out)
}

/// The whole signature around `signature`, which an agent made.
pub(crate) fn ssh_wrap(key: &Public, signature: &[u8]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend(1u32.to_be_bytes());
    for part in [
        &key.blob()[..],
        NAMESPACE.as_bytes(),
        b"",
        b"sha256",
        signature,
    ] {
        put(&mut out, part);
    }
    out
}

/// Check a signature in the form of `ssh-keygen -Y sign`.
fn ssh(key: &Public, message: &[u8], bytes: &[u8]) -> Result<(), String> {
    let damaged = "the signature is damaged";
    let mut read = Wire(bytes.strip_prefix(MAGIC).ok_or(damaged)?);
    if read.number() != Some(1) {
        return Err("the signature's method is unknown: another version of SSH signatures".into());
    }
    if read.bytes().ok_or(damaged)? != key.blob() {
        return Err("the signature was made with another key".into());
    }
    if read.text() != Some(NAMESPACE) {
        return Err("the signature was made for something else".into());
    }
    read.bytes().ok_or(damaged)?;
    let hash = read.text().ok_or(damaged)?;
    let data = ssh_data(message, hash)
        .ok_or_else(|| format!("the signature's method is unknown: hash {}", shown(hash)))?;
    let mut inner = Wire(read.bytes().ok_or(damaged)?);
    let kind = inner.text().ok_or(damaged)?;
    let made = inner.bytes().ok_or(damaged)?;
    if !read.0.is_empty() || !inner.0.is_empty() {
        return Err(damaged.into());
    }
    let fits = match (key, kind) {
        (Public::Ed25519(key), "ssh-ed25519") => ed25519(key, &data, made),
        (Public::P256(key), "ecdsa-sha2-nistp256") => {
            let mut two = Wire(made);
            let number = |read: &mut Wire| -> Option<p256::FieldBytes> {
                let bytes = read.bytes()?;
                let bytes = bytes.strip_prefix(&[0]).unwrap_or(bytes);
                let mut out = p256::FieldBytes::default();
                let at = out.len().checked_sub(bytes.len())?;
                out[at..].copy_from_slice(bytes);
                Some(out)
            };
            number(&mut two)
                .zip(number(&mut two))
                .filter(|_| two.0.is_empty())
                .and_then(|(r, s)| p256::ecdsa::Signature::from_scalars(r, s).ok())
                .is_some_and(|s| ecdsa(key, &data, &s))
        }
        (Public::Rsa(key), "rsa-sha2-256") => pkcs1::<Sha256>(key, &data, made),
        // The only one that ssh-keygen makes with an RSA key.
        (Public::Rsa(key), "rsa-sha2-512") => pkcs1::<Sha512>(key, &data, made),
        (Public::Rsa(_), "ssh-rsa") => {
            return Err("the signature uses SHA-1, which is refused".into());
        }
        (_, other) => {
            return Err(format!(
                "the signature's method {} is unknown",
                shown(other)
            ));
        }
    };
    match fits {
        true => Ok(()),
        false => Err("the signature does not fit".into()),
    }
}

/// The parts of a message of SSH: a length of four bytes before each.
pub(crate) struct Wire<'a>(pub &'a [u8]);

impl<'a> Wire<'a> {
    pub fn number(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_at_checked(4)?;
        self.0 = rest;
        Some(u32::from_be_bytes(head.try_into().ok()?))
    }

    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.number()? as usize;
        let (part, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(part)
    }

    pub fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }
}

pub(crate) fn put(out: &mut Vec<u8>, part: &[u8]) {
    out.extend((part.len() as u32).to_be_bytes());
    out.extend(part);
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = three
            .iter()
            .chain([&0, &0])
            .take(3)
            .fold(0u32, |n, b| n << 8 | u32::from(*b));
        for i in 0..4 {
            out.push(match i <= three.len() {
                true => DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char,
                false => '=',
            });
        }
    }
    out
}

/// None unless `text` is what [`to_base64`] writes for some bytes. They can be
/// a key: nothing of them is left behind here.
pub(crate) fn base64(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(4) {
        return None;
    }
    let digits = text.trim_end_matches('=');
    let mut out = Zeroizing::new(Vec::with_capacity(text.len() / 4 * 3));
    let (mut n, mut bits) = (0u32, 0);
    for c in digits.bytes() {
        let digit = DIGITS.iter().position(|d| *d == c)? as u32;
        n = (n << 6 | digit) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    // One way only to write the same bytes.
    (*Zeroizing::new(to_base64(&out)) == text).then(|| std::mem::take(&mut *out))
}
