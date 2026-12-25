// SPDX-License-Identifier: BSD-3-Clause
//! Public keys of PGP, as far as a fingerprint needs them (RFC 9580): the
//! packet of the main key, in version 4 or 6, and the user IDs behind it. No
//! signature is checked, so nothing here says whose a key is. Of a subkey only
//! the fingerprint is taken, to say why its main key came.

use super::who::plain_cut;
use crate::sign::{base64, to_base64};
use sha2::Digest;

/// What stands before such a key in a line of a keyring.
pub(super) const WORD: &str = "pgp-public-key";
/// More user IDs of a key are only counted.
const IDS: usize = 20;
/// Characters of a user ID, so that it stays on its line.
const LONGEST: usize = 72;

const BEGIN: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";
const END: &str = "-----END PGP PUBLIC KEY BLOCK-----";
const DAMAGED: &str = "the PGP key is damaged";

/// The kinds of packets that matter here.
const SECRET_KEY: u8 = 5;
const PUBLIC_KEY: u8 = 6;
const SECRET_SUBKEY: u8 = 7;
const USER_ID: u8 = 13;
const PUBLIC_SUBKEY: u8 = 14;

/// The main key of somebody.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Key {
    /// Its packet, which the fingerprint is made of.
    body: Vec<u8>,
    /// Who it says it is of, without hidden characters. Anybody can write
    /// that.
    pub ids: Vec<String>,
    /// How many more there are.
    pub more: usize,
    /// The fingerprints of what came as its subkeys.
    pub subkeys: Vec<String>,
}

/// The keys in an answer, and how many there were that Aeon can't read.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Keys {
    pub keys: Vec<Key>,
    pub unread: usize,
}

/// `bytes` from `at`, as a number.
fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

/// The first packet: its kind and what is in it. None: it is damaged, or has
/// a length that no packet of a key may have.
fn packet<'a>(data: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let (&head, rest) = data.split_first()?;
    let one = usize::from(*rest.first()?);
    let two = || Some(usize::from(u16::from_be_bytes(number(rest, 0)?)));
    let four = |at| usize::try_from(u32::from_be_bytes(number(rest, at)?)).ok();
    let (kind, skip, len) = match (head >> 6, head & 3) {
        (0b11, _) => match one {
            0..192 => (head & 63, 1, one),
            192..224 => (head & 63, 2, two()? - (192 << 8) + 192),
            255 => (head & 63, 5, four(1)?),
            // In parts, as only data may come.
            _ => return None,
        },
        (0b10, 0) => (head >> 2 & 15, 1, one),
        (0b10, 1) => (head >> 2 & 15, 2, two()?),
        (0b10, 2) => (head >> 2 & 15, 4, four(0)?),
        // Without a length, or no packet at all.
        _ => return None,
    };
    let (body, rest) = rest.get(skip..)?.split_at_checked(len)?;
    *data = rest;
    Some((kind, body))
}

/// The keys in the text that a key server sends.
pub(super) fn read(text: &str) -> Result<Keys, String> {
    let mut found = Keys::default();
    let mut rest = text;
    let mut blocks = 0;
    while let Some((_, block)) = rest.split_once(BEGIN) {
        let (block, after) = block.split_once(END).ok_or(DAMAGED)?;
        rest = after;
        blocks += 1;
        // Behind the headers and an empty line come the data, and at last the
        // checksum, which says nothing that the fingerprint does not.
        let lines = block.lines().map(str::trim).skip(1);
        let data = lines.skip_while(|l| !l.is_empty()).skip(1);
        let data: String = data.take_while(|l| !l.starts_with('=')).collect();
        packets(&base64(&data).ok_or(DAMAGED)?, &mut found)?;
    }
    match blocks {
        0 => Err("there is no PGP public key in its answer".into()),
        _ => Ok(found),
    }
}

fn packets(mut data: &[u8], found: &mut Keys) -> Result<(), String> {
    // Whether what comes now belongs to the last key found.
    let mut open = false;
    while !data.is_empty() {
        let (kind, body) = packet(&mut data).ok_or(DAMAGED)?;
        match kind {
            SECRET_KEY | SECRET_SUBKEY => {
                return Err("it sent a private key: nothing of it was kept".into());
            }
            PUBLIC_KEY => {
                let key = Key::of(body);
                open = key.is_ok();
                match key {
                    Ok(key) => found.keys.push(key),
                    Err(_) => found.unread += 1,
                }
            }
            USER_ID | PUBLIC_SUBKEY if open => {
                let Some(key) = found.keys.last_mut() else {
                    continue;
                };
                if kind == PUBLIC_SUBKEY {
                    key.subkeys.extend(Key::of(body).map(|k| k.fingerprint()));
                } else if key.ids.len() < IDS {
                    let id = String::from_utf8_lossy(body);
                    key.ids.push(plain_cut(&id, LONGEST));
                } else {
                    key.more += 1;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

impl Key {
    /// The key in a packet.
    fn of(body: &[u8]) -> Result<Self, String> {
        // The version, four bytes of time, the method, then its numbers; in
        // version 6 with their length before them.
        let whole = match body.first() {
            Some(4) => body.len() > 6 && u16::try_from(body.len()).is_ok(),
            Some(6) => {
                let len = number(body, 6).map(u32::from_be_bytes);
                len.is_some_and(|len| len > 0 && len as usize == body.len() - 10)
            }
            Some(other) => return Err(format!("a PGP key of version {other} is not known here")),
            None => false,
        };
        match whole {
            true => Ok(Self {
                body: body.to_vec(),
                ids: Vec::new(),
                more: 0,
                subkeys: Vec::new(),
            }),
            false => Err(DAMAGED.into()),
        }
    }

    /// The key that [`Key::data`] wrote.
    pub fn parse(data: &str) -> Result<Self, String> {
        Self::of(&base64(data).ok_or(DAMAGED)?)
    }

    /// The key for a line of a keyring, without the user IDs.
    pub fn data(&self) -> String {
        to_base64(&self.body)
    }

    /// As `gpg --fingerprint` prints it, without the spaces.
    pub fn fingerprint(&self) -> String {
        let len = self.body.len() as u32;
        let hash = match self.body[0] {
            4 => sha1::Sha1::new()
                .chain_update([0x99])
                .chain_update((len as u16).to_be_bytes())
                .chain_update(&self.body)
                .finalize()
                .to_vec(),
            _ => sha2::Sha256::new()
                .chain_update([0x9b])
                .chain_update(len.to_be_bytes())
                .chain_update(&self.body)
                .finalize()
                .to_vec(),
        };
        hash.iter().map(|b| format!("{b:02X}")).collect()
    }

    /// What it is, for a person.
    pub fn describe(&self) -> String {
        let version = self.body[0];
        let method = match self.body[5] {
            1..=3 => {
                let at = if version == 4 { 6 } else { 10 };
                let bits = number(&self.body, at).map_or(0, u16::from_be_bytes);
                format!("RSA {bits} bits")
            }
            16 => "Elgamal".into(),
            17 => "DSA".into(),
            18 => "ECDH".into(),
            19 => "ECDSA".into(),
            22 => "EdDSA".into(),
            27 => "Ed25519".into(),
            28 => "Ed448".into(),
            other => format!("method {other}"),
        };
        let made = number(&self.body, 1).map_or(0, u32::from_be_bytes);
        let made = chrono::DateTime::from_timestamp(made.into(), 0).unwrap_or_default();
        format!(
            "PGP version {version}, {method}, made {}",
            made.date_naive()
        )
    }
}

/// A packet of the kind `kind` in the newer form.
#[cfg(test)]
pub(super) fn wrap(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xc0 | kind, 255];
    crate::sign::put(&mut out, body);
    out
}

/// What a key server sends for these packets.
#[cfg(test)]
pub(super) fn armour(packets: &[u8]) -> String {
    let data = to_base64(packets);
    let lines: Vec<_> = data.as_bytes().chunks(64).collect();
    let lines: Vec<_> = lines.iter().map(|l| str::from_utf8(l).unwrap()).collect();
    format!(
        "{BEGIN}\r\nComment: made up\r\n\r\n{}\r\n=AAAA\r\n{END}\r\n",
        lines.join("\r\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two sample keys of RFC 9580, appendix A.1 and A.3, without the
    /// packets behind the main key.
    const V4: &str = "xjMEU/NfCxYJKwYBBAHaRw8BAQdAPwmJlL3ZFu1AUxl5NOSofIBzOhKA1i+AEJkuQ+47JAY=";
    const V6: &str = "xioGY4d/4xsAAAAg+U2nu0jWCmHlZ3BqZYfQMxmZu52JGggkLq2EVD34laM=";
    const V4_PRINT: &str = "C959BDBAFA32A2F89A153B678CFDE12197965A9A";
    const V6_PRINT: &str = "CB186C4F0609A697E4D52DFA6C722B0C1F1E27C18A56708F6525EC27BAD9ACC9";

    fn bytes(data: &str) -> Vec<u8> {
        base64(data).unwrap()
    }

    fn found(packets: &[u8]) -> Result<Keys, String> {
        read(&armour(packets))
    }

    /// The numbers of an RSA key of version 4.
    fn rsa() -> Vec<u8> {
        let mut body = vec![4, 0, 0, 0, 0, 1, 0x10, 0x00];
        body.extend([0xc1; 512]);
        body
    }

    #[test]
    fn the_keys_of_the_standard_have_the_fingerprints_it_gives() {
        for (data, print, what) in [
            (V4, V4_PRINT, "PGP version 4, EdDSA, made 2014-08-19"),
            (V6, V6_PRINT, "PGP version 6, Ed25519, made 2022-11-30"),
        ] {
            let all = found(&bytes(data)).unwrap();
            assert_eq!((all.keys.len(), all.unread), (1, 0));
            let key = &all.keys[0];
            assert_eq!(key.fingerprint(), print);
            assert_eq!(key.describe(), what);
            // A line of a keyring has the same key.
            assert_eq!(Key::parse(&key.data()).unwrap(), *key);
        }
        let key = Key::of(&rsa()).unwrap();
        assert_eq!(
            key.describe(),
            "PGP version 4, RSA 4096 bits, made 1970-01-01"
        );
    }

    #[test]
    fn user_ids_go_to_the_key_before_them_and_hide_nothing() {
        let id = |text: &str| wrap(USER_ID, text.as_bytes());
        let mut old = rsa();
        old[0] = 3;
        let long = "x".repeat(LONGEST + 1);
        let all = [
            // Before any key, and behind one that can't be read.
            id("nobody"),
            bytes(V4),
            id("Ana\u{1b}[2J \u{202e}<ana@example.org>\u{e0041}\n"),
            wrap(2, b"a signature"),
            wrap(14, &rsa()),
            id(&long),
            wrap(PUBLIC_KEY, &old),
            id("of the old key"),
            bytes(V6),
            (0..IDS + 3).flat_map(|n| id(&n.to_string())).collect(),
        ];
        let found = found(&all.concat()).unwrap();
        assert_eq!(found.unread, 1);
        let [ana, many] = &found.keys[..] else {
            panic!("{found:?}")
        };
        let short = format!("{}…", "x".repeat(LONGEST));
        assert_eq!(
            ana.ids,
            ["Ana?[2J ?<ana@example.org>?".to_owned(), short],
            "a subkey is no key of its own"
        );
        let sub = Key::of(&rsa()).unwrap().fingerprint();
        assert_eq!((&ana.subkeys[..], &many.subkeys[..]), (&[sub][..], &[][..]));
        assert_eq!((many.ids.len(), many.more), (IDS, 3));
        assert_eq!(many.fingerprint(), V6_PRINT);

        // Another block begins anew.
        let blocks = [
            [bytes(V4), id("Ana")].concat(),
            [id("nobody"), bytes(V6), id("Ben")].concat(),
        ];
        let blocks: String = blocks.iter().map(|b| armour(b)).collect();
        let ids: Vec<_> = read(&blocks).unwrap().keys;
        let ids: Vec<_> = ids.iter().map(|key| &key.ids[..]).collect();
        assert_eq!(ids, [["Ana"], ["Ben"]]);
    }

    #[test]
    fn every_form_of_a_length_is_read() {
        let body = rsa();
        let len = body.len() as u16;
        let [high, low] = len.to_be_bytes();
        let [new_high, new_low] = (len - 192).to_be_bytes();
        let small = &bytes(V4)[2..];
        for (head, body) in [
            (vec![0xc6, small.len() as u8], small),
            (vec![0xc6, new_high + 192, new_low], &body[..]),
            (vec![0xc6, 255, 0, 0, high, low], &body[..]),
            (vec![0x98, small.len() as u8], small),
            (vec![0x99, high, low], &body[..]),
            (vec![0x9a, 0, 0, high, low], &body[..]),
        ] {
            let packets = [&head[..], body, &wrap(USER_ID, b"Ana")].concat();
            let all = found(&packets).unwrap_or_else(|e| panic!("{head:x?}: {e}"));
            assert_eq!(all.keys[0].body, body, "{head:x?}");
            assert_eq!(all.keys[0].ids, ["Ana"], "{head:x?}");
        }
        // A length in parts, one that is left out, and what is no packet.
        for (head, len) in [
            (&[0xc6, 230][..], 230),
            (&[0x9b], body.len()),
            (&[0x18, 51], 51),
        ] {
            let packets = [head, &body[..len]].concat();
            assert_eq!(found(&packets).unwrap_err(), DAMAGED, "{head:x?}");
        }
    }

    #[test]
    fn broken_input_is_an_error_and_never_a_panic() {
        // Cut off anywhere, and with any one byte changed.
        let whole = [bytes(V4), wrap(USER_ID, b"Ana"), wrap(PUBLIC_KEY, &rsa())].concat();
        for end in 1..whole.len() {
            let _ = found(&whole[..end]);
        }
        assert_eq!(found(&whole[..whole.len() - 1]).unwrap_err(), DAMAGED);
        for at in 0..80 {
            for byte in [0, 1, 0x7f, 0xc6, 0xff] {
                let mut other = whole.clone();
                other[at] = byte;
                if let Ok(all) = found(&other) {
                    let _ = all.keys.iter().map(Key::describe).collect::<Vec<_>>();
                }
            }
        }
        // Keys without all of their parts.
        let v6 = &bytes(V6)[2..];
        let mut short = v6.to_vec();
        short[9] -= 1;
        for body in [
            &[][..],
            &[4],
            &[4, 0, 0, 0, 0, 1],
            &[6, 0, 0, 0, 0, 27, 0, 0, 0],
            &[6, 0, 0, 0, 0, 27, 0, 0, 0, 0],
            &v6[..v6.len() - 1],
            &short,
            &[&[4, 0, 0, 0, 0, 1][..], &vec![1; 1 << 16]].concat(),
            &[5, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1],
        ] {
            assert!(Key::of(body).is_err(), "{:x?}", &body[..body.len().min(12)]);
            let all = found(&wrap(PUBLIC_KEY, body)).unwrap();
            assert_eq!((all.keys.len(), all.unread), (0, 1));
        }
        for text in ["", "no key", "-----BEGIN PGP MESSAGE-----"] {
            let why = read(text).unwrap_err();
            assert!(why.contains("no PGP public key"), "{why}");
        }
        for text in [
            BEGIN.to_owned(),
            format!("{BEGIN}\n\n{V4}\n"),
            format!("{BEGIN}\n\n{}\n{END}", &V4[1..]),
            format!("{BEGIN}\n{END}"),
        ] {
            assert_eq!(read(&text).unwrap_err(), DAMAGED, "{text}");
        }
    }

    #[test]
    fn a_private_key_is_refused_with_all_that_came_with_it() {
        for kind in [SECRET_KEY, SECRET_SUBKEY] {
            let packets = [bytes(V4), wrap(kind, b"madeupsecret")].concat();
            let why = found(&packets).unwrap_err();
            assert!(why.contains("private key") && !why.contains("madeup"));
        }
    }
}
