// SPDX-License-Identifier: BSD-3-Clause
use super::readers::{Ring, Set, Source, new_key};
use super::*;
use crate::sign::keeper::{private_file, private_open};
use crate::sign::keys::Keys;
use std::fs;
use std::path::Path;

fn unhex(text: &str) -> Vec<u8> {
    let digit = |b: u8| (b as char).to_digit(16).unwrap() as u8;
    let two = text.as_bytes().chunks(2);
    two.map(|two| digit(two[0]) << 4 | digit(two[1])).collect()
}

fn secret(hex: &str) -> Secret {
    Zeroizing::new(unhex(hex).try_into().unwrap())
}

/// RFC 9180, A.2.1: base mode, the first text of its list. What HPKE makes at
/// random is made of `ikmE` there, and so it is here.
#[test]
fn hpke_fits_its_published_vector() {
    let reader = Private::derived(&secret(
        "1ac01f181fdf9f352797655161c58b75c656a6cc2716dcb66372da835542e1df",
    ));
    // The bits that X25519 sets itself (RFC 7748, 5) are set already here.
    let mut own = unhex("8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb");
    own[0] &= 0xf8;
    own[KEY - 1] = own[KEY - 1] & 0x7f | 0x40;
    assert_eq!(reader.expose()[..], own);
    assert_eq!(
        reader.public().0[..],
        unhex("4310ee97d88cc1f088a5576c77ab0cf5c3ac797f3d95139c6c84b5429c59662a")
    );
    let ephemeral = "909a9b35d3dc4713a5e72a4da274b55d3d3821a37e5d099e74a647db583a904b";
    let info = unhex("4f6465206f6e2061204772656369616e2055726e");
    let text = unhex("4265617574792069732074727574682c20747275746820626561757479");
    let made = seal(
        secret(ephemeral),
        &reader.public(),
        &info,
        b"Count-0",
        &text,
    );
    let wanted = [
        "1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a",
        "1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db",
        "21993c62ce81883d2dd1b51a28",
    ];
    let locked = unhex(&wanted.concat());
    assert_eq!(made.unwrap(), locked);
    let opened = |bound: &[u8]| unseal(&reader, &info, bound, &locked);
    assert_eq!(opened(b"Count-0").unwrap()[..], text);
    assert!(opened(b"Count-1").is_err());
}

/// RFC 8439, 2.8.2 and A.5.
#[test]
fn chacha20_poly1305_fits_its_published_vectors() {
    let key = secret("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
    let nonce = unhex("070000004041424344454647").try_into().unwrap();
    let bound = unhex("50515253c0c1c2c3c4c5c6c7");
    let text = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for \
                 the future, sunscreen would be it.";
    let wanted = unhex(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
         3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
         92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
         3ff4def08e4b7a9de576d26586cec64b6116\
         1ae10b594f09e26a7e902ecbd0600691",
    );
    assert_eq!(encrypt(&key, nonce, &bound, text).unwrap(), wanted);
    assert_eq!(decrypt(&key, nonce, &bound, &wanted).unwrap()[..], text[..]);
    assert!(decrypt(&key, nonce, b"", &wanted).is_none());

    let key = secret("1c9240a5eb55d38af333888604f6b5f0473917c1402b80099dca5cbc207075c0");
    let nonce = unhex("000000000102030405060708").try_into().unwrap();
    let bound = unhex("f33388860000000000004e91");
    let mut locked = unhex(
        "64a0861575861af460f062c79be643bd5e805cfd345cf389f108670ac76c8cb2\
         4c6cfc18755d43eea09ee94e382d26b0bdb7b73c321b0100d4f03b7f355894cf\
         332f830e710b97ce98c8a84abd0b948114ad176e008d33bd60f982b1ff37c855\
         9797a06ef4f0ef61c186324e2b3506383606907b6a7c02b0f9f6157b53c867e4\
         b9166c767b804d46a59b5216cde7a4e99040c5a40433225ee282a1b0a06c523e\
         af4534d7f83fa1155b0047718cbc546a0d072b04b3564eea1b422273f548271a\
         0bb2316053fa76991955ebd63159434ecebb4e466dae5a1073a6727627097a10\
         49e617d91d361094fa68f0ff77987130305beaba2eda04df997b714d6c6f2c29\
         a6ad5cb4022b02709b\
         eead9d67890cbb22392336fea1851f38",
    );
    let text = decrypt(&key, nonce, &bound, &locked).unwrap();
    assert!(text.starts_with(b"Internet-Drafts are draft documents valid"));
    for i in 0..locked.len() {
        locked[i] ^= 1;
        assert!(decrypt(&key, nonce, &bound, &locked).is_none(), "{i}");
        locked[i] ^= 1;
    }
}

const PLACE: Place = Place {
    chain: "aeon-ledger/1 sha256",
    seq: 7,
    prev: "ab",
    ts: "2026-12-23T10:00:00Z",
    key: 1,
};

#[test]
fn a_record_opens_for_its_reader_in_its_place_only() {
    let reader = Private::new().unwrap();
    let text = r#"{"note":"pr\u00fcfung für Ana","run_id":"r1"}"#;
    let locked = lock(&reader.public(), &PLACE, text).unwrap();
    assert_eq!(*open(&reader, &PLACE, &locked).unwrap(), text);
    assert!(!locked.contains("Ana") && locked.starts_with(METHOD));
    assert!(open(&Private::new().unwrap(), &PLACE, &locked).is_err());
    // Whatever stands in the clear beside it is bound to it.
    for other in [
        Place {
            chain: "x",
            ..PLACE
        },
        Place { seq: 8, ..PLACE },
        Place {
            prev: "ac",
            ..PLACE
        },
        Place {
            ts: "2026-12-23T10:00:01Z",
            ..PLACE
        },
        Place { key: 2, ..PLACE },
    ] {
        assert!(open(&reader, &other, &locked).is_err(), "{other:?}");
    }
    // Nor does it open as something else, however it is asked for.
    let bound = PLACE.bound();
    for what in [Use::Key, Use::Answer] {
        assert!(open_bytes(what, &reader, bound.as_bytes(), &locked).is_err());
    }
    assert!(open_bytes(Use::Record, &reader, bound.as_bytes(), &locked).is_ok());
}

#[test]
fn a_changed_or_cut_record_does_not_open() {
    let reader = Private::new().unwrap();
    let locked = lock(&reader.public(), &PLACE, "{}").unwrap();
    let bytes = base64(locked.split_once(' ').unwrap().1).unwrap();
    let opens = |bytes: &[u8]| {
        let locked = format!("{METHOD} {}", to_base64(bytes));
        open(&reader, &PLACE, &locked).is_ok()
    };
    assert!(opens(&bytes));
    for i in 0..bytes.len() {
        let mut wrong = bytes.clone();
        wrong[i] ^= 1;
        assert!(!opens(&wrong), "{i}");
    }
    for len in [0, 1, KEY - 1, KEY, KEY + 15, KEY + 16, bytes.len() - 1] {
        assert!(!opens(&bytes[..len]), "{len}");
    }
    for odd in ["", " ", METHOD, "none: x", &locked.replace("hpke", "hpkf")] {
        assert!(open(&reader, &PLACE, odd).is_err(), "{odd}");
    }
}

/// The length says how many steps of 512 bytes there are, no more. And one
/// text is never locked the same way twice.
#[test]
fn a_locked_record_shows_little_of_its_length() {
    let reader = Private::new().unwrap().public();
    let len = |n: usize| lock(&reader, &PLACE, &"x".repeat(n)).unwrap().len();
    assert_eq!((len(0), len(1)), (len(512), len(511)));
    assert!(len(513) > len(512));
    assert_eq!(len(513), len(1024));
    assert_ne!(lock(&reader, &PLACE, "x"), lock(&reader, &PLACE, "x"));
    // The spaces are taken off again, so the text may have none there.
    assert!(lock(&reader, &PLACE, "x ").is_err());
}

#[test]
fn a_text_is_never_locked_with_a_key_that_everybody_knows() {
    // Points of a small order: whatever the other half is, the result is 0.
    let mut one = [0; KEY];
    one[0] = 1;
    for weak in [[0; KEY], one] {
        assert!(lock(&Public(weak), &PLACE, "{}").is_err());
    }
    // Nor when HPKE wants more random numbers than were taken for it.
    let mut once = Once {
        bytes: Some(random().unwrap()),
        short: false,
    };
    let mut to = [0; KEY];
    once.try_fill_bytes(&mut to).unwrap();
    assert!(!once.short && to != [0; KEY]);
    once.try_fill_bytes(&mut to).unwrap();
    assert!(once.short);
}

#[test]
fn a_public_key_has_one_way_to_be_written() {
    let key = Private::new().unwrap();
    let line = key.public().line();
    assert_eq!(Public::parse(&format!("{line}\n")).unwrap(), key.public());
    for wrong in ["", "x25519", "x25519 AAAA", &line[..40], &line[7..]] {
        assert!(Public::parse(wrong).is_err(), "{wrong}");
    }
    assert!(Public::parse(&line.replace("x25519", "ssh-ed25519")).is_err());
    // A private one given by mistake is not repeated.
    let why = Public::parse(&key.line()).unwrap_err();
    assert!(why.starts_with("this is a private key"), "{why}");
    assert_eq!(leaks(&key, &[why.as_bytes()]), 0);
}

/// In how many of `texts` the private key stands, in one of the ways somebody
/// could print it.
fn leaks(key: &Private, texts: &[&[u8]]) -> usize {
    let bytes = key.expose();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let ways = [
        bytes.to_vec(),
        hex.to_uppercase().into_bytes(),
        hex.into_bytes(),
        to_base64(bytes).trim_end_matches('=').into(),
        format!("{bytes:?}").into_bytes(),
    ];
    let has = |text: &&&[u8]| {
        ways.iter()
            .any(|way| text.windows(way.len()).any(|part| part == way))
    };
    texts.iter().filter(has).count()
}

#[test]
fn a_private_key_is_wiped_and_never_shown() {
    // Both are wiped when they are dropped: it would not build otherwise.
    fn wiped<T: zeroize::ZeroizeOnDrop>(_: &T) {}
    let key = Private::new().unwrap();
    wiped(&*key.0);
    wiped(&key.line());
    assert_eq!(leaks(&key, &[key.line().as_bytes()]), 1);
    let shown = [format!("{key:?}"), format!("{:#?}", Some(&key))];
    assert_eq!(leaks(&key, &shown.each_ref().map(|s| s.as_bytes())), 0);
    // Where its line gets into a log all the same, it is blanked, also one
    // that does not look like a key.
    for bytes in [*key.expose(), [0; KEY], [0xff; KEY]] {
        let line = Private::from_bytes(&bytes).unwrap().line();
        let blank = crate::secrets::blank(&format!("got {} there", *line));
        for part in line.as_bytes()[PRIVATE.len()..].windows(6) {
            let part = std::str::from_utf8(part).unwrap();
            assert!(!blank.contains(part), "{blank}");
        }
        assert!(blank.starts_with("got ") && blank.ends_with(" there"));
    }
}

/// Only what keeps, makes or hands over a key gets at its bytes.
#[test]
fn few_places_get_at_the_bytes_of_a_private_key() {
    fn sources(dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                sources(&path, out);
            } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                let text = fs::read_to_string(&path).unwrap();
                if text.contains(".expose()") {
                    out.push(name.rsplit_once("/src/").unwrap().1.to_owned());
                }
            }
        }
    }
    let mut found = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    found.sort();
    assert_eq!(found, ["seal.rs", "seal/readers.rs", "sign/keeper.rs"]);
}

/// Keys of made-up readers.
fn keys<const N: usize>() -> [Private; N] {
    std::array::from_fn(|_| Private::new().unwrap())
}

fn again(key: &Private) -> Private {
    Private::from_bytes(key.expose()).unwrap()
}

#[test]
fn named_readers_open_a_text_and_nobody_else() {
    let [ana, ben, eve, recovery] = keys();
    let (set, key) = Set::first(&[ana.public(), ben.public()], &recovery.public()).unwrap();
    assert_eq!((set.number, set.key), (1, key.public()));
    let locked = lock(&set.key, &PLACE, r#"{"a":1}"#).unwrap();
    // As it stands in the ledger: public keys and locked texts only.
    let text = serde_json::to_string(&set).unwrap();
    for key in [&key, &ana, &ben, &recovery] {
        assert_eq!(leaks(key, &[text.as_bytes()]), 0);
    }
    let sets: [Set; 1] = [serde_json::from_str(&text).unwrap()];
    assert_eq!(sets[0], set);
    for reader in [&ana, &ben, &recovery] {
        let ring = Ring::injected(&sets, again(reader)).unwrap();
        assert_eq!(*ring.read(&PLACE, &locked).unwrap(), r#"{"a":1}"#);
        assert_eq!(ring.stopped, None);
    }
    let why = Ring::injected(&sets, again(&eve)).unwrap_err();
    assert!(why.contains("is not one of the ledger's readers"), "{why}");
    // Giving out another's slot as one's own does not open it.
    let false_set = text.replace(&ana.public().line(), &eve.public().line());
    let false_set: Set = serde_json::from_str(&false_set).unwrap();
    assert!(false_set.reads(&eve.public()) && false_set.open(&eve).is_err());
    // Nor does a slot open in a set with another number.
    let mut moved = set.clone();
    moved.number = 2;
    assert!(moved.open(&ana).is_err() && set.open(&ana).is_ok());
}

/// Somebody who can write but not read locks a key of their own for a reader:
/// it is not taken for the records' key.
#[test]
fn another_key_in_place_of_the_records_key_is_refused() {
    let [ana, recovery, own] = keys();
    let (set, _) = Set::first(&[ana.public()], &recovery.public()).unwrap();
    let bound = json!({"number": 1, "key": set.key, "to": ana.public()}).to_string();
    let bound = crate::canonical::text(&serde_json::from_str(&bound).unwrap());
    let put = lock_bytes(Use::Key, &ana.public(), bound.as_bytes(), own.expose()).unwrap();
    let mut text = serde_json::to_value(&set).unwrap();
    for slot in text["readers"].as_array_mut().unwrap() {
        if slot["reader"] == ana.public().line() {
            slot["box"] = put.clone().into();
        }
    }
    let set: Set = serde_json::from_value(text).unwrap();
    let why = set.open(&ana).unwrap_err();
    assert!(why.starts_with("another key was locked"), "{why}");
}

#[test]
fn a_set_names_every_reader_once_and_a_recovery_key() {
    let [ana, ben, recovery] = keys().map(|key: Private| key.public());
    let refused = |readers: &[Public], recovery| Set::first(readers, recovery).unwrap_err();
    assert!(refused(&[], &recovery).starts_with("name at least one reader"));
    for readers in [&[ana, ben, ana][..], &[ana, recovery]] {
        assert!(refused(readers, &recovery).contains("named twice"));
    }
    // Where a key stands does not say whose it is.
    for _ in 0..8 {
        let (set, _) = Set::first(&[ben, ana], &recovery).unwrap();
        let text = serde_json::to_value(&set).unwrap();
        let mut sorted = [ana, ben, recovery];
        sorted.sort();
        for (slot, key) in text["readers"].as_array().unwrap().iter().zip(sorted) {
            assert_eq!(slot["reader"], key.line());
        }
    }
}

#[test]
fn a_new_records_key_opens_the_older_ones_and_not_the_other_way() {
    let [ana, ben, new, recovery] = keys();
    let of = |keys: &[&Private]| keys.iter().map(|k| k.public()).collect::<Vec<_>>();
    let (one, key) = Set::first(&of(&[&ana, &ben]), &recovery.public()).unwrap();
    // Without the key in use there is no next one.
    assert!(one.next(&ana, &of(&[&ana]), &recovery.public()).is_err());
    let (two, key) = one.next(&key, &of(&[&ana]), &recovery.public()).unwrap();
    let (three, _) = two
        .next(&key, &of(&[&ana, &new]), &recovery.public())
        .unwrap();
    let mut sets = [one, two, three];
    let at = |key| Place { key, ..PLACE };
    let locked: Vec<_> = sets
        .iter()
        .map(|set| lock(&set.key, &at(set.number), &format!("text {}", set.number)).unwrap())
        .collect();
    let read = |sets: &[Set], reader: &Private| -> Vec<bool> {
        let ring = Ring::injected(sets, again(reader)).unwrap();
        let texts = (1..=3).map(|n| ring.read(&at(n), &locked[n as usize - 1]));
        texts
            .zip(1..)
            .map(|(text, n)| text.is_ok_and(|text| *text == format!("text {n}")))
            .collect()
    };
    // Who came later reads what was before; who was removed keeps what they
    // had, and reads nothing new.
    assert_eq!(read(&sets, &ana), [true; 3]);
    assert_eq!(read(&sets, &new), [true; 3]);
    assert_eq!(read(&sets, &recovery), [true; 3]);
    assert_eq!(read(&sets, &ben), [true, false, false]);
    assert!(!sets[1].reads(&ben.public()) && !sets[2].reads(&ben.public()));
    // A damaged link locks what is older, says so, and nothing else.
    let mut text = serde_json::to_value(&sets[1]).unwrap();
    text["before"] = lock_bytes(Use::Key, &sets[1].key, b"", &[1; KEY])
        .unwrap()
        .into();
    sets[1] = serde_json::from_value(text).unwrap();
    assert_eq!(read(&sets, &ana), [false, true, true]);
    let ring = Ring::injected(&sets, again(&ana)).unwrap();
    assert!(ring.stopped.unwrap().starts_with("the records' key 1:"));
    let ring = Ring::injected(&sets[2..], again(&ana)).unwrap();
    assert_eq!(ring.stopped.unwrap(), "the records' key 2: it is missing");
}

#[test]
fn this_computers_key_asks_nobody_and_the_recovery_key_does() {
    let root = crate::scratch::test_dir("seal-own");
    let store = crate::sign::fake::Fake::of(&root);
    let file = root.join("stick");
    let (own, recovery) = (
        store.reader().unwrap(),
        store.reader_recovery(&file).unwrap(),
    );
    assert_eq!(store.reader().unwrap(), own, "one is enough");
    let (one, key) = Set::first(&[own], &recovery).unwrap();
    let other = Private::new().unwrap().public();
    let (two, _) = one.next(&key, &[other], &recovery).unwrap();
    let sets = [one, two];
    let opens = |ring: &Ring| [1, 2].map(|n| ring.key(n).is_ok());
    let ring = Ring::own(&sets, &*store).unwrap();
    assert_eq!(opens(&ring), [true, false]);
    assert!(store.questions().is_empty());
    for sets in [sets.clone(), [sets[1].clone(), sets[0].clone()]] {
        let ring = Ring::recovery(&sets, &*store, &file).unwrap();
        assert_eq!(opens(&ring), [true, true]);
        assert_eq!(store.questions(), ["open the ledger"]);
    }
    // A key that is here and does not open does not hide one that does.
    let second = Private::new().unwrap();
    let (mut two, _) = sets[0].next(&key, &[second.public()], &recovery).unwrap();
    store.readers.lock().unwrap().push(second);
    let both = Ring::own(&[sets[0].clone(), two.clone()], &*store).unwrap();
    assert_eq!(opens(&both), [true, true]);
    two.key = other;
    let ring = Ring::own(&[sets[0].clone(), two], &*store).unwrap();
    assert_eq!(opens(&ring), [true, false]);
    store.fail(Some("no such account"));
    let why = Ring::own(&sets, &*store).unwrap_err();
    assert_eq!(why, "no such account");
    let why = Ring::own(&sets[1..], &*store).unwrap_err();
    assert_eq!(why, "this computer has no key that opens the ledger");
}

#[test]
fn a_key_is_handed_over_by_name_and_never_as_an_argument() {
    let take = |args: &[&str]| {
        let mut args: Vec<_> = args.iter().map(Into::into).collect();
        let source = Source::take(&mut args)?;
        let rest = args.into_iter().map(|a| a.into_string().unwrap());
        Ok::<_, String>((source, rest.collect::<Vec<_>>().join(" ")))
    };
    let rest = |text: &str| text.to_owned();
    assert_eq!(take(&["top", "-x"]), Ok((None, rest("top -x"))));
    let got = take(&["top", "--key-stdin", "-x"]);
    assert_eq!(got, Ok((Some(Source::Stdin), rest("top -x"))));
    let got = take(&["--key-fd", "3", "top"]);
    assert_eq!(got, Ok((Some(Source::Fd(3)), rest("top"))));
    let got = take(&["top", "--key-file", "a b"]);
    assert_eq!(got, Ok((Some(Source::File("a b".into())), rest("top"))));
    // What belongs to another program stays as it is.
    let got = take(&["run", "--", "x", "--key-stdin"]);
    assert_eq!(got, Ok((None, rest("run -- x --key-stdin"))));
    let why = take(&["--key-stdin", "--key-fd", "4"]).unwrap_err();
    assert_eq!(why, "give the key in one way only");
    let key = Private::new().unwrap();
    for wrong in [
        &["--key-fd"][..],
        &["--key-fd", "0"],
        &["--key-fd", "2"],
        &["--key-fd", "-1"],
        &["--key-fd", &key.line()],
        &["--key-file"],
        &["--key-file", "--"],
    ] {
        let why = take(wrong).unwrap_err();
        assert!(why.contains(" needs the n"), "{why}");
        assert_eq!(leaks(&key, &[why.as_bytes()]), 0);
    }
    // Somebody takes the file's name for the key: it is not repeated.
    let source = Source::File(key.line().as_str().into());
    let why = source.read().unwrap_err();
    assert_eq!(leaks(&key, &[why.as_bytes()]), 0);
}

#[test]
fn only_the_first_line_is_the_key() {
    let key = Private::new().unwrap();
    let read = |mut text: &[u8]| {
        let got = super::readers::line(&mut text);
        (got.map(|key| key.public()), text.to_vec())
    };
    let line = key.line();
    for end in ["\n", "\r\n"] {
        let text = format!("{}{end}{{\"next\":1}}\n", *line);
        let (got, rest) = read(text.as_bytes());
        assert_eq!(got, Ok(key.public()));
        assert_eq!(rest, b"{\"next\":1}\n");
    }
    assert_eq!(read(line.as_bytes()).0, Ok(key.public()));
    let long = format!("{}{}", *line, "=".repeat(200));
    for wrong in [
        "",
        "\n",
        "x",
        "\u{1b}[2J",
        &line[..30],
        &line[1..],
        &line[..line.len() - 1],
        &format!("{}0", *line),
        &format!("{}g", &line[..line.len() - 1]),
        &line.replace("KEY-", "KEY- "),
        &format!(" {}", *line),
        &long,
        &key.public().line(),
    ] {
        let why = read(wrong.as_bytes()).0.unwrap_err();
        assert_eq!(leaks(&key, &[why.as_bytes()]), 0);
        assert!(!why.contains("[2J") && !why.contains(&line[16..]), "{why}");
    }
    assert_eq!(read(b"").0.unwrap_err(), "no key came");
}

#[test]
fn a_new_key_is_in_a_file_of_its_owner_alone() {
    let state = crate::scratch::test_dir("seal-state");
    let away = crate::scratch::test_dir("seal-stick");
    let file = away.join("key");
    let public = new_key(&file, Some(&state)).unwrap();
    let got = Source::File(file.clone()).read().unwrap();
    assert_eq!(got.public(), public);
    // One line, as it can be handed over in the other ways, too.
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text, format!("{}\n", *got.line()));
    let why = new_key(&file, None).unwrap_err();
    assert!(why.contains("not overwritten"), "{why}");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    // Not beside what it opens.
    let why = new_key(&state.join("key"), Some(&state)).unwrap_err();
    assert!(why.contains("Aeon's own folder"), "{why}");
    assert!(!state.join("key").exists());
    assert!(new_key(&away.join("no/key"), None).is_err());
    let why = Source::File(away.to_path_buf()).read().unwrap_err();
    assert!(why.contains("no ordinary file"), "{why}");
}

#[cfg(unix)]
#[test]
fn a_key_file_that_others_may_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let away = crate::scratch::test_dir("seal-rights");
    let file = away.join("key");
    private_file(&file, "x\n").unwrap();
    let mode = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(private_open(&file).is_ok());
    for wide in [0o640, 0o604, 0o660, 0o644] {
        mode(wide);
        let why = private_open(&file).unwrap_err();
        assert!(why.starts_with("others may read"), "{wide:o} {why}");
    }
    mode(0o400);
    assert!(private_open(&file).is_ok());
}

#[cfg(windows)]
#[test]
fn a_key_file_that_others_may_read_is_refused() {
    use crate::sign::file_with_rights;
    let away = crate::scratch::test_dir("seal-rights");
    let file = away.join("key");
    private_file(&file, "x\n").unwrap();
    assert!(private_open(&file).is_ok());
    // OW is whoever owns the file, SY the system, BA the administrators.
    let mine = "(A;;FA;;;OW)(A;;FA;;;SY)(A;;FA;;;BA)";
    for (i, (more, good)) in [
        ("", true),
        // Everyone may not read, or only see the file's size.
        ("(D;;FR;;;AN)", true),
        ("(A;;0x80;;;WD)", true),
        ("(A;;FR;;;WD)", false),
        ("(A;;FA;;;BU)", false),
        ("(A;;GR;;;AU)", false),
        // May give themselves the right.
        ("(A;;WD;;;AU)", false),
        ("(A;;WO;;;AU)", false),
    ]
    .into_iter()
    .enumerate()
    {
        let file = away.join(i.to_string());
        drop(file_with_rights(&file, &format!("D:P{mine}{more}")).unwrap());
        let got = private_open(&file);
        assert_eq!(got.is_ok(), good, "{more} {got:?}");
    }
}

/// The file that Aeon was started with is closed once the key was read, so
/// that no program it starts gets it.
#[cfg(target_os = "linux")]
#[test]
#[allow(unsafe_code)]
fn an_open_file_is_taken_once_and_closed() {
    use std::os::fd::AsRawFd;
    let away = crate::scratch::test_dir("seal-fd");
    let path = away.join("key");
    let public = new_key(&path, None).unwrap();
    let file = fs::File::open(&path).unwrap();
    // What Aeon opened itself is not taken.
    let own = Source::Fd(file.as_raw_fd()).read().unwrap_err();
    assert_eq!(own, "--key-fd names no file that Aeon was started with");
    // As a shell leaves it for the program it starts: open for that, too. The
    // number is far from those that other tests get.
    // SAFETY: a new number for a file that is open.
    let given = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 700) };
    assert!(given >= 700);
    let key = Source::Fd(given).read().unwrap();
    assert_eq!(key.public(), public);
    // SAFETY: this only asks about the number.
    assert_eq!(unsafe { libc::fcntl(given, libc::F_GETFD) }, -1);
    assert!(Source::Fd(given).read().is_err());
}

#[cfg(not(target_os = "linux"))]
#[test]
fn an_open_file_is_for_linux() {
    assert!(Source::Fd(3).read().unwrap_err().contains("is for Linux"));
}
