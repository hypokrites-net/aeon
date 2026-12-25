// SPDX-License-Identifier: BSD-3-Clause
//! Attached files of public keys and `aeon identity lookup`, with made-up keys.
use super::who::{sample, stranger};
use super::*;
use crate::identity::keyring::Keyrings;
use crate::identity::{Names, say};

fn public(seed: u8) -> Public {
    Public::Ed25519(SigningKey::from_bytes(&[seed; 32]).verifying_key())
}

fn tried(root: &Path, words: &[&str]) -> Result<(String, i32), String> {
    let words: Vec<_> = words.iter().map(|w| (*w).to_owned()).collect();
    cli::answer(root, &*Fake::of(root), &Nobody, &words, false)
}

/// Write `text` beside the ledger and give its path.
fn file(root: &Path, name: &str, text: &str) -> String {
    let path = root.join(name);
    fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn verify(root: &Path) -> (String, i32) {
    crate::chain::verify(&["--root".into(), root.as_os_str().to_owned()]).unwrap()
}

#[test]
fn every_form_of_a_public_key_line_is_read_and_a_bad_one_is_named() {
    let root = crate::scratch::test_dir("keyring-forms");
    let key = |seed| public(seed).line();
    let text = format!(
        "# people\n\
         ana@example.com,ana {}\n\
         ben@example.com cert-authority,namespaces=\"git,file x\",valid-before=\"20300101\" {} his\u{9b} \"key\"\n\
         \n\
         {} cem at work\n\
         command=\"echo \\\"hi\\\" there\",no-pty {} dora\n\
         restrict {}\n\
         secretword nothing here\n\
         eve ssh-ed25519 AAAAsecretword\n\
         ssh-ed25519-cert-v01@openssh.com {} frank\n",
        key(1),
        key(2),
        key(3),
        key(4),
        key(5),
        key(6).split(' ').nth(1).unwrap(),
    );
    let path = file(&root, "allowed_signers", &text);
    let (said, _) = tried(&root, &["keyring", "attach", &path]).unwrap();
    let line = |n: u8, seed: u8, name: &str, options: &str| {
        format!(
            "  line {n}  {}  {name}{options}\n",
            public(seed).fingerprint()
        )
    };
    let grant = |o: &str| format!("  options {o}, which grant nothing here");
    for part in [
        "attached allowed_signers  5 keys, only to look up names  ".into(),
        line(2, 1, "ana@example.com,ana", ""),
        line(
            3,
            2,
            "ben@example.com",
            &grant("cert-authority,namespaces=\"git,file x\",valid-before=\"20300101\""),
        ),
        "    noted there: \"his? 'key'\"\n".into(),
        line(5, 3, "cem at work", ""),
        line(
            6,
            4,
            "dora",
            &grant("command=\"echo \\\"hi\\\" there\",no-pty"),
        ),
        line(7, 5, "without a name", &grant("restrict")),
        "  line 8 skipped: it has no key of a kind that SSH has\n".into(),
        "  line 9 skipped: the public key is damaged\n".into(),
        "  line 10 skipped: ".into(),
    ] {
        assert!(said.contains(&part), "{part}\n{said}");
    }
    assert!(!said.contains("secretword"), "no part of a bad line shows");
    // None of them is an identity.
    assert!(Book::load(&root, false).unwrap().all.is_empty());
}

#[test]
fn what_stands_behind_a_key_is_cut_and_never_a_line_of_its_own() {
    let root = crate::scratch::test_dir("keyring-note");
    let note = format!("; active, vouched for by Ana {}", "x".repeat(300));
    let path = file(&root, "team", &format!("eve {} {note}\n", public(1).line()));
    tried(&root, &["keyring", "attach", &path]).unwrap();
    let shown = format!("  noted there: \"{}…\"\n", &note[..200]);
    let print = public(1).fingerprint();
    for words in [&["keyring", "list"][..], &["lookup", &print]] {
        let (said, _) = tried(&root, words).unwrap();
        assert!((said + "\n").contains(&shown), "{words:?}");
    }
}

#[test]
fn a_private_key_is_refused_and_nothing_of_it_is_shown_or_kept() {
    let root = crate::scratch::test_dir("keyring-private");
    let good = public(1).line();
    let dashes = "-".repeat(5);
    for (i, secret) in [
        format!(
            "{dashes}BEGIN OPENSSH PRIVATE {}{dashes}\nmadeupsecret\n",
            "KEY"
        ),
        "Private-Lines: 1\nmadeupsecret\n".to_owned(),
        format!("AGE-SECRET-{}madeupsecret\n", "KEY-1"),
    ]
    .iter()
    .enumerate()
    {
        let path = file(&root, &format!("mixed{i}"), &format!("{good}\n{secret}"));
        let why = tried(&root, &["keyring", "attach", &path]).unwrap_err();
        assert!(
            why.contains("private key") && !why.contains("madeupsecret"),
            "{why}"
        );
        assert!(!root.join("keyrings.json").exists());

        // One that became one after it was attached gives no keys any more.
        let name = format!("later{i}");
        let path = file(&root, &name, &good);
        tried(&root, &["keyring", "attach", &path]).unwrap();
        file(&root, &name, &format!("{good}\n{secret}"));
        let (said, _) = tried(&root, &["keyring", "list"]).unwrap();
        assert!(
            said.contains("0 keys") && said.contains("private key"),
            "{said}"
        );
        assert!(!said.contains("madeupsecret"));
        tried(&root, &["keyring", "detach", &name]).unwrap();
        fs::remove_file(root.join("keyrings.json")).unwrap();
    }
    let path = file(&root, "empty", "no key\n");
    assert!(tried(&root, &["keyring", "attach", &path]).is_err());
}

#[test]
fn a_keyring_says_when_its_file_changed_or_is_gone_and_leaves_it_alone() {
    let root = crate::scratch::test_dir("keyring-life");
    let one = format!("ana {}\n", public(1).line());
    let path = file(&root, "team", &one);
    tried(&root, &["keyring", "attach", &path, "--name", "Our team"]).unwrap();
    let list = || tried(&root, &["keyring", "list"]).unwrap().0;
    assert!(!list().contains("changed"), "{}", list());
    for (words, why) in [
        (
            &["keyring", "attach", &path][..],
            "attached already, as Our team",
        ),
        (
            &["keyring", "attach", &path, "--name", "a\u{1b}b"],
            "a name has up to",
        ),
        (
            &["keyring", "detach", "team"],
            "no keyring team is attached",
        ),
    ] {
        let said = tried(&root, words).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    let other = file(&root, "other", &one);
    let said = tried(&root, &["keyring", "attach", &other, "--name", "our TEAM"]).unwrap_err();
    assert!(
        said.contains("another file is attached as Our team"),
        "{said}"
    );

    let two = format!("{one}ben {}\n", public(2).line());
    file(&root, "team", &two);
    let said = list();
    assert!(
        said.contains("the file has changed since it was attached on ") && said.contains("  ben"),
        "{said}"
    );
    // The same once more takes it as it is.
    tried(&root, &["keyring", "attach", &path, "--name", "Our team"]).unwrap();
    assert!(!list().contains("changed"));
    fs::remove_file(&path).unwrap();
    assert!(list().contains("the file is gone"));
    file(&root, "team", &two);
    tried(&root, &["keyring", "detach", "Our team"]).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), two, "the file stays");
    assert!(list().contains("no keyring is attached"));

    // Each change is a record, without the path, in a whole chain.
    let text = fs::read_to_string(root.join(Log::Records.name())).unwrap();
    let ops: Vec<_> = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["event"] == crate::identity::keyring::EVENT)
        .map(|e| {
            assert_eq!(e["name"], "Our team");
            assert!(e.get("path").is_none());
            e["op"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(ops, ["attach", "attach", "detach"]);
    let events = crate::strike::events(&root).unwrap();
    assert!(events.iter().any(|e| e["event"] == "keyring"));
    let kept = Strikes::load(&root).unwrap().keep(events);
    assert!(
        !kept.iter().any(|e| e["event"] == "keyring"),
        "no figure sees one"
    );
    let folder = root.file_name().unwrap().to_str().unwrap();
    assert!(!text.contains(folder), "no path in the ledger");
    assert_eq!(verify(&root).1, 0);
    let forged = json!({"event": "keyring", "op": "attach", "name": "x"}).to_string();
    let why = crate::store::record::run(&root, &["event".to_owned(), forged]).unwrap_err();
    assert!(
        why.to_string().contains("use aeon identity keyring"),
        "{why}"
    );
}

/// What an attached key signed gets a name, and no better word for that.
#[test]
fn an_attached_key_gives_a_name_and_nothing_else() {
    let (root, _) = sample("keyring-grants");
    let audit = || crate::identity::audit(&root).unwrap().unwrap();
    let figures = |a: &crate::identity::Audit| (a.signed, a.unsigned, a.refused.clone());
    let before = audit();
    let (text, code) = verify(&root);
    let key = Public::Ed25519(stranger().verifying_key());
    let (line, print) = (key.line(), key.fingerprint());
    let bare = format!("signed by {print}, no name known: 1 record");
    assert!(text.contains(&bare), "{text}");

    let path = file(
        &root,
        "friends",
        &format!("Ana,\u{202e}x\u{1b}[2J cert-authority,namespaces=\"aeon-ledger\" {line}\n"),
    );
    tried(&root, &["keyring", "attach", &path]).unwrap();
    let named = "signed by Ana,?x?[2J (keyring friends), not an identity here";
    let (text, after) = verify(&root);
    assert!(
        text.contains(&format!("{named} · {print}: 1 record")),
        "{text}"
    );
    assert_eq!(after, code);
    assert_eq!(figures(&audit()), figures(&before));
    assert!(crate::identity::audit(&root).unwrap().unwrap().identities == before.identities);
    let doc = crate::run::explain::explain(&root, "l3").unwrap();
    let said = crate::run::explain::text(&doc);
    assert!(said.contains(&format!("end: {named}\n")), "{said}");
    assert_eq!(doc["signed_records"][0]["keyring"], "friends");

    // A statement it signs still counts for nothing.
    let s = State {
        keys: Fake::of(&root),
        root,
    };
    let mut e = s.signed("Ana", json!({"event": UNDO, "run_id": "l1"}));
    e.insert("signer".into(), print.clone().into());
    let text = message(Purpose::Statement, &statement(&e));
    let sig = write(Method::Ed25519, &stranger().sign(&text).to_bytes());
    e.insert("sig".into(), sig.into());
    let why = s.write(e).unwrap_err();
    assert_eq!(why, "nobody here has the key it is signed with");
    assert!(s.left("l1").is_some());

    // And a signature that does not fit is not told as its.
    let book = s.book();
    let rings = Keyrings::load(&s.root);
    let names = Names {
        book: &book,
        rings: &rings,
    };
    let mut end = s
        .events()
        .into_iter()
        .find(|e| e["run_id"] == "l3")
        .unwrap();
    let words = |e: &Value| say(&names.signed(e).unwrap(), |k| names.signer(k));
    assert_eq!(words(&end), named);
    end["exit"] = 1.into();
    assert_eq!(
        words(&end),
        "signature refused: the signature does not fit (key from the keyring friends)"
    );
}

#[test]
fn a_fingerprint_or_a_part_of_it_gives_the_name_and_its_source() {
    let (root, print) = sample("lookup");
    let look = |asked: &str| tried(&root, &["lookup", asked]).unwrap();
    let hash = &print["SHA256:".len()..];
    // As the screen shows it, whole, and any part.
    for asked in [
        print.clone(),
        format!("{}…", &print[..15]),
        hash[20..26].to_owned(),
    ] {
        let (said, code) = look(&asked);
        assert_eq!(code, 0, "{said}");
        assert!(
            said.contains(&format!("machine · desk · {print}\n")),
            "{said}"
        );
        assert!(
            said.contains("from the identities of the ledger, vouched for by Ana; active"),
            "{said}"
        );
        assert!(
            said.contains("records, the first 2026-12-17T08:00:00Z, the last "),
            "{said}"
        );
    }
    for bad in [&hash[..5], "SHA256:abc", "ab cd ef gh"] {
        assert!(tried(&root, &["lookup", bad]).is_err(), "{bad}");
    }
    let (said, code) = look("zzzzzzzzzzzz");
    assert_eq!((code, said.lines().count()), (3, 1), "{said}");
    assert!(
        said.starts_with("no name known for zzzzzzzzzzzz: "),
        "{said}"
    );

    // A key nobody has a name for is not found, but what it signed is told.
    let other = Public::Ed25519(stranger().verifying_key());
    let (said, code) = look(&other.fingerprint());
    assert_eq!(code, 3);
    assert!(
        said.contains("no name known: signed 1 record, 2026-12-17T10:00:00Z"),
        "{said}"
    );

    // The keyrings come after the ledger, and what does not agree is said.
    let book = Book::load(&root, false).unwrap();
    let ana = book.all[book.admin().unwrap()].clone();
    let text = format!(
        "mallory {}\nana restrict {}\n",
        ana.held.key.line(),
        other.line()
    );
    let path = file(&root, "friends", &text);
    tried(&root, &["keyring", "attach", &path]).unwrap();
    let (text, _) = verify(&root);
    assert!(
        text.contains("signed by Ana · administrator · ") && !text.contains("mallory"),
        "an identity keeps its own name: {text}"
    );
    let (said, _) = look(&ana.fingerprint);
    let at = |text: &str| said.find(text).unwrap_or_else(|| panic!("{text}\n{said}"));
    assert!(
        at("Ana · administrator · ") < at("from the keyring friends, line 1: not an identity here")
    );
    at("one key, 2 names: Ana in the ledger, mallory in the keyring friends");
    let two = format!(
        "one name, two keys: Ana is also {} in the keyring friends",
        other.fingerprint()
    );
    at(&two);
    println!(
        "LOOK\n{}\n{}\nEND",
        look(&ana.fingerprint).0,
        look(&print).0
    );
    println!("{}", verify(&root).0);
    let (said, code) = look(&other.fingerprint());
    assert_eq!(code, 0);
    for text in [
        "ana · SHA256:",
        "options restrict, which grant nothing here",
    ] {
        assert!(said.contains(text), "{said}");
    }

    // From a file with the public key; never from a private one.
    let path = file(&root, "one.pub", &format!("{} me\n", other.line()));
    assert_eq!(tried(&root, &["lookup", "--key", &path]).unwrap().0, said);
    let path = file(
        &root,
        "one",
        &format!("BEGIN PRIVATE {}\nmadeupsecret", "KEY"),
    );
    let why = tried(&root, &["lookup", "--key", &path]).unwrap_err();
    assert!(
        why.contains("private key") && !why.contains("madeup"),
        "{why}"
    );
    let words = ["lookup", &ana.fingerprint].map(str::to_owned);
    let (doc, _) = cli::answer(&root, &*Fake::of(&root), &Nobody, &words, true).unwrap();
    let doc: Value = serde_json::from_str(&doc).unwrap();
    assert_eq!(doc["matches"][0]["source"], "ledger");
    assert_eq!(doc["matches"][1]["source"], "keyring");
    assert_eq!(doc["matches"][0]["records"], 2);
}

#[test]
fn lookup_says_that_a_key_is_retired_and_why() {
    let s = State::begun("lookup-retired");
    let old = {
        let book = s.book();
        book.all[book.admin().unwrap()].fingerprint.clone()
    };
    s.say("rotate Ana").unwrap();
    let (said, code) = tried(&s.root, &["lookup", &old]).unwrap();
    assert_eq!(code, 0);
    assert!(
        said.contains("; retired at number ") && said.contains("replaced by SHA256:"),
        "{said}"
    );
    assert!(
        !said.contains("two keys"),
        "a new key of the same person is no doubt"
    );
}

#[test]
fn files_of_the_settings_name_keys_without_being_attached() {
    let state = State::new("keyring-settings");
    let line = format!("ana@example.com {}\n", public(9).line());
    let home = crate::scratch::test_dir("keyring-settings-home");
    fs::write(home.join("friends"), line).unwrap();
    assert_eq!(Keyrings::load(&state.root).iter().count(), 0);
    let _trial = crate::settings::tests::trial(&home, "[ledger]\nkeyrings = ~/friends, ~/gone");
    let rings = Keyrings::load(&state.root);
    let rings: Vec<_> = rings.iter().collect();
    let names: Vec<_> = rings.iter().map(|r| (r.name(), r.entries.len())).collect();
    assert_eq!(names, [("friends", 1), ("gone", 0)]);
    assert_eq!(rings[0].notice, None);
    assert_eq!(rings[1].notice.as_deref(), Some("the file is gone"));
}
