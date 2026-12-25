// SPDX-License-Identifier: BSD-3-Clause
//! `aeon identity source` and `lookup --online`, with a made-up network: no
//! test starts a process or asks anybody.
use super::who::{sample, stranger};
use super::*;
use crate::identity::pgp;
use std::cell::RefCell;
use std::collections::BTreeMap;

const GITHUB: &str = "https://github.example/ana.keys";
const SERVER: &str = "https://keys.example.org";
/// The sample key of version 4 of RFC 9580, appendix A.1.
const PGP: &str = "xjMEU/NfCxYJKwYBBAHaRw8BAQdAPwmJlL3ZFu1AUxl5NOSofIBzOhKA1i+AEJkuQ+47JAY=";
const PRINT: &str = "C959BDBAFA32A2F89A153B678CFDE12197965A9A";
const ASKED: &str = "https://keys.example.org/pks/lookup?op=get&options=mr\
                     &search=0xC959BDBAFA32A2F89A153B678CFDE12197965A9A";

type Page = Result<Option<Vec<u8>>, String>;

/// Servers that answer as they are told, and what was said and asked.
#[derive(Default)]
struct Servers {
    pages: BTreeMap<String, Page>,
    log: RefCell<Vec<String>>,
}

impl fetch::Net for Servers {
    fn tell(&self, text: &str) {
        self.log.borrow_mut().push(format!("said {text}"));
    }

    fn get(&self, url: &str) -> Page {
        self.log.borrow_mut().push(format!("asked {url}"));
        let page = self.pages.get(url).cloned();
        page.unwrap_or_else(|| panic!("nobody told of {url}"))
    }
}

impl Servers {
    fn with(url: &str, page: impl Into<Vec<u8>>) -> Self {
        Self::default().and(url, Ok(Some(page.into())))
    }

    fn and(mut self, url: &str, page: Page) -> Self {
        self.pages.insert(url.into(), page);
        self
    }

    fn asked(&self) -> Vec<String> {
        let log = self.log.borrow();
        let asked = log.iter().filter_map(|l| l.strip_prefix("asked "));
        asked.map(str::to_owned).collect()
    }
}

fn run(
    root: &Path,
    net: &dyn fetch::Net,
    words: &[&str],
    json: bool,
) -> Result<(String, i32), String> {
    let words: Vec<_> = words.iter().map(|w| (*w).to_owned()).collect();
    cli::answer(root, &*Fake::of(root), net, &words, json)
}

/// A command that asks nobody.
fn quiet(root: &Path, words: &[&str]) -> Result<(String, i32), String> {
    run(root, &Nobody, words, false)
}

/// What `lookup WORDS` says to a person, and the same as JSON.
fn look(root: &Path, net: &Servers, words: &[&str]) -> (String, i32, Value) {
    let words = [&["lookup"], words].concat();
    let (said, code) = run(root, net, &words, false).unwrap();
    let (doc, same) = run(root, net, &words, true).unwrap();
    assert_eq!(code, same);
    (said, code, serde_json::from_str(&doc).unwrap())
}

/// A state dir with the two addresses `github` and `server`.
fn state(name: &str) -> crate::scratch::Scratch {
    let root = crate::scratch::test_dir(&format!("online-{name}"));
    quiet(&root, &["source", "add", "github", GITHUB]).unwrap();
    quiet(&root, &["source", "add", "server", SERVER]).unwrap();
    root
}

fn key(seed: u8) -> Public {
    Public::Ed25519(SigningKey::from_bytes(&[seed; 32]).verifying_key())
}

/// What a PGP server sends for the sample key with these user IDs.
fn pgp_key(ids: &[&str]) -> String {
    let mut packets = crate::sign::base64(PGP).unwrap();
    for id in ids {
        packets.extend(pgp::wrap(13, id.as_bytes()));
    }
    pgp::armour(&packets)
}

fn has(said: &str, parts: &[&str]) {
    for part in parts {
        assert!(said.contains(part), "{part}\n---\n{said}");
    }
}

#[test]
fn addresses_are_set_shown_and_removed_and_none_is_there_from_the_start() {
    let root = crate::scratch::test_dir("online-sources");
    let list = || quiet(&root, &["source", "list"]).unwrap().0;
    has(&list(), &["no address is set"]);
    let why = run(
        &root,
        &Nobody,
        &["lookup", &key(1).fingerprint(), "--online"],
        false,
    );
    has(&why.unwrap_err(), &["no address is set", "source add"]);

    // The kind is guessed from the address, and can be given.
    for (words, line) in [
        (
            vec!["github", GITHUB],
            "github  SSH list  https://github.example/ana.keys",
        ),
        (
            vec!["mit", "https://pgp.example.edu/"],
            "mit  PGP server  https://pgp.example.edu",
        ),
        (
            vec!["--kind", "ssh", "root", "https://keys.example.org:8443/"],
            "root  SSH list  https://keys.example.org:8443/",
        ),
        (
            vec!["my server", "--kind", "pgp", SERVER],
            "my server  PGP server  https://keys.example.org",
        ),
        (
            vec![
                "team",
                "https://a-b.example.org/~t/x_1.keys",
                "--kind",
                "ssh",
            ],
            "team  SSH list  https://a-b.example.org/~t/x_1.keys",
        ),
    ] {
        let words = [&["source", "add"], &words[..]].concat();
        let (said, code) = quiet(&root, &words).unwrap();
        assert_eq!(code, 0);
        assert!(said.starts_with(&format!("added {line}\n")), "{said}");
        assert!(list().lines().any(|l| l == line), "{}", list());
    }
    assert_eq!(list().lines().count(), 5);
    let (doc, _) = run(&root, &Nobody, &["source", "list"], true).unwrap();
    let doc: Value = serde_json::from_str(&doc).unwrap();
    assert_eq!(doc["sources"][1]["name"], "mit");
    assert_eq!(doc["sources"][1]["kind"], "pgp");
    assert_eq!(doc["sources"][1]["url"], "https://pgp.example.edu");

    let why = quiet(&root, &["source", "add", "GitHub", SERVER]).unwrap_err();
    has(&why, &["github is there already", GITHUB]);
    let why = quiet(&root, &["source", "remove", "nobody\u{1b}"]).unwrap_err();
    has(&why, &["no address is set as nobody?"]);
    let (said, _) = quiet(&root, &["source", "remove", "MIT"]).unwrap();
    assert_eq!(said, "MIT is removed");
    assert!(!list().contains("mit "), "{}", list());
    // An address may name an account: no record has it.
    assert!(!root.join(Log::Records.name()).exists());
    for wrong in [
        &["source"][..],
        &["source", "add", "x"],
        &["source", "add", "x", SERVER, "--kind", "http"],
        &["source", "add", "x", SERVER, "more"],
        &["source", "remove"],
        &["source", "list", "more"],
    ] {
        let why = quiet(&root, wrong).unwrap_err();
        assert_eq!(why, crate::WRONG_WORDS, "{wrong:?}");
    }
}

/// Several that set one at the same time lose none.
#[test]
fn addresses_that_are_set_at_once_are_all_there() {
    let root = crate::scratch::test_dir("online-at-once");
    std::thread::scope(|all| {
        for n in 0..12 {
            let root = &root;
            all.spawn(move || {
                let name = format!("s{n}");
                quiet(root, &["source", "add", &name, SERVER]).unwrap();
            });
        }
    });
    let (said, _) = quiet(&root, &["source", "list"]).unwrap();
    assert_eq!(said.lines().count(), 12, "{said}");
}

#[test]
fn an_address_is_https_with_a_server_by_name_and_nothing_secret() {
    let root = crate::scratch::test_dir("online-addresses");
    let long = format!("https://example.org/{}", "a".repeat(281));
    let label = format!("https://{}.org/k", "a".repeat(64));
    let words = [
        "https://",
        "no user",
        "no ?",
        "up to 300",
        "port",
        "names its server",
    ];
    let [https, user, query, plain, port, server] = words;
    for (url, why) in [
        ("http://example.org/k", https),
        ("HTTPS://example.org/k", https),
        ("ftp://me:madeupsecret@example.org/k", https),
        ("example.org", https),
        ("-o/tmp/x", https),
        ("", https),
        ("https://me:madeupsecret@example.org/k", user),
        ("https://me@example.org/k", user),
        ("https://example.org/k?token=madeupsecret", query),
        ("https://example.org/k#madeupsecret", query),
        ("https://example.org/a b", plain),
        ("https://example.org/{a,b}", plain),
        ("https://example.org/[1-9]", plain),
        ("https://example.org/a\nb", plain),
        ("https://example.org/%0a", plain),
        ("https://example.org\\@evil.example", user),
        ("https://example.org\\evil", plain),
        ("https://ex\u{e4}mple.org/k", plain),
        (&long, plain),
        ("https://example.org:0/k", port),
        ("https://example.org:65536/k", port),
        ("https://example.org:+80/k", port),
        ("https://example.org:/k", port),
        ("https://example.org:80:80/k", port),
        ("https://example.org/a:b", port),
        ("https:///k", server),
        ("https://", server),
        ("https://keys/k", server),
        ("https://localhost/k", server),
        ("https://localhost:8443/k", server),
        ("https://a.LocalHost/k", server),
        ("https://127.0.0.1/k", server),
        ("https://127.1/k", server),
        ("https://192.168.0.0x1/k", server),
        ("https://2130706433/k", server),
        ("https://[::1]/k", plain),
        ("https://example.org./k", server),
        ("https://a..org/k", server),
        ("https://-a.example.org/k", server),
        ("https://a-.example.org/k", server),
        ("https://a~b.example.org/k", server),
        (&label, server),
    ] {
        let said = quiet(&root, &["source", "add", "x", url]).unwrap_err();
        assert!(
            said.contains(why) && !said.contains("madeup"),
            "{url}: {said}"
        );
    }
    let path = [
        "source",
        "add",
        "x",
        "https://example.org/pks",
        "--kind",
        "pgp",
    ];
    let why = quiet(&root, &path).unwrap_err();
    has(&why, &["without a path"]);
    let why = quiet(&root, &["source", "add", "x\u{1b}", SERVER]).unwrap_err();
    has(&why, &["a name has up to"]);
    assert!(!root.join("key-sources.json").exists());

    // Nor does one get in by way of the file.
    let fine = json!({"name": "x", "kind": "ssh", "url": GITHUB, "ts": "\u{9b}"});
    let text = json!({"sources": [&fine]}).to_string();
    fs::write(root.join("key-sources.json"), text).unwrap();
    let (doc, _) = run(&root, &Nobody, &["source", "list"], true).unwrap();
    assert!(doc.contains(GITHUB) && !doc.contains('\u{9b}'), "{doc}");
    for (field, value, why) in [
        ("url", "-o/x", "begins with https://"),
        ("url", "https://127.0.0.1/", "names its server"),
        ("kind", "pgp", "without a path"),
        ("name", "x\u{1b}y", "a name has up to"),
        ("kind", "a\u{1b}b", "unknown variant"),
    ] {
        let mut source = fine.clone();
        source[field] = value.into();
        let text = json!({"sources": [source]}).to_string();
        fs::write(root.join("key-sources.json"), text).unwrap();
        for words in [
            vec!["source", "list"],
            vec!["source", "add", "y", SERVER],
            vec!["lookup", PRINT, "--online"],
        ] {
            let said = quiet(&root, &words).unwrap_err();
            has(&said, &["key-sources.json: ", why]);
            assert!(!said.contains('\u{1b}'));
        }
    }
}

/// Every other command of `identity` runs with a network that ends the test
/// when it is asked. Here the addresses are set, and still nobody is.
#[test]
fn without_online_nobody_is_asked() {
    let root = state("offline");
    let print = key(1).fingerprint();
    for words in [
        &["lookup", &print][..],
        &["lookup", PRINT],
        &["source", "list"],
        &["keyring", "list"],
        &["list"],
    ] {
        quiet(&root, words).unwrap();
    }
    for wrong in [
        &["lookup", &print, "--source", "github"][..],
        &["lookup", &print, "--save", "Ana"],
        &["lookup", &print, "--online", "--online"],
        &["lookup", &print, "--online", "--save"],
        &["lookup", &print, "--online", "--save", "a", "--save", "b"],
        &["lookup", &print, "--online", "--other"],
        &["lookup", "--key", "x", "--online"],
        &["lookup", "--key", "x", "--source", "y"],
        &["lookup", "--key", "x", &print],
        &["lookup", "--online"],
        &["lookup"],
    ] {
        assert_eq!(
            quiet(&root, wrong).unwrap_err(),
            crate::WRONG_WORDS,
            "{wrong:?}"
        );
    }
    // What is wrong is said before anybody is asked.
    let why = quiet(&root, &["lookup", &print, "--online", "--save", "a\"b"]);
    has(&why.unwrap_err(), &["a name has up to"]);
    let why = quiet(&root, &["lookup", &print, "--online", "--source", "x"]);
    has(&why.unwrap_err(), &["no address is set as x"]);
}

#[test]
fn a_list_is_fetched_whole_and_the_key_in_it_is_shown_as_unchecked() {
    let root = state("ssh");
    let list = format!(
        "{} other\n{} Ana\u{1b}[2J\u{202e} at home\nnot a key\n",
        key(1).line(),
        key(2).line()
    );
    let net = Servers::with(GITHUB, list);
    let print = key(2).fingerprint();
    let (said, code, doc) = look(&root, &net, &[&print, "--online"]);
    assert_eq!(code, 0);
    has(
        &said,
        &[
            "no name known for ",
            &format!("Ana?[2J? at home, found at github, not checked · {print}\n"),
            &format!("  Ed25519, line 2 of {GITHUB}\n"),
            "  1 line of github has no key in it\n",
            "server is not asked: a PGP server knows no key by an SSH fingerprint",
            "grants nothing here",
        ],
    );
    assert!(
        !said.contains('\u{1b}') && !said.contains("other"),
        "{said}"
    );
    // The person was told first, and the server only gets its own address.
    let log = net.log.borrow();
    assert_eq!(log[1], format!("asked {GITHUB}"));
    has(
        &log[0],
        &[
            "said asking over the network:\n",
            &format!("  github: {GITHUB} (the whole list, so it does not learn"),
            "  server is not asked: ",
        ],
    );
    drop(log);
    assert_eq!(net.asked(), [GITHUB, GITHUB], "for the text and for JSON");
    let answer = &doc["online"]["answers"][0];
    assert_eq!(answer["state"], "found");
    assert_eq!(answer["others"], 1);
    assert_eq!(answer["key"]["name"], "Ana?[2J? at home");
    assert_eq!(answer["key"]["checked"], false);
    assert_eq!(answer["key"]["public_key"], key(2).line());
    assert_eq!(doc["matches"], json!([]));

    // Beside another key a line without one leaves nothing open.
    let (said, code, _) = look(&root, &net, &[&key(3).fingerprint(), "--online"]);
    assert_eq!(code, 3);
    has(
        &said,
        &["github has no such key among its 2\n  1 line of github has no key in it\n"],
    );

    // A key without a name, and none.
    let net = Servers::with(GITHUB, key(2).line());
    let (said, code, _) = look(&root, &net, &[&print, "--online"]);
    assert_eq!(code, 0);
    has(&said, &["without a name, found at github, not checked · "]);
    let (said, code, _) = look(&root, &net, &[&key(3).fingerprint(), "--online"]);
    assert_eq!(code, 3);
    has(&said, &["github has no such key among its 1\n"]);
    assert!(!said.contains("found at"), "{said}");
}

/// GitHub's pages often have keys of a security key, which no record is signed
/// with. That one of them is asked for is no reason to say that it is not there.
#[test]
fn a_key_of_a_kind_that_aeon_cannot_use_is_still_found() {
    let root = state("kinds");
    let made = |seed: u8| {
        let mut blob = Vec::new();
        crate::sign::put(&mut blob, b"sk-ssh-ed25519@openssh.com");
        crate::sign::put(&mut blob, &[seed; 32]);
        crate::sign::put(&mut blob, b"ssh:");
        let line = crate::sign::to_base64(&blob);
        let print = crate::sign::fingerprint(&blob);
        (
            format!("sk-ssh-ed25519@openssh.com {line} stick{seed}\n"),
            print,
        )
    };
    let ((one, print), (two, other)) = (made(1), made(2));
    let net = Servers::with(GITHUB, format!("{}\n{one}", key(1).line()));
    let (said, code, doc) = look(&root, &net, &[&print, "--online"]);
    assert_eq!(code, 0, "{said}");
    has(
        &said,
        &[
            &format!("stick1, found at github, not checked · {print}\n"),
            &format!("  sk-ssh-ed25519@openssh.com, line 2 of {GITHUB}\n"),
            "  Aeon can't use it: a key of the kind ",
        ],
    );
    let found = &doc["online"]["answers"][0];
    assert_eq!(
        (&found["state"], &found["others"]),
        (&"found".into(), &1.into())
    );
    assert_eq!(found["key"]["public_key"], Value::Null);
    // It can't be kept, and that is no success.
    let (said, code, _) = look(&root, &net, &[&print, "--online", "--save", "Ana"]);
    assert_eq!(code, 1);
    has(
        &said,
        &["nothing was saved: Aeon can't use a key of this kind"],
    );
    assert!(!root.join("found-keys").exists());
    // Alone on its page it is a key among others, too.
    let net = Servers::with(GITHUB, two.clone());
    let (said, code, _) = look(&root, &net, &[&print, "--online"]);
    assert_eq!(code, 3);
    has(&said, &["github has no such key among its 1\n"]);
    // A line that says it is of one kind and has another has no key.
    let false_one = two.replacen("sk-ssh-ed25519", "sk-ssh-other", 1);
    let net = Servers::with(GITHUB, false_one);
    let (said, code, _) = look(&root, &net, &[&other, "--online"]);
    assert_eq!(code, 1);
    has(&said, &["there is no public key in its answer"]);
}

/// Git and GnuPG often name the subkey that signed. A server answers that with
/// its main key.
#[test]
fn a_subkey_is_not_found_but_its_main_key_is_named() {
    let root = state("subkey");
    let sub = [&[4, 0, 0, 0, 0, 1, 8, 0][..], &[0xc1; 256]].concat();
    let mut packets = crate::sign::base64(PGP).unwrap();
    packets.extend(pgp::wrap(14, &sub));
    // The fingerprint of a subkey is made as that of a main key.
    let alone = pgp::read(&pgp::armour(&pgp::wrap(6, &sub))).unwrap();
    let print = alone.keys[0].fingerprint();
    let url = ASKED.replace(PRINT, &print);
    let net = Servers::with(&url, pgp::armour(&packets));
    let (said, code, doc) = look(&root, &net, &[&print, "--online"]);
    assert_eq!(code, 3);
    has(
        &said,
        &[&format!(
            "server sent the key {PRINT}, which says that this is a subkey of it."
        )],
    );
    assert!(!said.contains("found at"), "{said}");
    assert_eq!(doc["online"]["answers"][0]["subkey_of"], PRINT);
}

#[test]
fn what_was_to_be_saved_and_is_not_is_no_success() {
    let (root, print) = sample("online-not-saved");
    quiet(&root, &["source", "add", "github", GITHUB]).unwrap();
    let net = Servers::with(GITHUB, key(1).line());
    // The ledger knows the key, so that without --save all is well.
    assert_eq!(look(&root, &net, &[&print, "--online"]).1, 0);
    let (said, code, doc) = look(&root, &net, &[&print, "--online", "--save", "x"]);
    assert_eq!(code, 3);
    has(
        &said,
        &[
            "machine · desk · ",
            "nothing was saved: no address had the key",
        ],
    );
    assert_eq!(doc["online"]["not_saved"], "no address had the key");
}

#[test]
fn a_pgp_server_gets_the_fingerprint_alone_and_its_user_ids_are_only_words() {
    let root = state("pgp");
    let page = pgp_key(&["Ana <ana@example.org>", "The \u{1b}]0;x\u{7} administrator"]);
    let net = Servers::with(ASKED, page);
    let spaced = "C959 BDBA FA32 A2F8 9A15  3B67 8CFD E121 9796 5A9A";
    let words: Vec<_> = spaced.split(' ').filter(|w| !w.is_empty()).collect();
    let small = format!("0x{}", PRINT.to_lowercase());
    for asked in [vec![PRINT], vec![spaced], words, vec![&small]] {
        let (said, code, doc) = look(&root, &net, &[&asked[..], &["--online"]].concat());
        assert_eq!(code, 0, "{said}");
        has(
            &said,
            &[
                &format!("a PGP key, found at server, not checked · {PRINT}\n"),
                "  PGP version 4, EdDSA, made 2014-08-19; no signature in it was checked\n",
                "  its user IDs, which anyone may have written:\n    Ana <ana@example.org>\n",
                "    The ?]0;x? administrator\n",
                "github is not asked: a list of SSH keys has no key with a PGP fingerprint",
            ],
        );
        assert_eq!(doc["online"]["answers"][0]["key"]["fingerprint"], PRINT);
        assert_eq!(doc["online"]["not_asked"][0]["source"], "github");
    }
    assert!(net.asked().iter().all(|url| url == ASKED));
    has(&net.log.borrow()[0], &[ASKED, "it learns the fingerprint"]);

    let net = Servers::with(ASKED, pgp_key(&[]));
    has(
        &look(&root, &net, &[PRINT, "--online"]).0,
        &["it came without a user ID"],
    );
    let ids: Vec<_> = (0..23).map(|n| n.to_string()).collect();
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();
    let net = Servers::with(ASKED, pgp_key(&ids));
    has(
        &look(&root, &net, &[PRINT, "--online"]).0,
        &["    19\n    and 3 more\n"],
    );
}

/// What somebody else sends is not taken for what was asked for.
#[test]
fn an_answer_that_does_not_fit_is_dropped() {
    let root = state("others");
    let mut other = crate::sign::base64(PGP).unwrap();
    *other.last_mut().unwrap() ^= 1;
    other.extend(pgp::wrap(13, b"Mallory"));
    let net = Servers::with(ASKED, pgp::armour(&other));
    let (said, code, doc) = look(&root, &net, &[PRINT, "--online", "--save", "Ana"]);
    assert_eq!(code, 3);
    has(
        &said,
        &["server sent another key than the one asked for, which was dropped"],
    );
    assert!(
        !said.contains("Mallory") && !said.contains("saved as"),
        "{said}"
    );
    assert_eq!(doc["online"]["answers"][0]["state"], "not found");
    assert_eq!(doc["online"]["answers"][0]["key"], Value::Null);
    assert!(doc["online"].get("saved").is_none());
    assert!(!root.join("found-keys").exists());

    // The right one beside it is found, with its own user IDs only.
    other.extend(crate::sign::base64(PGP).unwrap());
    other.extend(pgp::wrap(13, b"Ana"));
    let net = Servers::with(ASKED, pgp::armour(&other));
    let (said, code, _) = look(&root, &net, &[PRINT, "--online"]);
    assert_eq!(code, 0);
    assert!(
        said.contains("    Ana\n") && !said.contains("Mallory"),
        "{said}"
    );
}

#[test]
fn only_a_whole_fingerprint_is_asked_for() {
    let root = state("whole");
    let print = key(1).fingerprint();
    let short = "short PGP key ID, which two keys can have";
    let whole = "only for a whole fingerprint";
    for (asked, why) in [
        (&PRINT[32..], short),
        (&PRINT[24..], short),
        (&PRINT[8..], short),
        (&PRINT[1..], short),
        ("0xC959BDBA", short),
        ("9796 5A9A", short),
        (&print[..20], whole),
        (&print[8..], whole),
    ] {
        let said = quiet(&root, &["lookup", asked, "--online"]).unwrap_err();
        assert!(said.contains(why), "{asked}: {said}");
    }
    // Here, too, where it can't be the part of another fingerprint.
    for asked in ["0xC959BDBA", "9796 5A9A", "0XC959BDBAFA32A2F8"] {
        has(&quiet(&root, &["lookup", asked]).unwrap_err(), &[short]);
    }
    for id in [&PRINT[32..], &PRINT[24..]] {
        let (said, code) = quiet(&root, &["lookup", id]).unwrap();
        assert_eq!(code, 3);
        has(&said, &["as the ID of a PGP key it is too short"]);
    }
    for part in ["abcdefgh", "abcdef0123"] {
        let (said, _) = quiet(&root, &["lookup", part]).unwrap();
        assert!(!said.contains("too short"), "{said}");
    }
    // Without SHA256: it is as good.
    let net = Servers::with(GITHUB, key(1).line());
    assert_eq!(look(&root, &net, &[&print[7..], "--online"]).1, 0);
    // The longer fingerprint of version 6.
    let long = "CB186C4F0609A697E4D52DFA6C722B0C1F1E27C18A56708F6525EC27BAD9ACC9";
    let key = "xioGY4d/4xsAAAAg+U2nu0jWCmHlZ3BqZYfQMxmZu52JGggkLq2EVD34laM=";
    let page = pgp::armour(&crate::sign::base64(key).unwrap());
    let net = Servers::with(&ASKED.replace(PRINT, long), page);
    let (said, code, _) = look(&root, &net, &[long, "--online"]);
    assert_eq!(code, 0);
    has(&said, &["PGP version 6, Ed25519"]);
}

#[test]
fn one_address_alone_is_asked_when_it_is_named() {
    let root = state("one");
    let team = "https://team.example.org/keys";
    quiet(&root, &["source", "add", "team", team]).unwrap();
    let print = key(1).fingerprint();
    let list = key(1).line();
    let net = Servers::with(GITHUB, "").and(team, Ok(Some(list.clone().into())));
    let (said, code, _) = look(&root, &net, &[&print, "--online", "--source", "GitHub"]);
    assert_eq!((code, net.asked().contains(&team.to_owned())), (3, false));
    has(&said, &["github has no such key among its 0"]);
    assert!(!said.contains("team") && !said.contains("server"), "{said}");
    let (_, code, doc) = look(&root, &net, &[&print, "--online"]);
    assert_eq!(
        (code, doc["online"]["answers"][1]["state"] == "found"),
        (0, true)
    );
    // When several have it, the first is noted.
    let net = Servers::with(GITHUB, &list[..]).and(team, Ok(Some(list.clone().into())));
    look(&root, &net, &[&print, "--online", "--save", "Ana"]);
    let kept = fs::read_to_string(root.join("found-keys")).unwrap();
    has(&kept, &["found at github on "]);
    // One that has no such keys is not asked, and it is said why.
    for (asked, name, why) in [
        (
            &print[..],
            "server",
            "not server: a PGP server knows no key by an SSH",
        ),
        (
            PRINT,
            "github",
            "not github: a list of SSH keys has no key with a PGP",
        ),
    ] {
        let said = quiet(&root, &["lookup", asked, "--online", "--source", name]);
        has(&said.unwrap_err(), &["nobody was asked, ", why]);
    }
}

#[test]
fn an_address_that_does_not_answer_leaves_it_open() {
    let root = state("failed");
    let team = "https://team.example.org/keys";
    quiet(&root, &["source", "add", "team", team]).unwrap();
    let print = key(1).fingerprint();
    let list = || Ok(Some(key(1).line().into_bytes()));
    let secret = format!("{}\n-BEGIN PRIVATE {}-\nmadeupsecret", key(1).line(), "KEY");
    for (page, why) in [
        (
            Err("no answer within 10 seconds".into()),
            "github gave no answer: no answer within",
        ),
        (
            Ok(None),
            "github gave no answer: there is no page at its address",
        ),
        (
            Ok(Some(b"<html>\n<p>Hello".to_vec())),
            "github gave no answer: there is no public key in its answer",
        ),
        (
            Ok(Some(secret.into_bytes())),
            "it sent a private key: nothing of it was kept",
        ),
    ] {
        let net = Servers::default()
            .and(GITHUB, page.clone())
            .and(team, Ok(Some(Vec::new())));
        let (said, code, doc) = look(&root, &net, &[&print, "--online"]);
        assert_eq!(code, 1, "nobody knows: {said}");
        has(&said, &[why, "team has no such key among its 0"]);
        assert!(
            !said.contains("madeup") && !said.contains("grants"),
            "{said}"
        );
        assert_eq!(doc["online"]["answers"][0]["state"], "failed");
        // Found elsewhere is found.
        let net = Servers::default().and(GITHUB, page).and(team, list());
        let (said, code, _) = look(&root, &net, &[&print, "--online"]);
        assert_eq!(code, 0);
        has(&said, &[why, "found at team, not checked"]);
    }
    // A key server without the key says so with a 404.
    for (page, code, why) in [
        (Ok(None), 3, "server has no such key\n"),
        (
            Ok(Some(b"<html>".to_vec())),
            1,
            "there is no PGP public key in its answer",
        ),
        (
            Ok(Some(pgp::armour(&pgp::wrap(6, &[5; 60])).into())),
            1,
            "it sent a PGP key that Aeon can't read",
        ),
        (
            Ok(Some(vec![0xff; 100])),
            1,
            "there is no PGP public key in its answer",
        ),
        (
            Ok(Some(pgp_key(&[])[..99].into())),
            1,
            "the PGP key is damaged",
        ),
    ] {
        let net = Servers::default().and(ASKED, page);
        let (said, is, _) = look(&root, &net, &[PRINT, "--online"]);
        assert_eq!(is, code, "{said}");
        has(&(said + "\n"), &[why]);
    }
    let found = json!({"matches": [1], "online": {"answers": [{"state": "failed"}]}});
    assert_eq!(
        crate::identity::lookup::code(&found),
        0,
        "known here is known"
    );
}

/// A saved key is a name for a fingerprint, with where and when it was found.
#[test]
fn a_saved_key_gets_a_name_and_no_right() {
    let (root, _) = sample("online-save");
    quiet(&root, &["source", "add", "github", GITHUB]).unwrap();
    quiet(&root, &["source", "add", "server", SERVER]).unwrap();
    let audit = || crate::identity::audit(&root).unwrap().unwrap();
    let before = audit();
    let other = Public::Ed25519(stranger().verifying_key());
    let print = other.fingerprint();
    let net = Servers::with(GITHUB, format!("{} what the page says", other.line()))
        .and(ASKED, Ok(Some(pgp_key(&["Mallory"]).into())));
    let save = |asked: &str, name: &str| {
        let words = ["lookup", asked, "--online", "--save", name];
        run(&root, &net, &words, false).unwrap().0
    };
    has(
        &save(&print, "Ana Smith"),
        &["saved as Ana Smith in the keyring found"],
    );
    let after = audit();
    assert_eq!(
        (after.signed, after.unsigned, &after.refused),
        (before.signed, before.unsigned, &before.refused)
    );
    assert!(after.identities == before.identities, "it is no identity");
    let (text, code) = crate::chain::verify(&["--root".into(), root.as_os_str().into()]).unwrap();
    assert_eq!(code, 4, "one signature of the sample is refused");
    has(
        &text,
        &["signed by Ana Smith (keyring found), not an identity here"],
    );

    has(&save(PRINT, "Ben"), &["saved as Ben in the keyring found"]);
    let day = crate::clock::today();
    for (asked, name, url) in [(&print[..], "Ana Smith", GITHUB), (PRINT, "Ben", SERVER)] {
        let (said, code) = quiet(&root, &["lookup", asked]).unwrap();
        assert_eq!(code, 0);
        has(
            &said,
            &[
                &format!("{name} · "),
                "  from the keyring found, line ",
                ": not an identity here\n",
                &format!(" on {day}T"),
                &format!("Z, not checked: {url}\"\n"),
            ],
        );
        assert!(
            !said.contains("Mallory") && !said.contains("page says"),
            "{said}"
        );
    }
    // The same key once more takes the place of the old line.
    save(&print, "Anna");
    let kept = fs::read_to_string(root.join("found-keys")).unwrap();
    assert_eq!(kept.lines().count(), 3, "{kept}");
    assert!(
        kept.contains("\"Anna\" ssh-ed25519 ") && !kept.contains("Ana Smith"),
        "{kept}"
    );
    let (said, _) = quiet(&root, &["keyring", "list"]).unwrap();
    has(
        &said,
        &[
            "found  2 keys, only to look up names  ",
            PRINT,
            "  Ben\n    noted there: \"found at server on ",
        ],
    );
    assert!(
        !said.contains("changed") && !said.contains("skipped"),
        "{said}"
    );
    // The ledger tells of the file, not of the key, the address or the path.
    let records = fs::read_to_string(root.join(Log::Records.name())).unwrap();
    let mine: Vec<_> = records
        .lines()
        .filter(|l| l.contains("\"keyring\""))
        .collect();
    assert_eq!(mine.len(), 3);
    for line in mine {
        let e: Value = serde_json::from_str(line).unwrap();
        assert_eq!((&e["op"], &e["name"]), (&"attach".into(), &"found".into()));
        for word in [PRINT, "example", "Ben", "found-keys"] {
            assert!(!line.contains(word), "{line}");
        }
    }
}

/// What another program wrote in the file is neither taken over nor lost.
#[test]
fn a_file_that_was_changed_is_not_written_over() {
    let root = state("changed");
    let net = Servers::with(GITHUB, format!("{}\n{}\n", key(1).line(), key(2).line()));
    let save = |seed: u8, name: &str| {
        let print = key(seed).fingerprint();
        let words = ["lookup", &print, "--online", "--save", name];
        run(&root, &net, &words, false)
    };
    let path = root.join("found-keys");
    save(1, "Ana").unwrap();
    let ours = fs::read_to_string(&path).unwrap();
    let more = format!("{ours}\"Mallory\" {}\n", key(3).line());
    fs::write(&path, &more).unwrap();
    let why = save(2, "Ben").unwrap_err();
    has(
        &why,
        &[
            "github has the key, but it is not saved",
            "has changed since",
            "attach",
        ],
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), more);

    // Attached again by hand it is the same keyring, wherever Aeon's folder is.
    let file = path.to_str().unwrap();
    quiet(&root, &["keyring", "attach", file, "--name", "found"]).unwrap();
    let kept = fs::read_to_string(root.join("keyrings.json")).unwrap();
    assert!(kept.contains("\"path\":\"found-keys\""), "{kept}");
    save(2, "Ben").unwrap();
    quiet(&root, &["keyring", "detach", "found"]).unwrap();
    let left = fs::read_to_string(&path).unwrap();
    let why = save(2, "Ben").unwrap_err();
    has(&why, &["found-keys is there and not attached"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), left);

    // Under another name it stays the one, and that name is said.
    quiet(&root, &["keyring", "attach", file, "--name", "mine"]).unwrap();
    fs::write(&path, format!("{left}# more\n")).unwrap();
    has(&save(2, "Ben").unwrap_err(), &["\" --name \"mine\""]);
    fs::write(&path, &left).unwrap();
    has(&save(2, "Ben").unwrap().0, &["in the keyring mine"]);
    quiet(&root, &["keyring", "detach", "mine"]).unwrap();
    // However its path is written.
    fs::create_dir(root.join("x")).unwrap();
    let written = match cfg!(windows) {
        true => file.to_uppercase(),
        false => root.join("x/../found-keys").to_str().unwrap().to_owned(),
    };
    quiet(&root, &["keyring", "attach", &written, "--name", "found"]).unwrap();
    save(2, "Ben").unwrap();
    quiet(&root, &["keyring", "detach", "found"]).unwrap();

    // Another file has the name.
    fs::remove_file(&path).unwrap();
    let other = root.join("other");
    fs::write(&other, key(1).line()).unwrap();
    let other = other.to_str().unwrap();
    quiet(&root, &["keyring", "attach", other, "--name", "Found"]).unwrap();
    has(
        &save(2, "Ben").unwrap_err(),
        &["another file is attached as found"],
    );
    quiet(&root, &["keyring", "detach", "Found"]).unwrap();
    // A name that would make the file one of a private key.
    let why = save(2, "PRIVATE KEY").unwrap_err();
    has(&why, &["it is not saved: "]);
    assert!(!path.exists());
    save(2, "Ben").unwrap();
    // Nor does it grow without end.
    let mut full = fs::read_to_string(&path).unwrap();
    full.push_str(&format!("# {}\n", "x".repeat((1 << 20) - full.len() - 3)));
    fs::write(&path, &full).unwrap();
    quiet(&root, &["keyring", "attach", file, "--name", "found"]).unwrap();
    has(&save(1, "Ana").unwrap_err(), &["found-keys is full"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), full);
    // One that was deleted begins anew.
    fs::remove_file(&path).unwrap();
    save(1, "Ana").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
    // What somebody put behind a # stays.
    let noted = format!("# {}\n", key(2).line());
    fs::write(&path, &noted).unwrap();
    let why = quiet(&root, &["keyring", "attach", file, "--name", "found"]);
    has(&why.unwrap_err(), &["no public key in it"]);
    let noted = format!("{noted}{}\n", key(1).line());
    fs::write(&path, &noted).unwrap();
    quiet(&root, &["keyring", "attach", file, "--name", "found"]).unwrap();
    save(2, "Ben").unwrap();
    let kept = fs::read_to_string(&path).unwrap();
    assert!(kept.starts_with(&noted), "{kept}");
}

/// A folder may have a name that is no text.
#[cfg(unix)]
#[test]
fn a_folder_with_any_name_keeps_and_shows_the_keys() {
    use std::os::unix::ffi::OsStrExt;
    let dir = crate::scratch::test_dir("online-any-name");
    let root = dir.join(std::ffi::OsStr::from_bytes(b"a\xffb"));
    fs::create_dir(&root).unwrap();
    quiet(&root, &["source", "add", "github", GITHUB]).unwrap();
    let net = Servers::with(GITHUB, key(1).line());
    let print = key(1).fingerprint();
    let words = ["lookup", &print, "--online", "--save", "Ana"];
    run(&root, &net, &words, false).unwrap();
    let (said, _) = quiet(&root, &["keyring", "list"]).unwrap();
    has(&said, &["found  1 key, ", "a\u{fffd}b"]);
}

/// Several that save a key at the same time lose none.
#[test]
fn keys_that_are_saved_at_once_are_all_there() {
    let root = state("saved-at-once");
    std::thread::scope(|all| {
        for seed in 1..9 {
            let root = &root;
            all.spawn(move || {
                let net = Servers::with(GITHUB, key(seed).line());
                let (print, name) = (key(seed).fingerprint(), format!("k{seed}"));
                let words = ["lookup", &print, "--online", "--save", &name];
                run(root, &net, &words, false).unwrap();
            });
        }
    });
    let (said, _) = quiet(&root, &["keyring", "list"]).unwrap();
    has(&said, &["found  8 keys, "]);
    assert!(!said.contains("changed"), "{said}");
}

/// Without a record in the ledger the keyring stays as it was.
#[test]
fn a_key_is_saved_with_its_record_or_not_at_all() {
    let root = state("unrecorded");
    let net = Servers::with(GITHUB, format!("{}\n{}\n", key(1).line(), key(2).line()));
    let save = |seed: u8| {
        let print = key(seed).fingerprint();
        let words = ["lookup", &print, "--online", "--save", "Ana"];
        run(&root, &net, &words, false)
    };
    let records = root.join(Log::Records.name());
    let path = root.join("found-keys");
    fs::create_dir_all(records.parent().unwrap()).unwrap();
    fs::write(&records, "").unwrap();
    let open = fs::metadata(&records).unwrap().permissions();
    let mut shut = open.clone();
    shut.set_readonly(true);
    // The ledger can be read, and nothing can be added to it.
    let unrecorded = |seed: u8| {
        fs::set_permissions(&records, shut.clone()).unwrap();
        let refused = fs::File::options().write(true).open(&records).is_err();
        let done = save(seed);
        fs::set_permissions(&records, open.clone()).unwrap();
        // Not for the administrator of a Unix system.
        assert_eq!(done.is_err(), refused);
        refused
    };
    if !unrecorded(1) {
        return;
    }
    assert!(!path.exists());
    save(1).unwrap();
    let old = fs::read_to_string(&path).unwrap();
    assert!(unrecorded(2));
    assert_eq!(fs::read_to_string(&path).unwrap(), old);
    let (said, _) = quiet(&root, &["keyring", "list"]).unwrap();
    assert!(!said.contains("changed"), "{said}");
    save(2).unwrap();
}

#[test]
fn a_worker_sets_no_address_and_saves_no_key() {
    for (words, refused) in [
        (&["source", "add", "x", SERVER][..], true),
        (&["source", "remove", "x"], true),
        (&["source", "list"], false),
        (&["lookup", PRINT, "--online", "--save", "x"], true),
        (&["lookup", "--save", "x", PRINT, "--online"], true),
        (&["lookup", PRINT, "--online"], false),
    ] {
        let words: Vec<_> = words.iter().map(|w| (*w).to_owned()).collect();
        assert_eq!(
            cli::not_by_a_worker(&words, || true).is_err(),
            refused,
            "{words:?}"
        );
        assert!(cli::not_by_a_worker(&words, || false).is_ok());
    }
}
