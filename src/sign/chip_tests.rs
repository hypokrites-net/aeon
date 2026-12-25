// SPDX-License-Identifier: BSD-3-Clause
//! The security chip, on made-up bytes: a small TPM 2.0 and a small key store
//! of Windows, both in memory. No test here opens a chip or a key store.

use super::chip::{self, Chip, Found, LABEL, Linux, Nowhere, State, unopened};
use super::keeper::{Ask, Keeper};
use super::platform::{EXPORT, How, LENGTH, PROMPT, Platform, Set, Store, USAGE, exported};
use super::tpm2::{self, Talk};
use super::*;
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::hazmat::PrehashSigner;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use zeroize::Zeroizing;

fn unhex(text: &str) -> Vec<u8> {
    let text: String = text.split_whitespace().collect();
    let two = (0..text.len()).step_by(2);
    two.map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// A person who types these words, and what they were asked.
#[derive(Default)]
struct Typed {
    says: RefCell<Vec<&'static str>>,
    asked: RefCell<Vec<String>>,
}

impl Typed {
    fn say(&self, words: &[&'static str]) {
        *self.says.borrow_mut() = words.iter().rev().copied().collect();
    }
}

impl Ask for Typed {
    fn passphrase(&self, title: &str) -> Result<Zeroizing<String>, String> {
        self.asked.borrow_mut().push(title.to_owned());
        let said = self.says.borrow_mut().pop();
        said.map(|s| Zeroizing::new(s.to_owned()))
            .ok_or_else(|| "not signed".into())
    }
}

const WORD: &str = "long enough";

/// A TPM 2.0 that knows only the commands Aeon may send, byte for byte.
struct Soft {
    /// Another one after the chip was cleared.
    seed: u8,
    owner: Vec<u8>,
    sha256: bool,
    p256: bool,
    /// The owner's keys are on.
    on: bool,
    wrong: u32,
    loaded: Vec<(Vec<u8>, [u8; 32], bool)>,
    /// The commands so far, and what is done to each reply.
    sent: Vec<Vec<u8>>,
    change: Box<dyn Fn(usize, Vec<u8>) -> Vec<u8>>,
}

const PARENT: u32 = 0x80ff_fff0;
const CHILD: u32 = 0x80ff_fff1;
const LOCK_AFTER: u32 = 3;

fn two(part: &[u8]) -> Vec<u8> {
    [&(part.len() as u16).to_be_bytes()[..], part].concat()
}

/// Takes a command apart, and stops the test where it is not well-formed.
struct Cut(Vec<u8>);

impl Cut {
    fn take(&mut self, len: usize) -> Vec<u8> {
        self.0.drain(..len).collect()
    }

    fn number(&mut self, len: usize) -> u32 {
        self.take(len).iter().fold(0, |n, b| n << 8 | u32::from(*b))
    }

    fn sized(&mut self) -> Vec<u8> {
        let len = self.number(2) as usize;
        self.take(len)
    }
}

impl Soft {
    fn new() -> Self {
        Self {
            seed: 1,
            owner: Vec::new(),
            sha256: true,
            p256: true,
            on: true,
            wrong: 0,
            loaded: Vec::new(),
            sent: Vec::new(),
            change: Box::new(|_, reply| reply),
        }
    }

    fn answer(&mut self, command: &[u8]) -> Result<Vec<u8>, u32> {
        let mut cut = Cut(command.to_vec());
        let (tag, len, code) = (cut.number(2), cut.number(4), cut.number(4));
        assert_eq!(len as usize, command.len());
        if code == 0x17a {
            assert_eq!(tag, 0x8001);
            let (kind, from, count) = (cut.number(4), cut.number(4), cut.number(4));
            assert!(cut.0.is_empty());
            return Ok([&[0][..], &kind.to_be_bytes(), &self.can(kind, from, count)].concat());
        }
        assert_eq!(tag, 0x8002);
        let on = cut.number(4);
        assert_eq!(cut.number(4) as usize, 9 + usize::from(command[26]));
        assert_eq!((cut.number(4), cut.sized()), (0x4000_0009, vec![]));
        assert_eq!(cut.number(1), 0);
        let password = cut.sized();
        let session = |handle: Option<u32>, params: Vec<u8>| {
            let handle = handle.map(u32::to_be_bytes);
            let len = (params.len() as u32).to_be_bytes();
            let end = [0, 0, 1, 0, 0];
            [handle.as_ref().map_or(&[][..], |h| h), &len, &params, &end].concat()
        };
        let known = match code {
            0x131 => 0x4000_0001,
            0x15d => CHILD,
            _ => PARENT,
        };
        if on != known {
            return Err(0x18b);
        }
        match code {
            0x131 | 0x153 => {
                let mut sensitive = Cut(cut.sized());
                let new = sensitive.sized();
                assert_eq!((sensitive.sized(), sensitive.0), (vec![], vec![]));
                let public = cut.sized();
                assert_eq!(cut.0, [0; 6]);
                let area = public.strip_suffix(&[0; 4]).unwrap();
                if code == 0x131 {
                    if !self.on {
                        return Err(0x185);
                    }
                    if password != self.owner {
                        return Err(0x9a2);
                    }
                    let out = [two(&[area, &[0; 68]].concat()), two(&[]), two(&[7; 32])];
                    let ticket = [&[0x80, 0x21, 0x40, 0, 0, 1][..], &two(&[8; 32]), &two(&[9])];
                    return Ok(session(
                        Some(PARENT),
                        [out.concat(), ticket.concat()].concat(),
                    ));
                }
                // Fixed to the chip and its parent, made by it, for its own
                // password, only signs. Without one it does not lock.
                let locks = if new.is_empty() { 0x400 } else { 0 };
                assert_eq!(area[4..8], (0x0004_0072u32 | locks).to_be_bytes());
                let mut secret = [0x11; 32];
                secret[..8].copy_from_slice(&(self.sent.len() as u64).to_be_bytes());
                let key = SigningKey::from_slice(&secret).unwrap();
                let point = key.verifying_key().to_encoded_point(false);
                let (x, y) = point.as_bytes()[1..].split_at(32);
                let public = [area, &two(x), &two(y)].concat();
                let private = [&[self.seed][..], &secret, &new].concat();
                let ticket = [&[0x80, 0x21, 0x40, 0, 0, 1][..], &two(&[8; 32])].concat();
                let out = [two(&private), two(&public), two(&[5; 9]), two(&[7; 32])];
                Ok(session(None, [out.concat(), ticket].concat()))
            }
            0x157 => {
                assert!(password.is_empty());
                let (private, public) = (cut.sized(), cut.sized());
                assert!(cut.0.is_empty());
                if private.first() != Some(&self.seed) || private.len() < 33 {
                    return Err(0x1df);
                }
                let secret = private[1..33].try_into().unwrap();
                let locks = public[6] & 4 == 0;
                self.loaded.push((private[33..].to_vec(), secret, locks));
                Ok(session(Some(CHILD), two(&[3; 34])))
            }
            0x15d => {
                let digest = cut.sized();
                assert_eq!(digest.len(), 32);
                assert_eq!(cut.0, unhex("0010 8024 40000007 0000"));
                let (word, secret, locks) = self.loaded.last().unwrap();
                if *locks && self.wrong >= LOCK_AFTER {
                    return Err(0x921);
                }
                if *word != password {
                    self.wrong += 1;
                    return Err(0x98e);
                }
                let key = SigningKey::from_slice(secret).unwrap();
                let made: p256::ecdsa::Signature = key.sign_prehash(&digest).unwrap();
                // Without the zeros in front, as a chip may give it.
                let bytes = made.to_bytes();
                let (r, s) = bytes.split_at(32);
                let short = |n: &[u8]| {
                    let from = n.iter().position(|b| *b != 0).unwrap();
                    two(&n[from..])
                };
                let made = [unhex("0018 000b"), short(r), short(s)].concat();
                Ok(session(None, made))
            }
            other => panic!("the command {other:#x} is not one of Aeon's"),
        }
    }

    fn can(&self, kind: u32, from: u32, count: u32) -> Vec<u8> {
        let all: Vec<(u32, Vec<u8>)> = match kind {
            0 => [
                (0x04, true),
                (0x0b, self.sha256),
                (0x18, true),
                (0x23, true),
            ]
            .into_iter()
            .filter(|(_, there)| *there)
            .map(|(n, _)| (n, [&(n as u16).to_be_bytes()[..], &[0, 0, 0, 1]].concat()))
            .collect(),
            6 => {
                let locked = u32::from(self.wrong >= LOCK_AFTER) << 9;
                let on = u32::from(self.on) << 1 | 1;
                [(0x105, 0x494e_5443), (0x200, locked), (0x201, on)]
                    .into_iter()
                    .map(|(n, v): (u32, u32)| (n, [n.to_be_bytes(), v.to_be_bytes()].concat()))
                    .collect()
            }
            8 => [(3u16, self.p256), (4, true)]
                .into_iter()
                .filter(|(_, there)| *there)
                .map(|(n, _)| (n.into(), n.to_be_bytes().to_vec()))
                .collect(),
            _ => panic!(),
        };
        let some: Vec<_> = all.into_iter().filter(|(n, _)| *n >= from).collect();
        let some = &some[..some.len().min(count as usize)];
        let items: Vec<u8> = some.iter().flat_map(|(_, item)| item.clone()).collect();
        [&(some.len() as u32).to_be_bytes()[..], &items].concat()
    }
}

#[derive(Clone)]
struct Shared(Rc<RefCell<Soft>>);

impl Talk for Shared {
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, String> {
        let mut soft = self.0.borrow_mut();
        let answer = soft.answer(command);
        let at = soft.sent.len();
        soft.sent.push(command.to_vec());
        let sessions = command[1] == 2 && answer.is_ok();
        let (code, body) = match answer {
            Ok(body) => (0, body),
            Err(code) => (code, Vec::new()),
        };
        let tag = if sessions { [0x80, 2] } else { [0x80, 1] };
        let len = (10 + body.len() as u32).to_be_bytes();
        let reply = [&tag[..], &len, &code.to_be_bytes(), &body].concat();
        Ok((soft.change)(at, reply))
    }
}

type Seen = Rc<RefCell<Soft>>;

/// A chip, and the way in to see and change it.
fn soft() -> (Seen, Linux<impl Fn() -> Result<Shared, Found>>) {
    let soft = Rc::new(RefCell::new(Soft::new()));
    let shared = Shared(soft.clone());
    (soft, Linux(move || Ok(shared.clone())))
}

fn keeper<'a>(root: &Path, ask: &'a Typed, chip: &'a dyn Chip) -> Keeper<'a> {
    Keeper {
        dir: super::keys::folder(root),
        ask,
        rounds: 2,
        chip,
        #[cfg(windows)]
        account: &super::fake::ACCOUNT,
    }
}

fn order(asks: bool, keep: Option<&str>) -> Value {
    json!({"op": "make", "who": "Ana", "asks": asks, "passphrase": false, "keep": keep,
        "first": {"event": "identity", "op": "create", "kind": "person", "name": "Ana"}})
}

/// Make a key: its public half, checked by what it said first, and how it
/// is kept.
fn make(keeper: &Keeper, asks: bool, keep: Option<&str>) -> Result<(Public, Value), String> {
    let made = keeper.answer(&order(asks, keep))?;
    let first = made["first"].as_object().unwrap();
    let key = Public::parse(first["key"].as_str().unwrap()).unwrap();
    let text = message(Purpose::Statement, &crate::identity::statement(first));
    assert_eq!(verify(&key, &text, first["sig"].as_str().unwrap()), Ok(()));
    assert_eq!(first["signer"], key.fingerprint());
    Ok((key, made))
}

const STATEMENT: &str = r#"{"event":"strike","run_id":"r1","reason":"no net"}"#;

/// Sign two things, and check both.
fn sign(keeper: &Keeper, key: &Public) -> Result<Vec<String>, String> {
    let items = [
        json!({"purpose": "statement", "text": STATEMENT}),
        json!({"purpose": "record", "text": "{}"}),
    ];
    let answer = keeper.answer(&json!({"op": "sign", "key": key.line(), "items": items}))?;
    let made: Vec<String> = serde_json::from_value(answer["signatures"].clone()).unwrap();
    assert_eq!(made.len(), 2);
    let texts = [
        message(Purpose::Statement, STATEMENT),
        message(Purpose::Record, "{}"),
    ];
    for (text, sig) in texts.iter().zip(&made) {
        assert_eq!(verify(key, text, sig), Ok(()));
    }
    Ok(made)
}

/// What is done with the key of a retired identity.
fn withdraw(keeper: &Keeper, key: &Public) {
    let request = json!({"op": "withdraw", "key": key.line()});
    keeper.answer(&request).unwrap();
    fs::remove_file(keeper.dir.join(super::keys::stem(key) + ".json")).unwrap();
}

/// The files of keys, without the note of the one being made.
fn files(keeper: &Keeper) -> Vec<String> {
    let all = fs::read_dir(&keeper.dir).into_iter().flatten().flatten();
    let names = all.map(|e| e.file_name().to_string_lossy().into_owned());
    names.filter(|n| n != "chip.begun").collect()
}

/// The storage key as the TCG describes it, and the commands around a key,
/// written down by hand.
#[test]
fn the_commands_are_those_of_the_specification() {
    let (soft, chip) = soft();
    let root = crate::scratch::test_dir("chip-commands");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask, &chip);
    make(&keeper, false, Some("chip")).unwrap();
    let sent = &soft.borrow().sent;
    let primary = "8002 00000043 00000131 40000001 00000009 40000009 0000 00 0000
        0004 0000 0000 001a 0023 000b 00030472 0000 0006 0080 0043 0010 0003 0010 0000 0000
        0000 00000000";
    let create = "8002 00000041 00000153 80fffff0 00000009 40000009 0000 00 0000
        0004 0000 0000 0018 0023 000b 00040472 0000 0010 0018 000b 0003 0010 0000 0000
        0000 00000000";
    let manufacturer = "8001 00000016 0000017a 00000006 00000105 00000001";
    assert_eq!(sent[0], unhex(manufacturer));
    let made: Vec<_> = sent.iter().filter(|c| c[1] == 2).collect();
    assert_eq!(*made[0], unhex(primary));
    assert_eq!(*made[1], unhex(create));
}

#[test]
fn a_key_in_a_tpm_2_signs_and_only_with_its_passphrase() {
    let (soft, chip) = soft();
    let root = crate::scratch::test_dir("chip-tpm2");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask, &chip);
    ask.say(&[WORD, WORD]);
    // Not asked for by name: the chip is the first choice.
    let (person, made) = make(&keeper, true, None).unwrap();
    assert_eq!(made["first"]["keeping"], "chip");
    assert_eq!(made["said"], json!([]));
    assert_eq!(person.describe(), "ECDSA P-256");
    let (machine, _) = make(&keeper, false, Some("chip")).unwrap();
    assert_ne!(person, machine);

    ask.say(&[WORD]);
    ask.asked.borrow_mut().clear();
    sign(&keeper, &person).unwrap();
    let asked = ask.asked.borrow().clone();
    assert_eq!(asked.len(), 1, "once for all of them");
    let head = format!(
        "Key of Ana, {} (key in the security chip). Sign: leave the run out",
        person.fingerprint()
    );
    assert!(asked[0].starts_with(&head), "{asked:?}");
    // The passphrase itself is told to nobody.
    for sent in &soft.borrow().sent {
        assert!(!sent.windows(WORD.len()).any(|w| w == WORD.as_bytes()));
    }

    // A wrong one signs nothing, and after some the chip locks: also for the
    // right one, but not for a key that has none.
    for _ in 0..LOCK_AFTER {
        ask.say(&["long enouGh"]);
        let why = sign(&keeper, &person).unwrap_err();
        assert!(why.starts_with("that is not the passphrase"), "{why}");
    }
    ask.say(&[WORD]);
    assert_eq!(sign(&keeper, &person).unwrap_err(), chip::LOCKED);
    assert_eq!(chip.look().state, State::Locked);
    sign(&keeper, &machine).unwrap();
    // No new key of a person then, also not a software key, unless asked for.
    let before = files(&keeper);
    ask.say(&[WORD, WORD]);
    let why = make(&keeper, true, None).unwrap_err();
    assert!(
        why.starts_with(chip::LOCKED) && why.contains("--keep software"),
        "{why}"
    );
    assert_eq!(files(&keeper), before);
    make(&keeper, false, None).unwrap();

    // Its file is all there is of it.
    let count = files(&keeper).len();
    withdraw(&keeper, &person);
    assert!(sign(&keeper, &person).is_err());
    assert_eq!(files(&keeper).len(), count - 2);
}

#[test]
fn a_cleared_chip_has_lost_the_key_and_nothing_takes_its_place() {
    let (soft, chip) = soft();
    let root = crate::scratch::test_dir("chip-cleared");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask, &chip);
    let (key, _) = make(&keeper, false, None).unwrap();
    sign(&keeper, &key).unwrap();
    let before = files(&keeper);
    soft.borrow_mut().seed = 2;
    assert_eq!(sign(&keeper, &key).unwrap_err(), chip::GONE);
    assert_eq!(files(&keeper), before);
}

/// Gives these replies, whatever it is asked.
struct Replay(Vec<Vec<u8>>);

impl Talk for Replay {
    fn send(&mut self, _: &[u8]) -> Result<Vec<u8>, String> {
        Ok(self.0.remove(0))
    }
}

/// Every reply, cut at every place, with every byte changed in turn, and with
/// one too many: nothing of it is used that is not what was asked for.
#[test]
fn no_damaged_reply_is_used() {
    let shared = Shared(Rc::new(RefCell::new(Soft::new())));
    let replies = Rc::new(RefCell::new(Vec::new()));
    let kept = replies.clone();
    shared.0.borrow_mut().change = Box::new(move |_, reply| {
        kept.borrow_mut().push(reply.clone());
        reply
    });
    let mut chip = shared.clone();
    let found = tpm2::look(&mut chip);
    let look = replies.take();
    let (key, wrapped) = tpm2::make(&mut chip, &[]).unwrap();
    let make = replies.take();
    let digest = [[6; 32]];
    let made = tpm2::sign(&mut chip, &wrapped, &[], &digest).unwrap();
    let sign = replies.take();
    assert_eq!((look.len(), make.len(), sign.len()), (5, 2, 3));

    // `never`: what is refused in any case. The beginning of a reply is, and
    // what a capability says it is about.
    let each = |good: &[Vec<u8>], head: usize, check: &dyn Fn(Replay, bool, &str)| {
        for (step, reply) in good.iter().enumerate() {
            let mut all = good.to_vec();
            for at in 0..reply.len() {
                let place = format!("reply {step}, byte {at}");
                all[step] = reply[..at].to_vec();
                check(Replay(all.clone()), true, &place);
                all[step] = reply.clone();
                all[step][at] ^= 0x41;
                check(Replay(all.clone()), at < head && at != 10, &place);
            }
            all[step] = [&reply[..], &[0]].concat();
            check(Replay(all), true, &format!("reply {step}, too long"));
        }
    };
    each(&look, 15, &|mut chip, never, place| {
        let now = tpm2::look(&mut chip);
        assert!(!never || now.state == State::Failed, "{place}: {now:?}");
        assert!(now.maker.len() <= 4 && now.version == found.version);
    });
    each(&make, 10, &|mut chip, never, place| {
        if let Ok((now, held)) = tpm2::make(&mut chip, &[]) {
            assert!(!never, "{place}");
            assert_eq!((&now, &held.public), (&key, &wrapped.public), "{place}");
        }
    });
    each(&sign, 10, &|mut chip, never, place| {
        if let Ok(now) = tpm2::sign(&mut chip, &wrapped, &[], &digest) {
            assert!(!never && now.len() == 1 && now[0].len() == 64, "{place}");
        }
    });
    // Well-formed, but with a second property where one was asked for, and
    // with a length that is too short.
    let more =
        unhex("8001 00000023 00000000 00 00000006 00000002 00000105 494e5443 00000106 00000000");
    for (first, good) in [(look[0].clone(), true), (more, false)] {
        let mut all = look.clone();
        all[0] = first;
        assert_eq!(tpm2::look(&mut Replay(all)).state == State::Ready, good);
    }
    let mut all = look.clone();
    all[0][5] -= 1;
    assert_eq!(tpm2::look(&mut Replay(all)).state, State::Failed);
    // One that is well-formed and longer than any chip's.
    for (more, good) in [(0, true), (1, false)] {
        let params = tpm2::LONGEST - 10 - 4 - 4 - 5 + more;
        let numbers = [params as u32 + 23, 0, PARENT, params as u32];
        let numbers = numbers.map(u32::to_be_bytes).concat();
        let long = [&[0x80, 2][..], &numbers, &vec![0; params], &[0, 0, 1, 0, 0]].concat();
        let replies = vec![long, make[1].clone()];
        assert_eq!(tpm2::make(&mut Replay(replies), &[]).is_ok(), good);
    }
    assert_eq!(made[0].len(), 64);
}

/// A signature that came back changed goes to nobody.
#[test]
fn a_signature_that_does_not_fit_is_not_given_on() {
    let (soft, chip) = soft();
    let root = crate::scratch::test_dir("chip-misfit");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask, &chip);
    let (key, _) = make(&keeper, false, Some("chip")).unwrap();
    let before = files(&keeper);
    for back in [6, 40] {
        let bend = move |command_is_sign: bool, mut reply: Vec<u8>| {
            if command_is_sign {
                let at = reply.len() - back;
                reply[at] ^= 1;
            }
            reply
        };
        // Only a signature's reply has this length and beginning.
        let is_sign = |reply: &[u8]| reply.get(14..18) == Some(&[0, 0x18, 0, 0x0b]);
        soft.borrow_mut().change = Box::new(move |_, reply| bend(is_sign(&reply), reply));
        for why in [
            sign(&keeper, &key).unwrap_err(),
            make(&keeper, false, Some("chip")).unwrap_err(),
        ] {
            assert!(why.contains("a signature that does not fit"), "{why}");
        }
        assert_eq!(files(&keeper), before);
    }
}

/// A chip that gives the same key twice takes nothing from the first.
#[test]
fn a_key_that_is_here_already_is_not_replaced() {
    let root = crate::scratch::test_dir("chip-twice");
    let ask = Typed::default();
    let (_, chip) = soft();
    let first = keeper(&root, &ask, &chip);
    let (key, _) = make(&first, false, None).unwrap();
    let before = files(&first);
    let (_, again) = soft();
    let why = make(&keeper(&root, &ask, &again), false, None).unwrap_err();
    assert!(why.contains("a key that is here already"), "{why}");
    assert_eq!(files(&first), before);
    sign(&first, &key).unwrap();
    // And no key asks its person without something to ask for.
    for (asks, password) in [(true, &[][..]), (false, b"word")] {
        let order = chip::Order {
            who: "Ana",
            label: "Aeon Ana",
            asks,
            password,
        };
        assert!(chip.make(&order).is_err());
    }
}

/// The codes of a chip at each command in turn: each has its words, and none
/// ends in a software key.
#[test]
fn every_code_of_the_chip_is_said_and_makes_no_software_key() {
    let (soft, chip) = soft();
    let root = crate::scratch::test_dir("chip-codes");
    let ask = Typed::default();
    let keeper = keeper(&root, &ask, &chip);
    let (key, _) = make(&keeper, false, Some("chip")).unwrap();
    let before = files(&keeper);
    for (code, says) in [
        (0x100, "switched off"),
        (0x101, "failed its own test"),
        (0x120, "switched off"),
        (0x14b, "no room"),
        (0x185, "switched off"),
        (0x2c3, "SHA-1"),
        (0x902, "no room"),
        (0x903, "no room"),
        (0x904, "no room"),
        (0x90a, "busy"),
        (0x921, "locked"),
        (0x922, "busy"),
        (0x9a2, "pass"),
        (0x98e, "pass"),
        (0x1df, "cleared or exchanged"),
        (0x143, "code 0x143"),
        (0x000b_0143, "code 0xb0143"),
        (u32::MAX, "code 0xffffffff"),
    ] {
        // Behind the five questions about what it can.
        for step in 5..14 {
            let start = soft.borrow().sent.len();
            let which = if step < 10 { step } else { step - 10 };
            soft.borrow_mut().change = Box::new(move |n, reply| match n == start + which {
                true => [&unhex("8001 0000000a")[..], &u32::to_be_bytes(code)].concat(),
                false => reply,
            });
            let why = match step < 10 {
                true => make(&keeper, false, None).unwrap_err(),
                false => sign(&keeper, &key).unwrap_err(),
            };
            assert!(why.contains(says), "{code:#x} at {step}: {why}");
            assert_eq!(files(&keeper), before);
        }
    }
    soft.borrow_mut().change = Box::new(|_, reply| reply);
    soft.borrow_mut().owner = b"theirs".to_vec();
    let why = sign(&keeper, &key).unwrap_err();
    assert!(why.contains("set a password of their own"), "{why}");
}

#[test]
fn what_a_chip_can_is_said_and_only_then_a_software_key_is_made() {
    let root = crate::scratch::test_dir("chip-look");
    let ask = Typed::default();
    type Turn = fn(&mut Soft);
    let turns: [(Turn, State, &str); 5] = [
        (|_| {}, State::Ready, ""),
        (|s| s.on = false, State::Off, "switched off"),
        (|s| s.sha256 = false, State::Unfit, "only with SHA-1"),
        (|s| s.p256 = false, State::Unfit, "no keys of the kind"),
        (|s| s.wrong = 9, State::Locked, "is locked"),
    ];
    for (turn, state, why) in turns {
        let (soft, chip) = soft();
        turn(&mut soft.borrow_mut());
        let found = chip.look();
        assert_eq!((found.state, &*found.version), (state, "2.0"));
        assert!(found.why.contains(why), "{found:?}");
        assert_eq!(found.maker, "INTC");
        assert!(
            soft.borrow()
                .sent
                .iter()
                .all(|c| c[6..10] == [0, 0, 1, 0x7a])
        );
        let keeper = keeper(&root, &ask, &chip);
        let named = make(&keeper, false, Some("chip"));
        if matches!(state, State::Ready | State::Locked) {
            let (key, made) = named.unwrap();
            assert_eq!(made["first"]["keeping"], "chip");
            withdraw(&keeper, &key);
            continue;
        }
        let refused = named.unwrap_err();
        assert!(refused.contains(why) && refused.contains("No key was made"));
        // Nobody named the chip: a software key, and why.
        let (_, made) = make(&keeper, false, None).unwrap();
        assert_eq!(made["first"]["keeping"], "software");
        let said = made["said"][0].as_str().unwrap();
        assert!(
            said.contains("the weaker kind") && said.contains(why),
            "{said}"
        );
    }
    let nowhere = keeper(&root, &ask, &Nowhere);
    let (_, made) = make(&nowhere, false, None).unwrap();
    assert!(
        made["said"][0]
            .as_str()
            .unwrap()
            .contains("no security chip")
    );
    assert!(make(&nowhere, false, Some("chip")).is_err());
    assert_eq!(
        make(&nowhere, false, Some("software")).unwrap().1["said"],
        json!([])
    );
    assert!(nowhere.answer(&order(false, Some("cloud"))).is_err());
}

#[test]
fn a_device_that_does_not_open_says_why() {
    use std::io::{Error, ErrorKind};
    let of = |kind, chip| unopened(&Error::from(kind), chip);
    for (kind, chip, state, version, why) in [
        (
            ErrorKind::NotFound,
            None,
            State::Absent,
            "",
            "no security chip",
        ),
        (
            ErrorKind::PermissionDenied,
            Some("2"),
            State::NoRight,
            "2.0",
            "has no right",
        ),
        (
            ErrorKind::NotFound,
            Some("1"),
            State::Unfit,
            "1.2",
            "under Windows only",
        ),
        (
            ErrorKind::NotFound,
            Some("?"),
            State::Failed,
            "",
            "/dev/tpmrm0",
        ),
        (ErrorKind::ResourceBusy, Some("2"), State::Failed, "2.0", ""),
    ] {
        let found = of(kind, chip);
        assert_eq!((found.state, &*found.version), (state, version));
        assert!(found.why.contains(why), "{found:?}");
    }
    let said = chip::describe(&of(ErrorKind::PermissionDenied, Some("2")).json());
    assert!(said.starts_with("security chip: TPM 2.0, no-right\n  this account has no right"));
    assert!(said.ends_with("\nnew keys are software keys"));
    let (_, chip) = soft();
    let said = chip::describe(&chip.look().json());
    assert_eq!(
        said,
        "security chip: TPM 2.0 (maker INTC), ready\n  it is used for keys of the kind \
         ECDSA P-256, signatures with SHA-256\nnew keys are made in the chip"
    );
}

/// The RSA key of RFC 7515, A.2, which is published with its private half.
const N: &str = "ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp-Vaw-4qPCJrcS2mJPMEz\
     P1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOWvG6b32690r2jZ47soMZo9wGzjb_7OMg0LOL-bSf6\
     3kpaSHSXndS5z5rexMdbBYUsLA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uDZlxvb3qCo5Zw\
     Kh9kG4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2PAcDTW9gb54h4FRW\
     yuXpoQ";
const D: &str = "Eq5xpGnNCivDflJsRQBXHx1hdR1k6Ulwe2JZD50LpXyWPEAeP88vLNO97IjlA7_GQ5sLKMgvfTeXZx9SE-7Y\
     wVol2NXOoAJe46sui395IW_GO-pWJ1O0BkTGoVEn2bKVRUCgu-GjBVaYLU6f3l9kJfFNS3E0QbVdxzubSu3M\
     kqzjkn439X0M_V51gfpRLI9JYanrC4D4qAdGcopV_0ZHHzQlBjudU2QvXt4ehNYTCBr6XCLQUShb1juUO1Zd\
     iYoFaFQT5Tw8bGUl_x_jTj3ccPDVZFD9pIuhLhBOneufuBiB4cS98l2SR_RQyGWSeWjnczT0QU91p1DhOVRu\
     OopznQ";

fn web(text: &str) -> Vec<u8> {
    let mut text = text.replace('-', "+").replace('_', "/");
    while !text.len().is_multiple_of(4) {
        text.push('=');
    }
    base64(&text).unwrap()
}

/// PKCS#1 v1.5 with SHA-256, as a TPM 1.2 signs.
fn rsa_signature(digest: &[u8]) -> Vec<u8> {
    let info = unhex("00 3031300d060960864801650304020105000420");
    let fill = 256 - 2 - info.len() - 32;
    let block = [&[0, 1][..], &vec![0xff; fill], &info, digest].concat();
    let [n, d, m] = [web(N), web(D), block].map(|b| BigUint::from_bytes_be(&b));
    let made = m.modpow(&d, &n).to_bytes_be();
    [vec![0; 256 - made.len()], made].concat()
}

/// The key store of Windows, in memory.
struct Win {
    version: Result<u32, u32>,
    hardware: Result<bool, u32>,
    /// It fails with these codes.
    create: Option<u32>,
    sign: Option<u32>,
    delete: Option<u32>,
    /// A key gets these whatever was asked for.
    export: u32,
    prompt: Option<u32>,
    keys: BTreeMap<String, (u8, Vec<Set>)>,
    used: Vec<(String, bool, Option<String>)>,
    /// Aeon is stopped while the key is being made.
    stops: bool,
}

fn win(version: u32) -> Platform<RefCell<Win>> {
    Platform(RefCell::new(Win {
        version: Ok(version),
        hardware: Ok(true),
        create: None,
        sign: None,
        delete: None,
        export: 0,
        prompt: None,
        keys: BTreeMap::new(),
        used: Vec::new(),
        stops: false,
    }))
}

const NO_KEY: u32 = 0x8009_0016;

impl Store for RefCell<Win> {
    fn version(&self) -> Result<u32, u32> {
        self.borrow().version
    }

    fn chip(&self) -> Result<Box<dyn Talk>, u32> {
        Ok(Box::new(Shared(Rc::new(RefCell::new(Soft::new())))))
    }

    fn hardware(&self) -> Result<bool, u32> {
        self.borrow().hardware
    }

    fn create(&self, algorithm: &str, label: &str, set: &[Set]) -> Result<(), u32> {
        let mut win = self.borrow_mut();
        if let Some(code) = win.create {
            return Err(code);
        }
        let rsa = win.version == Ok(1);
        assert_eq!(algorithm, if rsa { "RSA" } else { "ECDSA_P256" });
        assert_eq!(set.contains(&Set::Number(LENGTH, 2048)), rsa);
        assert!(set.contains(&Set::Number(EXPORT, 0)) && set.contains(&Set::Number(USAGE, 2)));
        let seed = 0x21 + win.keys.len() as u8;
        let old = win.keys.insert(label.into(), (seed, set.to_vec()));
        assert!(old.is_none());
        assert!(!win.stops, "stopped");
        Ok(())
    }

    fn number(&self, label: &str, property: &str) -> Result<u32, u32> {
        let win = self.borrow();
        let (_, set) = win.keys.get(label).ok_or(NO_KEY)?;
        let asks = set.iter().find_map(|s| match s {
            Set::Prompt(flags, ..) => Some(*flags),
            Set::Number(..) => None,
        });
        match property {
            EXPORT => Ok(win.export),
            PROMPT => win.prompt.or(asks).ok_or(0x8009_0011),
            _ => panic!(),
        }
    }

    fn public(&self, label: &str, form: &str) -> Result<Vec<u8>, u32> {
        let win = self.borrow();
        let (seed, _) = win.keys.get(label).ok_or(NO_KEY)?;
        Ok(match form {
            "RSAPUBLICBLOB" => rsa_blob(),
            "ECCPUBLICBLOB" => ecc_blob(*seed),
            _ => panic!(),
        })
    }

    fn sign(&self, label: &str, how: &How, digests: &[[u8; 32]]) -> Result<Vec<Vec<u8>>, u32> {
        let mut win = self.borrow_mut();
        let used = (label.into(), how.rsa, how.says.map(str::to_owned));
        win.used.push(used);
        if let Some(code) = win.sign {
            return Err(code);
        }
        let (seed, set) = win.keys.get(label).ok_or(NO_KEY)?;
        if how.says.is_none() && set.iter().any(|s| matches!(s, Set::Prompt(..))) {
            return Err(0x8009_0022);
        }
        let key = SigningKey::from_slice(&[*seed; 32]).unwrap();
        let one = |digest: &[u8; 32]| match how.rsa {
            true => rsa_signature(digest),
            false => {
                let made: p256::ecdsa::Signature = key.sign_prehash(digest).unwrap();
                made.to_bytes().to_vec()
            }
        };
        Ok(digests.iter().map(one).collect())
    }

    fn delete(&self, label: &str) -> Result<(), u32> {
        let mut win = self.borrow_mut();
        if let Some(code) = win.delete {
            return Err(code);
        }
        win.keys.remove(label).map(drop).ok_or(NO_KEY)
    }
}

fn ecc_blob(seed: u8) -> Vec<u8> {
    let key = SigningKey::from_slice(&[seed; 32]).unwrap();
    let point = key.verifying_key().to_encoded_point(false);
    [b"ECS1\x20\0\0\0", &point.as_bytes()[1..]].concat()
}

fn rsa_blob() -> Vec<u8> {
    let numbers = [2048u32, 3, 256, 0, 0].map(u32::to_le_bytes).concat();
    [b"RSA1", &numbers[..], &[1, 0, 1], &web(N)].concat()
}

#[test]
fn windows_keeps_a_key_in_a_chip_of_both_versions() {
    for (version, kind) in [(2, "ECDSA P-256"), (1, "RSA 2048 bits")] {
        let root = crate::scratch::test_dir("chip-windows");
        let (ask, chip) = (Typed::default(), win(version));
        let keeper = keeper(&root, &ask, &chip);
        let (key, made) = make(&keeper, true, None).unwrap();
        assert_eq!(key.describe(), kind);
        assert_eq!(made["first"]["keeping"], "chip");
        // It is called after its person, and Windows asks with its name.
        let label = chip.0.borrow().keys.keys().next().unwrap().clone();
        assert!(label.starts_with("Aeon Ana "), "{label}");
        let prompt = chip.0.borrow().keys[&label].1.last().unwrap().clone();
        assert!(matches!(prompt, Set::Prompt(2, _, name, text)
            if name == label && text.contains("Ana")));
        chip.0.borrow_mut().used.clear();
        sign(&keeper, &key).unwrap();
        let used = chip.0.borrow().used.clone();
        assert_eq!(used.len(), 1, "one question");
        let says = used[0].2.as_ref().unwrap();
        let head = format!(
            "Key of Ana, {} (key in the security chip)",
            key.fingerprint()
        );
        assert!(says.starts_with(&head) && says.contains("no net"), "{says}");
        assert_eq!(used[0].1, version == 1);
        // On the terminal nobody is asked.
        assert!(ask.asked.borrow().is_empty());
        let note = files(&keeper).into_iter().find(|n| n.ends_with(".json"));
        let note = fs::read_to_string(keeper.dir.join(note.unwrap())).unwrap();
        let note: Value = serde_json::from_str(&note).unwrap();
        assert_eq!(
            (&note["label"], &note["guard"]),
            (&json!(label), &json!("chip"))
        );

        // The same label, another key.
        let kept = chip.0.borrow().keys.clone();
        if version == 2 {
            chip.0.borrow_mut().keys.get_mut(&label).unwrap().0 = 0x55;
            let why = sign(&keeper, &key).unwrap_err();
            assert!(why.contains("another key with this label"), "{why}");
        }
        chip.0.borrow_mut().keys.clear();
        assert_eq!(sign(&keeper, &key).unwrap_err(), chip::GONE);
        chip.0.borrow_mut().keys = kept;
        withdraw(&keeper, &key);
        assert!(chip.0.borrow().keys.is_empty() && files(&keeper).is_empty());
    }
    // One that asks nobody: Windows must not ask either.
    let root = crate::scratch::test_dir("chip-windows-silent");
    let (ask, chip) = (Typed::default(), win(2));
    let keeper = keeper(&root, &ask, &chip);
    let (key, _) = make(&keeper, false, None).unwrap();
    sign(&keeper, &key).unwrap();
    assert!(
        chip.0
            .borrow()
            .used
            .iter()
            .all(|(_, _, says)| says.is_none())
    );
}

/// Whatever is wrong with a new key in Windows' store, it is deleted there
/// and nothing is kept here.
#[test]
fn a_new_key_that_is_not_right_is_deleted() {
    type Turn = fn(&mut Win);
    let turns: [(Turn, u32, &str); 7] = [
        (|w| w.export = 1, 2, "can be copied"),
        (|w| w.prompt = Some(0), 2, "one with a passphrase"),
        (|w| w.sign = Some(0x8009_0036), 2, "not signed"),
        (|w| w.sign = Some(0x8009_0029), 1, "only with SHA-1"),
        (|w| w.sign = Some(0x8028_0921), 2, "is locked"),
        (|w| w.create = Some(0x8009_0023), 2, "no room"),
        (|w| w.create = Some(0x8009_0020), 2, "code 0x80090020"),
    ];
    let root = crate::scratch::test_dir("chip-not-right");
    let ask = Typed::default();
    for (turn, version, says) in turns {
        let chip = win(version);
        turn(&mut chip.0.borrow_mut());
        let keeper = keeper(&root, &ask, &chip);
        let why = make(&keeper, true, None).unwrap_err();
        assert!(
            why.contains(says) && why.contains("No key was made"),
            "{why}"
        );
        assert!(chip.0.borrow().keys.is_empty(), "{says}");
        assert!(files(&keeper).is_empty(), "{says}");
    }
}

#[test]
fn a_key_that_was_only_begun_is_cleared_away_and_no_other() {
    let root = crate::scratch::test_dir("chip-begun");
    let (ask, chip) = (Typed::default(), win(2));
    let keeper = keeper(&root, &ask, &chip);
    let (key, _) = make(&keeper, false, None).unwrap();
    let mine = chip.0.borrow().keys.keys().next().unwrap().clone();
    // Aeon is stopped when the key is in the chip and nowhere else.
    chip.0.borrow_mut().stops = true;
    let stopped =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(&keeper, false, None)));
    assert!(stopped.is_err());
    chip.0.borrow_mut().stops = false;
    let left: Vec<_> = chip.0.borrow().keys.keys().cloned().collect();
    assert_eq!(left.len(), 2);
    let begun = left.into_iter().find(|l| *l != mine).unwrap();
    let note = keeper.dir.join("chip.begun");
    assert_eq!(fs::read_to_string(&note).unwrap(), begun);
    // While the chip does not let go of it, no other is begun.
    chip.0.borrow_mut().delete = Some(0x8009_0020);
    let why = make(&keeper, false, None).unwrap_err();
    assert!(why.contains(&begun) && why.contains("still in the security chip"));
    assert_eq!(fs::read_to_string(&note).unwrap(), begun);
    chip.0.borrow_mut().delete = None;
    let (_, made) = make(&keeper, false, None).unwrap();
    let said = made["said"][0].as_str().unwrap();
    assert!(said.contains(&begun) && said.contains("gone now"), "{said}");
    assert!(!chip.0.borrow().keys.contains_key(&begun));
    assert_eq!(fs::read_to_string(&note).unwrap(), "");

    // Stopped a moment later its files are there: then it stays.
    fs::write(&note, &mine).unwrap();
    assert_eq!(make(&keeper, false, None).unwrap().1["said"], json!([]));
    sign(&keeper, &key).unwrap();
    // What is not Aeon's is never deleted, whatever the note says.
    let other = "Browser key".to_owned();
    chip.0.borrow_mut().keys.insert(other.clone(), (9, vec![]));
    fs::write(&note, &other).unwrap();
    make(&keeper, false, None).unwrap();
    assert!(
        chip.withdraw(&other)
            .unwrap_err()
            .contains("no key of Aeon")
    );
    assert!(chip.0.borrow().keys.contains_key(&other));
    assert!(mine.starts_with(LABEL));
    // One at a time.
    let file = fs::File::options().write(true).open(&note).unwrap();
    file.lock().unwrap();
    let why = make(&keeper, false, None).unwrap_err();
    assert!(why.starts_with("another key is being made"), "{why}");
}

#[test]
fn a_key_that_stays_in_the_chip_is_not_forgotten() {
    let root = crate::scratch::test_dir("chip-withdraw");
    let (ask, chip) = (Typed::default(), win(2));
    let keeper = keeper(&root, &ask, &chip);
    let (key, _) = make(&keeper, false, None).unwrap();
    let request = json!({"op": "withdraw", "key": key.line()});
    chip.0.borrow_mut().delete = Some(0x8028_4010);
    let why = keeper.answer(&request).unwrap_err();
    assert!(why.contains("is still in the security chip"), "{why}");
    assert_eq!(files(&keeper).len(), 2);
    // Already gone there: then here, too.
    chip.0.borrow_mut().delete = Some(NO_KEY);
    keeper.answer(&request).unwrap();
}

#[test]
fn windows_says_what_chip_there_is() {
    for (version, hardware, state, why) in [
        (
            Err(0x8028_400f),
            Ok(true),
            State::Absent,
            "no security chip",
        ),
        (Err(0x8028_4010), Ok(true), State::Off, "does not run"),
        (Err(0x8028_0007), Ok(true), State::Off, "switched off"),
        (Err(0x8028_4012), Ok(true), State::NoRight, "no right"),
        (Err(5), Ok(true), State::Failed, "code 0x00000005"),
        (Ok(7), Ok(true), State::Failed, "does not know"),
        (
            Ok(2),
            Ok(false),
            State::Failed,
            "outside of the security chip",
        ),
        (Ok(2), Err(0x8009_0030), State::Failed, "is not ready"),
        (Ok(1), Ok(true), State::Ready, ""),
        (Ok(2), Ok(true), State::Ready, ""),
    ] {
        let chip = win(2);
        (chip.0.borrow_mut().version, chip.0.borrow_mut().hardware) = (version, hardware);
        let found = chip.look();
        assert_eq!(found.state, state, "{found:?}");
        assert!(found.why.contains(why), "{found:?}");
        if version == Ok(1) {
            let keys = found.json()["keys"].clone();
            assert_eq!(keys, "RSA 2048 bits, signatures with SHA-256");
        }
    }
    // Windows asks itself; a passphrase of Aeon's is one for a software key.
    let root = crate::scratch::test_dir("chip-passphrase");
    let (ask, chip) = (Typed::default(), win(2));
    let keeper = keeper(&root, &ask, &chip);
    let mut request = order(true, Some("chip"));
    request["passphrase"] = true.into();
    assert!(
        keeper
            .answer(&request)
            .unwrap_err()
            .contains("--passphrase")
    );
    request["keep"] = Value::Null;
    ask.say(&[WORD, WORD]);
    let made = keeper.answer(&request).unwrap();
    assert_eq!(made["first"]["keeping"], "software");
}

#[test]
fn a_public_key_of_windows_is_read_exactly() {
    for blob in [ecc_blob(7), rsa_blob()] {
        let key = exported(&blob).unwrap();
        for cut in 0..blob.len() {
            assert!(exported(&blob[..cut]).is_err(), "{cut}");
        }
        for more in [0, 1] {
            assert!(exported(&[&blob[..], &[more]].concat()).is_err());
        }
        for at in 0..24.min(blob.len()) {
            let mut wrong = blob.clone();
            wrong[at] ^= 0x41;
            // The lengths of the two primes, which are not there.
            let unread = blob.starts_with(b"RSA1") && at >= 16;
            assert_eq!(exported(&wrong) == Ok(key.clone()), unread, "{at}");
        }
    }
    // The private half of a key is no answer.
    let mut whole = ecc_blob(7);
    whole[3] = b'2';
    assert!(exported(&whole).is_err());
    whole.extend([7; 32]);
    assert!(exported(&whole).is_err());
}

/// The codes as Windows hands them on.
#[test]
fn codes_of_the_chip_come_through_windows() {
    assert_eq!(super::platform::say(0x8028_0921), chip::LOCKED);
    assert_eq!(super::platform::say(0x8028_009f), chip::GONE);
    assert_eq!(super::platform::say(0x8028_098e), tpm2::say(0x98e));
}
