// SPDX-License-Identifier: BSD-3-Clause
//! Names beside fingerprints, on a ledger with made-up keys.
use super::*;
use crate::identity::{Signed, of_run, say};
use std::collections::BTreeSet;

/// A key that has no identity here.
pub(crate) fn stranger() -> SigningKey {
    SigningKey::from_bytes(&[9; 32])
}

/// Write an end of a run, its place signed by what `sign` makes of the text.
fn end(root: &Path, run: &str, agent: &str, ts: &str, sign: &dyn Fn(&str) -> String) {
    let e = json!({"event": "end", "run_id": run, "agent": agent, "task": run.to_uppercase(),
        "exit": 0, "cause": "ok", "ts": ts, "host_id": "desk#1"});
    let sign = |text: &str| Ok(sign(text));
    crate::chain::append_signed(root, Log::Records, e.as_object().unwrap().clone(), &sign).unwrap();
}

/// A ledger of the host `desk`: the machine signed `l1` for Reef, Ana struck
/// it; for Kelp one end has a signature that does not fit, one is by a key
/// nobody here has, and one has none.
pub(crate) fn sample(name: &str) -> (crate::scratch::Scratch, String) {
    let s = State::new(name);
    let machine = machine(&s.root, &*s.keys).unwrap();
    let print = machine.fingerprint();
    let good = |text: &str| machine.sign(text).unwrap();
    let host = json!({"event": "host", "host": "desk", "rev": 1, "hardware": {},
        "host_id": "desk#1", "ts": "2026-12-17T08:00:00Z"});
    let host = host.as_object().unwrap().clone();
    crate::chain::append_signed(&s.root, Log::Records, host, &|text| Ok(good(text))).unwrap();
    s.say("create Ana --kind person").unwrap();
    end(&s.root, "l1", "Reef", "2026-12-17T11:59:30Z", &good);
    s.decide("Ana", STRIKE, "l1").unwrap();
    end(&s.root, "l2", "Kelp", "2026-12-17T11:00:00Z", &|_| {
        good("other text")
    });
    end(&s.root, "l3", "Kelp", "2026-12-17T10:00:00Z", &|text| {
        let key = stranger();
        let sig = key.sign(&message(Purpose::Record, text)).to_bytes();
        let print = Public::Ed25519(key.verifying_key()).fingerprint();
        format!("{print} {}", write(Method::Ed25519, &sig))
    });
    s.record(
        json!({"event": "end", "run_id": "l4", "agent": "Kelp", "task": "L4", "exit": 0,
        "ts": "2026-12-17T09:00:00Z", "host_id": "desk#1"}),
    );
    (s.root, print)
}

#[test]
fn no_letter_from_outside_breaks_a_line_or_hides() {
    for c in [
        '\n',
        '\r',
        '\t',
        '\u{1b}',
        '\u{7f}',
        '\u{9b}',
        '\u{ad}',
        '\u{34f}',
        '\u{61c}',
        '\u{115f}',
        '\u{1160}',
        '\u{180e}',
        '\u{200b}',
        '\u{200f}',
        '\u{2028}',
        '\u{202e}',
        '\u{2060}',
        '\u{2069}',
        '\u{3164}',
        '\u{fe00}',
        '\u{fe0f}',
        '\u{feff}',
        '\u{ffa0}',
        '\u{fff9}',
        '\u{fffb}',
        '\u{e0000}',
        '\u{e0041}',
        '\u{e01ef}',
    ] {
        assert!(crate::identity::hidden(c), "{:x}", c as u32);
    }
    for c in ['a', ' ', '-', '\u{e9}', '\u{6f22}', '\u{1f600}', '\u{fffd}'] {
        assert!(!crate::identity::hidden(c), "{:x}", c as u32);
    }
}

fn verify(root: &Path) -> String {
    crate::chain::verify(&["--root".into(), root.as_os_str().to_owned()])
        .unwrap()
        .0
}

#[test]
fn every_signature_has_a_name_or_says_why_not() {
    let (root, print) = sample("who");
    let book = Book::load(&root, false).unwrap();
    let events = crate::strike::rows(&root).unwrap();
    let said = |event: &str, run: &str| {
        let e = events
            .iter()
            .find(|e| e["event"] == event && e["run_id"] == run && e["lmseq"].is_u64());
        let signed = book.signed(e.unwrap());
        signed.map(|s| say(&s, |key| book.signer(key)))
    };
    let other = Public::Ed25519(stranger().verifying_key()).fingerprint();
    assert_eq!(said("end", "l1").unwrap(), "signed by machine · desk");
    assert_eq!(said(STRIKE, "l1").unwrap(), "signed by Ana");
    assert_eq!(
        said("end", "l2").unwrap(),
        "signature refused: the signature does not fit"
    );
    assert_eq!(
        said("end", "l3").unwrap(),
        format!("signed by {}…, no name known", &other[..15])
    );
    assert_eq!(said("end", "l4"), None);
    assert_eq!(
        book.signer(&print).line(false),
        format!("machine · desk · {}…", &print[..15])
    );
    let ana = &book.all[book.admin().unwrap()].fingerprint;
    assert_eq!(
        book.signer(ana).line(true),
        format!("Ana · administrator · {ana}")
    );

    // The commands say it in the same words.
    let text = verify(&root);
    for part in [
        format!("signed by machine · desk · {print}: "),
        format!("signed by Ana · administrator · {ana}: 2 records, the last "),
        format!("signed by {other}, no name known: 1 record, the last 2026-12-17T10:00:00Z"),
    ] {
        assert!(text.contains(&part), "{part}\n{text}");
    }
    let all = crate::identity::audit(&root).unwrap().unwrap().keys;
    let machine = all.iter().find(|k| k.signer.fingerprint == print).unwrap();
    let ts = |e: &Value| e["ts"].as_str().unwrap().to_owned();
    let mine = events.iter().filter(|e| {
        let signed = book.signed(e);
        signed.is_some_and(|s| s.keys().contains(&print))
    });
    let times: BTreeSet<String> = mine.map(ts).collect();
    assert_eq!(machine.first, "2026-12-17T08:00:00Z");
    assert_eq!(Some(&machine.last), times.last(), "whatever stands last");
    let run = of_run(&root, "l1").unwrap();
    let run: Vec<_> = run.iter().map(|d| d["say"].as_str().unwrap()).collect();
    assert_eq!(run, ["signed by machine · desk", "signed by Ana"]);
    let doc = crate::run::explain::explain(&root, "l1").unwrap();
    let text = crate::run::explain::text(&doc);
    assert!(text.contains(", end: signed by machine · desk\n"), "{text}");
    assert!(text.contains(", strike: signed by Ana\n"), "{text}");
}

/// A key that is replaced or withdrawn keeps its name on what it signed
/// before, and signs nothing after.
#[test]
fn an_old_key_keeps_its_name_on_what_it_signed() {
    let s = State::begun("who-old");
    s.run("r", "small", None);
    s.decide("Ana", STRIKE, "r").unwrap();
    s.say("rotate Ana").unwrap();
    let book = s.book();
    let events = s.events();
    let strike = events.iter().find(|e| e["event"] == STRIKE).unwrap();
    let signed = book.signed(strike).unwrap();
    assert_eq!(say(&signed, |k| book.signer(k)), "signed by Ana");
    // The same words once more, at the end of the ledger.
    let mut all = events.clone();
    all.push(strike.clone());
    s.forge(all);
    let book = s.book();
    let last = s.events().pop().unwrap();
    assert!(matches!(book.signed(&last), Some(Signed::Refused(_))));
}

#[test]
fn a_name_from_a_file_cannot_break_or_turn_the_line() {
    let name = crate::identity::who::plain_name("An\u{202e}a\n\u{1b}[2J\u{200b} Li");
    assert_eq!(name, "An?a??[2J? Li");
    assert!(!crate::identity::who::is_fingerprint("SHA256:short"));
}

/// A recovery key has a name, too, and only for what it may sign.
#[test]
fn a_recovery_key_is_called_one() {
    let s = State::begun("who-recovery");
    s.say("recovery --file stick").unwrap();
    s.say("recover --file stick").unwrap();
    let recover = |s: &State| {
        let e = s.events().into_iter().find(|e| e["op"] == "recover");
        e.unwrap()
    };
    let words = |book: &Book, e: &Value| say(&book.signed(e).unwrap(), |k| book.signer(k));
    let named = "signed by recovery key of Ana";
    assert_eq!(words(&s.book(), &recover(&s)), named);
    s.say("recovery --file second").unwrap();
    let book = s.book();
    let mut e = recover(&s);
    assert_eq!(words(&book, &e), named, "also after another took its place");
    e["event"] = "note".into();
    assert!(words(&book, &e).starts_with("signature refused"));
}

/// Each way in which a statement of a known key is not its word there.
#[test]
fn a_statement_is_its_signers_only_where_and_when_it_was_made() {
    let s = State::begun("who-refused");
    s.run("r", "small", Some("orch"));
    let words = |e: &Value| {
        let book = s.book();
        say(&book.signed(e).unwrap(), |k| book.signer(k))
    };
    let last = || s.events().pop().unwrap();
    let strike = json!({"event": STRIKE, "run_id": "r", "reason": "x"});

    let once = s.signed("Ana", strike.clone());
    s.write(once.clone()).unwrap();
    assert_eq!(words(&last()), "signed by Ana");
    let _ = s.write(once);
    assert_eq!(
        words(&last()),
        "signature refused: it is told a second time"
    );

    let mut e = strike.clone();
    e["by"] = "Ana".into();
    let _ = s.write(s.signed("orch", e));
    assert_eq!(
        words(&last()),
        "signature refused: the name does not match the signing key"
    );

    let late = s.signed("Ana", strike.clone());
    s.say("rotate Ana").unwrap();
    let _ = s.write(late);
    assert!(
        words(&last()).starts_with("signature refused: the key of Ana was retired at number "),
        "{}",
        words(&last())
    );

    // Who signed first and got a name later had none then.
    let mut early = s.signed("orch", strike);
    let key = Public::Ed25519(stranger().verifying_key());
    early.insert("signer".into(), key.fingerprint().into());
    let text = message(Purpose::Statement, &statement(&early));
    let sig = write(Method::Ed25519, &stranger().sign(&text).to_bytes());
    early.insert("sig".into(), sig.into());
    let _ = s.write(early);
    let early = last();
    assert!(words(&early).ends_with(", no name known"));
    let file = s.root.join("carl.pub");
    fs::write(&file, key.line()).unwrap();
    let words_of = ["add", "Carl", "--public-key", file.to_str().unwrap()].map(str::to_owned);
    cli::run(&s.root, &*s.keys, &words_of, false).unwrap();
    assert!(
        words(&early).starts_with("signature refused: the key was nobody's here before number "),
        "{}",
        words(&early)
    );
}
