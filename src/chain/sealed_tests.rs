// SPDX-License-Identifier: BSD-3-Clause
use super::tests::check;
use super::write::append_within;
use super::*;
use crate::ledger::source;
use crate::scratch::Scratch;
use crate::seal::readers::{Ring, Set};
use crate::seal::{Private, Public};
use crate::sign::fake::Fake;
use crate::sign::{Keys as _, Method, Purpose, message, write};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use std::fs;
use std::time::{Duration, Instant};

/// Words that stand in the records of these tests and nowhere else.
const WORDS: [&str; 4] = ["zebrafinch-7", "quillfeather", "ocelot-T9", "marrowbone"];

fn map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(map) => map,
        _ => panic!("an object"),
    }
}

/// An encrypted ledger: Ana is its administrator, and this computer's own
/// key reads it.
pub(crate) struct Sealed {
    pub root: Scratch,
    pub set: Set,
    /// The private half of the records' key.
    key: Private,
    recovery: Public,
}

pub(crate) fn encrypted(name: &str) -> Sealed {
    let root = crate::scratch::test_dir(&format!("sealed-{name}"));
    crate::identity::tests::command(&root, &["create", "Ana", "--kind", "person"]);
    let keys = Fake::of(&root);
    let recovery = Private::new().unwrap().public();
    let (set, key) = Set::first(&[keys.reader().unwrap()], &recovery).unwrap();
    crate::identity::name_readers(&root, &*keys, &set).unwrap();
    Sealed {
        root,
        set,
        key,
        recovery,
    }
}

/// A record with the marked words, of the run `run`.
fn marked(run: &str) -> Map<String, Value> {
    map(
        json!({"event": "verdict", "run_id": format!("{run}-{}", WORDS[0]),
        "verdict": "pass", "note": format!("for {} only", WORDS[1]), "task": WORDS[2],
        "agent": WORDS[3], "ts": "2026-12-20T10:00:00.250Z"}),
    )
}

fn marked_event(run: &str) -> Map<String, Value> {
    map(
        json!({"specversion": "1.0", "type": "a2a.v1.TaskStatusUpdateEvent", "id": run,
        "lmrun": format!("{run}-{}", WORDS[0]), "lmtask": WORDS[2], "lmagent": WORDS[3],
        "time": "2026-12-20T10:00:01Z", "subject": WORDS[1],
        "data": {"status": {"state": "TASK_STATE_SUBMITTED"}}}),
    )
}

/// The same ledger as another computer has it, which got the files and no key.
pub(crate) fn copied(from: &Path, name: &str) -> Scratch {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            match entry.file_type().unwrap().is_dir() {
                true => copy(&entry.path(), &to),
                false => drop(fs::copy(entry.path(), to).unwrap()),
            }
        }
    }
    let to = crate::scratch::test_dir(&format!("sealed-{name}"));
    copy(from, &to);
    to
}

/// The files below `dir` that hold one of the marked words, by their names.
fn holding(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(holding(&path));
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        let has = |word: &&str| {
            bytes
                .windows(word.len())
                .any(|part| part == word.as_bytes())
        };
        if WORDS.iter().any(has) {
            out.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    out
}

fn sealed_lines(root: &Path) -> Vec<Value> {
    let text = fs::read_to_string(root.join(Log::Sealed.name())).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Everything that a reader gets of the records and the event log.
fn read(root: &Path) -> Result<String, String> {
    let mut all = String::new();
    for (_, text) in source::records(root).map_err(|e| e.0)? {
        all += &text;
    }
    let events = source::log_text(root, Log::Events).map_err(|e| e.0)?;
    Ok(all + &events.unwrap_or_default())
}

/// Records of every kind and for every file, written through the chain and
/// once beside it.
fn write_marked(root: &Path) {
    let keys = Fake::of(root);
    let machine = crate::identity::machine(root, &*keys).unwrap();
    append(root, Log::Records, marked("r1")).unwrap();
    append(root, Log::Events, marked_event("e1")).unwrap();
    let mut end = marked("r2");
    end.insert("event".into(), "end".into());
    end.insert("exit".into(), 0.into());
    append_signed(root, Log::Records, end, &|text| machine.sign(text)).unwrap();
    for log in [Log::Prompt, Log::Tuning] {
        append(root, log, marked("r3")).unwrap();
    }
    // The chain is busy: the record is written without a place in it.
    let held = lock::take(root, Duration::ZERO).unwrap();
    append_within(root, Log::Records, marked("r4"), Duration::ZERO, None).unwrap();
    drop(held);
    append(root, Log::Records, marked("r5")).unwrap();
}

#[test]
fn no_word_of_a_record_stands_in_a_file_of_an_encrypted_ledger() {
    let sealed = encrypted("words");
    let root = &sealed.root;
    write_marked(root);
    assert_eq!(holding(root), [""; 0]);
    // In the clear: the place, the second, the key's number, and no more.
    let lines = sealed_lines(root);
    let locked: Vec<_> = lines.iter().filter(|l| l["lmbox"].is_string()).collect();
    assert_eq!(locked.len(), 7, "{}", lines.len());
    for line in &locked {
        let members: Vec<_> = line
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let known = [
            "lmbox", "lmchain", "lmhash", "lmkey", "lmprev", "lmseq", "lmsig", "ts",
        ];
        assert!(members.iter().all(|m| known.contains(m)), "{members:?}");
        assert_eq!(line["lmkey"], 1);
        assert_eq!(
            line["ts"].as_str().unwrap().len(),
            "2026-12-20T10:00:00Z".len()
        );
        // Filled to the next 512 bytes: 32 of the key, 512 and 16 of the tag.
        let filled = line["lmbox"].as_str().unwrap().split_once(' ').unwrap().1;
        assert_eq!(filled.len() % 4, 0);
        assert_eq!((filled.len() / 4 * 3 - 48) / 512, 1, "{}", filled.len());
    }
    let outside: Vec<_> = locked.iter().filter(|l| l["lmseq"].is_null()).collect();
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0]["lmchain"], sealed::NONE);
    // The chain's own records stand in the clear, and tell the second too:
    // here the one that seals the line from outside.
    let own = |l: &&Value| l["event"] == EVENT && l["what"] == OUTSIDE;
    let own: Vec<_> = lines.iter().filter(own).collect();
    assert_eq!(own.len(), 1, "{}", lines.len());
    for line in &lines {
        let ts = line["ts"].as_str().unwrap();
        assert_eq!(ts.len(), "2026-12-20T10:00:00Z".len(), "{ts}");
    }
    // Nor do the names of the files tell what was recorded.
    for log in [Log::Prompt, Log::Tuning] {
        assert!(!root.join(log.name()).exists(), "{}", log.name());
    }
    // Whoever has the key reads them as ever, each in its file.
    let files = source::records(root).unwrap();
    let of = |name: &str| &files.iter().find(|(file, _)| file == name).unwrap().1;
    let records = of("records.jsonl");
    for run in ["r1", "r2", "r4", "r5"] {
        assert!(records.contains(&format!("{run}-{}", WORDS[0])), "{run}");
    }
    assert!(records.contains("none: another program held the chain's lock"));
    for file in ["prompt-events.jsonl", "calibration.jsonl"] {
        assert_eq!(of(file).matches(WORDS[1]).count(), 1, "{file}");
    }
    let events = source::events(root).unwrap();
    let event = events.iter().find(|e| e["id"] == "e1").unwrap();
    assert_eq!(event["subject"], WORDS[1]);
    assert!(event["lmseq"].is_u64() && event["lmbox"].is_null());
    let mut log = String::new();
    std::io::Read::read_to_string(&mut source::log(root, Log::Events).unwrap(), &mut log).unwrap();
    assert_eq!(source::events_len(root).unwrap(), log.len() as u64);
    assert_eq!(Some(log), source::log_text(root, Log::Events).unwrap());
    let live = source::live(root).unwrap();
    let file = live.iter().find(|f| f.name == Log::Records.name()).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file.open().unwrap(), &mut text).unwrap();
    assert_eq!((&text, file.len), (records, records.len() as u64));
    // The chain is whole, and the machine's signature of a locked record is
    // good for who reads it, too.
    let status = check(root);
    assert_eq!(
        (status.word(), &status.locked),
        ("whole", &None),
        "{status:?}"
    );
    assert_eq!(status.keys.last(), Some(&sealed.set));
    let signatures = status.signatures.unwrap();
    assert_eq!(signatures.refused, [], "{:?}", signatures.refused);
    let book = crate::identity::Book::load(root, true).unwrap();
    let end = crate::strike::rows(root).unwrap();
    let end = end.iter().find(|e| e["event"] == "end").unwrap();
    assert!(
        end["lmsig"]
            .as_str()
            .is_some_and(|s| s.starts_with("SHA256:"))
    );
    assert!(book.signed(end).is_some_and(|s| s.keys().len() == 1));
    // What it says of itself gives it no other signature.
    let mut other = end.clone();
    other["exit"] = 1.into();
    assert!(source::signed(end).is_some() && source::signed(&other).is_none());
}

#[test]
fn a_locked_ledger_is_checked_by_anyone_and_read_with_a_key_only() {
    let sealed = encrypted("anyone");
    write_marked(&sealed.root);
    let keys = Fake::of(&sealed.root);
    let machine = crate::identity::machine(&sealed.root, &*keys).unwrap();
    let sign = |text: &str| machine.sign(text);
    append_signed(&sealed.root, Log::Records, marked("r6"), &sign).unwrap();
    let other = copied(&sealed.root, "anyone-copy");
    for said in [
        read(&other),
        source::events(&other)
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        source::live(&other)
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        source::events_len(&other)
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        crate::strike::rows(&other)
            .map(|_| String::new())
            .map_err(|e| e.0),
    ] {
        let why = said.unwrap_err();
        assert!(why.starts_with("the ledger is locked: "), "{why}");
        assert!(why.contains("this computer has no key that opens the ledger"));
    }
    // The file by its name is no way around it.
    let named = source::file(&other.join(Log::Sealed.name())).map(drop);
    assert!(named.unwrap_err().to_string().contains("locked"));
    let status = check(&other);
    assert_eq!(status.word(), "whole", "{status:?}");
    assert_eq!(status.head, check(&sealed.root).head);
    assert_eq!(status.keys.last(), Some(&sealed.set));
    let locked = status.locked.clone().unwrap();
    assert_eq!((locked.records, &locked.refused), (8, &Vec::new()));
    // The machine signed its own first record, the administrator's, the
    // `keys` record and two of the locked ones.
    assert_eq!(locked.signed, 5);
    let args = ["--root".into(), other.to_path_buf().into()];
    let (text, code) = verify(&args).unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(text.starts_with("whole: ") && text.contains("\nlocked: 8 records"));
    assert!(WORDS.iter().all(|word| !text.contains(word)));
    let (text, code) = verify(&[args[0].clone(), args[1].clone(), "--json".into()]).unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (code, &doc["locked"]["records"], &doc["keys"]["number"]),
        (0, &json!(8), &json!(1))
    );
    // A signature that does not fit shows without a key, too: here that of
    // the last record, by somebody who made its hash anew and left no trace
    // in the chain.
    let path = other.join(Log::Sealed.name());
    let text = fs::read_to_string(&path).unwrap();
    let last = text.lines().last().unwrap();
    let mut line: Value = serde_json::from_str(last).unwrap();
    let number = line["lmseq"].as_u64().unwrap();
    let sig = line["lmsig"].as_str().unwrap().to_owned();
    let (print, rest) = sig.rsplit_once(' ').unwrap();
    line["lmsig"] = format!("{print} {}A==", "A".repeat(rest.len() - 3)).into();
    line.as_object_mut().unwrap().remove("lmhash");
    let hash = sha256(&[DOMAIN, crate::canonical::text(&line).as_bytes()].concat());
    line["lmhash"] = hash.into();
    fs::write(&path, text.replace(last, &crate::canonical::text(&line))).unwrap();
    fs::remove_file(note_file(&other)).unwrap();
    let status = check(&other);
    assert_eq!(status.word(), "whole", "{status:?}");
    let refused = status.locked.unwrap().refused;
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].0, number);
    let (text, code) = verify(&args).unwrap();
    assert_eq!(code, 4, "{text}");
    assert!(text.contains(&format!("\nrefused: number {number}: ")));
}

#[test]
fn a_ledger_that_is_not_encrypted_says_nothing_of_keys() {
    let root = super::tests::made("sealed-plain");
    let status = check(&root);
    assert_eq!(
        (status.keys.clone(), status.locked.clone()),
        (Keys::default(), None)
    );
    let doc = status.json();
    assert!(doc.get("keys").is_none() && doc.get("locked").is_none());
    assert!(!root.join(Log::Sealed.name()).exists());
    assert_eq!(source::shut(&root), None);
    let note = fs::read_to_string(note_file(&root)).unwrap();
    assert!(!note.contains("keys"), "{note}");
}

/// The lines of the locked file with `change` made to the record `number`.
fn changed(root: &Path, number: u64, change: impl Fn(&mut Value)) {
    let path = root.join(Log::Sealed.name());
    let text = fs::read_to_string(&path).unwrap();
    let lines = text.lines().map(|line| {
        let mut read: Value = serde_json::from_str(line).unwrap();
        if read["lmseq"] == number {
            change(&mut read);
        }
        crate::canonical::text(&read) + "\n"
    });
    fs::write(&path, lines.collect::<String>()).unwrap();
}

#[test]
fn a_changed_a_swapped_and_a_cut_record_show() {
    let sealed = encrypted("changed");
    let root = &sealed.root;
    for run in ["r1", "r2", "r3", "r4"] {
        append(root, Log::Records, marked(run)).unwrap();
    }
    let lines = sealed_lines(root);
    let locked = lines.iter().filter(|l| l["lmbox"].is_string());
    let numbers: Vec<u64> = locked.filter_map(|l| l["lmseq"].as_u64()).collect();
    let (one, two, last) = (numbers[0], numbers[1], numbers[3]);
    let text = |n: u64| {
        let line = lines.iter().find(|l| l["lmseq"] == n).unwrap();
        line["lmbox"].as_str().unwrap().to_owned()
    };
    let whole = fs::read(root.join(Log::Sealed.name())).unwrap();
    let put_back = || fs::write(root.join(Log::Sealed.name()), &whole).unwrap();
    assert_eq!(check(root).word(), "whole");

    // One letter of a locked text.
    let other = match text(one).ends_with("A=") {
        true => "B=",
        false => "A=",
    };
    let mut wrong = text(one);
    wrong.replace_range(wrong.len() - 2.., other);
    changed(root, one, |line| line["lmbox"] = wrong.clone().into());
    let status = check(root);
    let fault = status.first().unwrap();
    assert_eq!(
        (status.word(), fault.kind.as_str(), fault.number),
        ("broken", "changed", Some(one))
    );
    put_back();

    // Two locked texts in each other's places: the chain shows it, and
    // neither opens there, since each is locked for its place.
    let (a, b) = (text(one), text(two));
    changed(root, one, |line| line["lmbox"] = b.clone().into());
    changed(root, two, |line| line["lmbox"] = a.clone().into());
    let status = check(root);
    assert_eq!(status.word(), "broken");
    assert_eq!(status.first().unwrap().number, Some(one));
    let read = read(root).unwrap();
    assert!(
        !read.contains("r1-") && !read.contains("r2-"),
        "they open nowhere else"
    );
    assert!(read.contains("r3-") && read.contains("r4-"));
    put_back();

    // Its time, which stands in the clear, is bound to it as well.
    changed(root, one, |line| line["ts"] = "2026-12-20T10:00:01Z".into());
    assert_eq!(check(root).word(), "broken");
    assert!(!read_again(root).contains("r1-"));
    put_back();

    // The end cut off.
    let cut = String::from_utf8(whole.clone()).unwrap();
    let cut: Vec<_> = cut.lines().collect();
    fs::write(
        root.join(Log::Sealed.name()),
        cut[..cut.len() - 1].join("\n") + "\n",
    )
    .unwrap();
    let status = check(root);
    let fault = status.first().unwrap();
    assert_eq!(
        (status.word(), fault.kind.as_str()),
        ("broken", "cut at the end")
    );
    assert_eq!(fault.number, Some(last));
    put_back();
    assert_eq!(check(root).word(), "whole");
    assert!(read_again(root).contains("r1-"));
}

/// [`read`] of a file that was written again within the same moment.
fn read_again(root: &Path) -> String {
    later(root);
    read(root).unwrap()
}

/// Give the locked file a later time: a test writes it again with the same
/// length sooner than a clock of files ticks.
fn later(root: &Path) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STEP: AtomicU64 = AtomicU64::new(1);
    let file = fs::File::options()
        .write(true)
        .open(root.join(Log::Sealed.name()));
    let step = Duration::from_secs(STEP.fetch_add(1, Ordering::Relaxed));
    let later = std::time::SystemTime::now() + step;
    file.unwrap().set_modified(later).unwrap();
}

/// A `keys` record for `set` as the holder of `secret` makes it for the
/// chain of `root`: whole in itself, signed with the key that it shows.
fn keys_by(root: &Path, secret: &SigningKey, set: &Set) -> Map<String, Value> {
    let key = crate::sign::Public::Ed25519(secret.verifying_key());
    keys_as(root, secret, set, &key.fingerprint())
}

/// [`keys_by`], which names `signer` as the key that signed it.
fn keys_as(root: &Path, secret: &SigningKey, set: &Set, signer: &str) -> Map<String, Value> {
    let key = crate::sign::Public::Ed25519(secret.verifying_key());
    let status = status(root);
    let (number, hash) = status.head.clone().unwrap();
    let mut event = map(json!({"event": KEYS, "set": set, "lmpub": key.line(),
        "signer": signer, "chain": status.id, "after": format!("{number}:{hash}"),
        "nonce": name(), "ts": crate::clock::stamp()}));
    let text = crate::identity::statement(&event);
    let made = secret.sign(&message(Purpose::Statement, &text));
    event.insert(
        "sig".into(),
        write(Method::Ed25519, &made.to_bytes()).into(),
    );
    event
}

fn stranger() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// A `keys` record for `set` that the administrator of `root` signs: for the
/// ledger `chain` when one is named, else for this one.
fn keys_of_admin(root: &Path, set: &Set, chain: Option<&str>) -> Map<String, Value> {
    let book = crate::identity::Book::load(root, false).unwrap();
    let ana = &book.all[book.admin().unwrap()];
    let mut event = map(json!({"event": KEYS, "set": set, "lmpub": ana.held.key.line()}));
    crate::identity::bind(root, &mut event, None).unwrap();
    event.remove(crate::host::ID);
    if let Some(chain) = chain {
        event.insert("chain".into(), chain.into());
    }
    let signed = crate::identity::sign_all(&*Fake::of(root), ana, vec![event]);
    signed.unwrap().remove(0)
}

/// Put a line behind the last record of `root` as somebody does who writes
/// the file themselves: a record of the chain with a hash that fits.
fn forge(root: &Path, mut line: Map<String, Value>) {
    let (number, hash) = status(root).head.unwrap();
    let place = [
        ("lmchain", json!(MARK)),
        ("lmseq", json!(number + 1)),
        ("lmprev", json!(hash)),
    ];
    for (key, value) in place {
        line.entry(key).or_insert(value);
    }
    let text = crate::canonical::text(&Value::Object(line.clone()));
    let hash = sha256(&[DOMAIN, text.as_bytes()].concat());
    line.insert("lmhash".into(), hash.into());
    let path = root.join(Log::Sealed.name());
    let all = fs::read_to_string(&path).unwrap();
    let line = crate::canonical::text(&Value::Object(line));
    fs::write(&path, all + &line + "\n").unwrap();
}

/// A set that names somebody else as the reader.
fn own_set(number: u64) -> (Set, Private) {
    let [reader, recovery] = [(); 2].map(|()| Private::new().unwrap());
    let (mut set, _) = Set::first(&[reader.public()], &recovery.public()).unwrap();
    set.number = number;
    (set, reader)
}

fn refused(root: &Path) -> Vec<String> {
    let refused = status(root).keys.refused;
    refused.into_iter().map(|(_, why)| why).collect()
}

#[test]
fn a_keys_record_that_the_administrator_did_not_sign_names_no_reader() {
    let sealed = encrypted("false-keys");
    let root = &sealed.root;
    append(root, Log::Records, marked("r1")).unwrap();
    // Somebody who can add a record names their own key as the next one.
    let (theirs, _) = own_set(2);
    append(root, Log::Records, keys_by(root, &stranger(), &theirs)).unwrap();
    assert_eq!(refused(root), ["the administrator did not sign it"]);
    assert_eq!(status(root).keys.last(), Some(&sealed.set));
    // It does not help them to say that the administrator signed it. The
    // chain itself locks such a record like any other; they write the file.
    let book = crate::identity::Book::load(root, false).unwrap();
    let ana = &book.all[book.admin().unwrap()];
    let forged = keys_as(root, &stranger(), &theirs, &ana.fingerprint);
    append(root, Log::Records, forged.clone()).unwrap();
    assert!(sealed_lines(root).last().unwrap()["lmbox"].is_string());
    assert_eq!(refused(root).len(), 1);
    forge(root, forged);
    let why = refused(root).pop().unwrap();
    assert_eq!(why, "another key signed it than the one that it shows");
    // What the administrator signed for another ledger is not for this one.
    let reader = Fake::of(root).reader().unwrap();
    let (next, _) = sealed
        .set
        .next(&sealed.key, &[reader], &sealed.recovery)
        .unwrap();
    let other = keys_of_admin(root, &next, Some("0123"));
    append(root, Log::Records, other).unwrap();
    let why = refused(root).pop().unwrap();
    assert_eq!(why, "it was made for another ledger");
    // Nor is an identity of the ledger that is not the administrator.
    let words = [
        "create",
        "orch",
        "--kind",
        "orchestrator",
        "--model",
        "none",
    ];
    crate::identity::tests::command(root, &words);
    let book = crate::identity::Book::load(root, false).unwrap();
    let orch = &book.all[book.named("orch").unwrap()];
    let mut event = map(json!({"event": KEYS, "set": theirs, "lmpub": orch.held.key.line()}));
    crate::identity::bind(root, &mut event, None).unwrap();
    event.remove(crate::host::ID);
    let signed = crate::identity::sign_all(&*Fake::of(root), orch, vec![event]).unwrap();
    append(root, Log::Records, signed[0].clone()).unwrap();
    let all = refused(root);
    assert_eq!(all.len(), 4);
    assert_eq!(all[3], "the administrator did not sign it");
    // Its key shows on the locked record that made it, and its name does not.
    let lines = sealed_lines(root);
    let made = lines.iter().find(|l| l["lmpub"] == orch.held.key.line());
    let made = made.unwrap().as_object().unwrap();
    assert!(made["lmbox"].is_string() && !made.contains_key("name"));
    assert!(!made.contains_key("key") && !made.contains_key("event"));
    // The writers go on with the key that counts, and its reader reads.
    append(root, Log::Records, marked("r2")).unwrap();
    let lines = sealed_lines(root);
    let last = lines.last().unwrap();
    assert_eq!(
        (&last["lmkey"], last["lmbox"].is_string()),
        (&json!(1), true)
    );
    assert!(read(root).unwrap().contains("r2-"));
    assert_eq!(holding(root), [""; 0]);
    let (text, code) = verify(&["--root".into(), root.to_path_buf().into()]).unwrap();
    assert_eq!(code, 4, "{text}");
    assert!(text.contains("refused: number") && text.contains("did not sign it"));

    // The administrator's own, written a second time, is not the next one.
    let lines = sealed_lines(root);
    let first = lines.iter().find(|l| l["event"] == KEYS).unwrap();
    let mut first = first.as_object().unwrap().clone();
    strip(&mut first);
    append(root, Log::Records, first.clone()).unwrap();
    let why = refused(root).pop().unwrap();
    assert_eq!(why, "it holds the records' key 1, and the next one is 2");
    // Nor is it with another number: that is not what was signed.
    let mut second = first.clone();
    second["set"]["number"] = 2.into();
    forge(root, second);
    assert_eq!(refused(root).len(), 6);
    assert_eq!(status(root).keys.sets.len(), 1);
    // One with more than the keys in it is a record like any other: locked.
    let mut more = first;
    more.insert("note".into(), WORDS[1].into());
    append(root, Log::Records, more).unwrap();
    assert!(sealed_lines(root).last().unwrap()["lmbox"].is_string());
    assert_eq!((refused(root).len(), holding(root)), (6, vec![]));

    // The next one that the administrator signs counts, and locks from then.
    let keys = Fake::of(root);
    let reader = keys.reader().unwrap();
    let (two, _) = sealed
        .set
        .next(&sealed.key, &[reader], &sealed.recovery)
        .unwrap();
    crate::identity::name_readers(root, &*keys, &two).unwrap();
    append(root, Log::Records, marked("r3")).unwrap();
    assert_eq!(sealed_lines(root).last().unwrap()["lmkey"], 2);
    let read = read(root).unwrap();
    assert!(["r1-", "r2-", "r3-"].iter().all(|run| read.contains(run)));
    // What was refused before is refused by who reads it all anew, too.
    let _ = fs::remove_file(note_file(root));
    let status = check(root);
    assert_eq!((status.keys.sets.len(), status.keys.refused.len()), (2, 6));
    assert_eq!(status.word(), "whole", "{status:?}");
}

#[test]
fn nobody_names_the_first_key_of_a_ledger_but_its_administrator() {
    // Before anybody is the administrator.
    let root = super::tests::made("sealed-nobody");
    let (theirs, _) = own_set(1);
    append(&root, Log::Records, keys_by(&root, &stranger(), &theirs)).unwrap();
    assert_eq!(
        refused(&root),
        ["nobody was the administrator when it was written"]
    );
    // And beside one. The ledger stays as it was: not encrypted.
    crate::identity::tests::command(&root, &["create", "Ana", "--kind", "person"]);
    append(&root, Log::Records, keys_by(&root, &stranger(), &theirs)).unwrap();
    let why = refused(&root).pop().unwrap();
    assert_eq!(why, "the administrator did not sign it");
    for other in ["another ledger", "the wrong number"] {
        let (mut set, _) = own_set(1);
        let mut event = keys_by(&root, &stranger(), &set);
        if other == "the wrong number" {
            set.number = 3;
            event = keys_by(&root, &stranger(), &set);
        } else {
            event.insert("chain".into(), "0123".into());
        }
        append(&root, Log::Records, event).unwrap();
    }
    assert_eq!(refused(&root).len(), 4);
    let status = status(&root);
    assert!(status.keys.sets.is_empty());
    super::tests::add(&root, "r9");
    assert!(!root.join(Log::Sealed.name()).exists());
    let text = fs::read_to_string(root.join(Log::Records.name())).unwrap();
    assert!(text.lines().last().unwrap().contains("\"run_id\":\"r9\""));
    // What the administrator signs counts in its place in the chain only:
    // while the chain can't be asked it is not written, as anybody could put
    // a line that stands outside into the chain later.
    let own = keys_of_admin(&root, &theirs, None);
    let before = fs::read(root.join(Log::Records.name())).unwrap();
    let held = lock::take(&root, Duration::ZERO).unwrap();
    let why = append_within(&root, Log::Records, own, Duration::ZERO, None);
    let why = why.unwrap_err().to_string();
    drop(held);
    assert!(
        why.starts_with("the record that names a records' key was not written: "),
        "{why}"
    );
    assert_eq!(fs::read(root.join(Log::Records.name())).unwrap(), before);
    // Who has no key of the administrator can't name one either.
    let keys = Fake::of(&root);
    keys.shut();
    let book = crate::identity::Book::load(&root, false).unwrap();
    let ana = book.all[book.admin().unwrap()].held.clone();
    keys.withdraw(&ana).unwrap();
    let why = crate::identity::name_readers(&root, &*keys, &theirs).unwrap_err();
    assert!(why.starts_with("only the administrator names"), "{why}");
}

#[test]
fn a_record_that_cannot_be_locked_is_not_written() {
    let sealed = encrypted("unlocked");
    let root = &sealed.root;
    append(root, Log::Records, marked("r1")).unwrap();
    let before = fs::read(root.join(Log::Sealed.name())).unwrap();
    let plain = fs::read(root.join(Log::Records.name())).unwrap();
    // Nothing says which key locks, and the chain can't be asked.
    fs::remove_file(note_file(root)).unwrap();
    let held = lock::take(root, Duration::ZERO).unwrap();
    let why = append_within(root, Log::Records, marked("r2"), Duration::ZERO, None);
    let why = why.unwrap_err().to_string();
    assert!(
        why.starts_with("the ledger is encrypted and nothing here says"),
        "{why}"
    );
    drop(held);
    assert_eq!(fs::read(root.join(Log::Sealed.name())).unwrap(), before);
    assert_eq!(fs::read(root.join(Log::Records.name())).unwrap(), plain);
    assert_eq!(holding(root), [""; 0]);
    // The chain says it again, and the next record is locked.
    append(root, Log::Records, marked("r3")).unwrap();
    assert!(sealed_lines(root).last().unwrap()["lmbox"].is_string());
    assert_eq!(holding(root), [""; 0]);
    // The note of an Aeon that knows no keys costs a reading, not the record.
    let note = fs::read_to_string(note_file(root)).unwrap();
    let mut note: Value = serde_json::from_str(&note).unwrap();
    assert!(note.as_object_mut().unwrap().remove("keys").is_some());
    fs::write(note_file(root), crate::canonical::text(&note) + "\n").unwrap();
    append(root, Log::Records, marked("r4")).unwrap();
    assert!(sealed_lines(root).last().unwrap()["lmbox"].is_string());
    assert_eq!(holding(root), [""; 0]);

    // A ledger with locked records whose keys do not count takes no record
    // in the clear.
    let root = super::tests::made("sealed-keyless");
    fs::create_dir_all(root.join("sealed")).unwrap();
    fs::write(root.join(Log::Sealed.name()), "").unwrap();
    let why = append(&root, Log::Records, marked("r1"))
        .unwrap_err()
        .to_string();
    assert!(
        why.starts_with("the ledger is encrypted and nothing here says"),
        "{why}"
    );
    assert_eq!(holding(&root), [""; 0]);
}

/// A `keys` record that is not as it was written names no key, though the
/// signature in it still fits: its place is no part of what was signed.
#[test]
fn a_keys_record_that_was_changed_names_no_key() {
    let sealed = encrypted("keys-changed");
    let root = &sealed.root;
    append(root, Log::Records, marked("r1")).unwrap();
    let path = root.join(Log::Sealed.name());
    let text = fs::read_to_string(&path).unwrap();
    let line = text.lines().find(|l| l.contains("\"event\":\"keys\""));
    let line = line.unwrap();
    let mut keys: Value = serde_json::from_str(line).unwrap();
    let prev = keys["lmprev"].as_str().unwrap();
    let other = match prev.ends_with('0') {
        true => "1",
        false => "0",
    };
    keys["lmprev"] = format!("{}{other}", &prev[..prev.len() - 1]).into();
    fs::write(&path, text.replace(line, &crate::canonical::text(&keys))).unwrap();
    let _ = fs::remove_file(note_file(root));
    later(root);
    let status = check(root);
    assert_eq!(status.word(), "broken");
    assert!(status.keys.sets.is_empty());
    assert_eq!(status.keys.refused[0].1, "it is not as it was written");
    // What is locked is not taken for nothing while no key counts.
    let why = read(root).unwrap_err();
    assert!(why.starts_with("the ledger is locked: "), "{why}");
    assert!(why.contains("names no records' key that counts"), "{why}");
}

/// A line that says it is locked with a key that the ledger does not name is
/// no record, and keeps nobody from the others.
#[test]
fn a_line_for_a_key_that_nobody_named_is_no_record() {
    let sealed = encrypted("unnamed-key");
    let root = &sealed.root;
    append(root, Log::Records, marked("r1")).unwrap();
    // Whole in the chain and locked as it should be, with a key of their own.
    let (nine, _) = own_set(9);
    let (number, hash) = status(root).head.unwrap();
    let mut event = marked("r9");
    event.insert("lmchain".into(), MARK.into());
    event.insert("lmseq".into(), (number + 1).into());
    event.insert("lmprev".into(), hash.into());
    forge(root, sealed::lock(&nine, Log::Records, event).unwrap());
    let read = read(root).unwrap();
    assert!(read.contains("r1-") && !read.contains("r9-"));
    let status = check(root);
    assert_eq!((status.word(), status.keys.sets.len()), ("whole", 1));
    append(root, Log::Records, marked("r2")).unwrap();
    assert_eq!(sealed_lines(root).last().unwrap()["lmkey"], 1);
}

/// From the record that names the first key on nothing is written in the
/// clear, also when the chain can't be asked and no writer left a note.
#[test]
fn the_first_key_closes_the_ledger_at_once() {
    let sealed = encrypted("at-once");
    let root = &sealed.root;
    let lines = sealed_lines(root);
    assert_eq!(lines.iter().filter(|l| l["event"] == KEYS).count(), 1);
    let plain = fs::read_to_string(root.join(Log::Records.name())).unwrap();
    assert!(!plain.contains("\"event\":\"keys\""));
    fs::remove_file(note_file(root)).unwrap();
    let held = lock::take(root, Duration::ZERO).unwrap();
    let why = append_within(root, Log::Records, marked("r1"), Duration::ZERO, None);
    let why = why.unwrap_err().to_string();
    assert!(
        why.starts_with("the ledger is encrypted and nothing here says"),
        "{why}"
    );
    drop(held);
    assert_eq!(holding(root), [""; 0]);
    // A time in the clear tells the second, also that of the key's record.
    append(root, Log::Records, marked("r2")).unwrap();
    for line in sealed_lines(root) {
        let ts = line["ts"].as_str().unwrap();
        assert_eq!(ts.len(), "2026-12-20T10:00:00Z".len(), "{ts}");
    }
}

/// Writers do not go back to a key that a newer one replaced when the record
/// that named the newer one is cut off: who was a reader would read on.
#[test]
fn a_key_that_was_replaced_locks_nothing_after_a_cut() {
    let sealed = encrypted("rollback");
    let root = &sealed.root;
    append(root, Log::Records, marked("r1")).unwrap();
    let before = fs::read_to_string(root.join(Log::Sealed.name())).unwrap();
    let keys = Fake::of(root);
    let reader = keys.reader().unwrap();
    let next = |name: &str| {
        let other = Private::new().unwrap().public();
        let readers = [reader, other];
        let made = sealed.set.next(&sealed.key, &readers, &sealed.recovery);
        made.unwrap_or_else(|why| panic!("{name}: {why}")).0
    };
    crate::identity::name_readers(root, &*keys, &next("two")).unwrap();
    append(root, Log::Records, marked("r2")).unwrap();
    fs::write(root.join(Log::Sealed.name()), &before).unwrap();
    // The record is kept, outside the chain, locked with the key in use.
    append(root, Log::Records, marked("r3")).unwrap();
    let lines = sealed_lines(root);
    let after = &lines[before.lines().count()..];
    assert_eq!(after.len(), 1, "{}", lines.len());
    assert_eq!(
        (&after[0]["lmkey"], &after[0]["lmseq"]),
        (&json!(2), &Value::Null)
    );
    assert_eq!(holding(root), [""; 0]);
    // The administrator names a key anew, and the chain goes on with it.
    let again = next("again");
    crate::identity::name_readers(root, &*keys, &again).unwrap();
    append(root, Log::Records, marked("r4")).unwrap();
    let last = sealed_lines(root).pop().unwrap();
    assert!(last["lmkey"] == 2 && last["lmseq"].is_u64(), "{last}");
    assert_eq!(status(root).keys.last(), Some(&again));
    assert!(read_again(root).contains("r4-"));
}

/// A record that names the first key is not refused because the records
/// before it can't be read just then: it is judged when they can.
#[test]
fn a_key_is_not_refused_while_the_records_cannot_be_read() {
    let root = super::tests::made("sealed-unread");
    crate::identity::tests::command(&root, &["create", "Ana", "--kind", "person"]);
    let recovery = Private::new().unwrap().public();
    let reader = Fake::of(&root).reader().unwrap();
    let (set, _) = Set::first(&[reader], &recovery).unwrap();
    let event = keys_of_admin(&root, &set, None);
    let pack = root.join("records/archive/2026-10.jsonl.gz");
    let damage = || {
        fs::create_dir_all(pack.parent().unwrap()).unwrap();
        fs::write(&pack, "damaged").unwrap();
    };
    // Nor is it written while nobody can say whether it counts: where it is
    // written tells the others whether the ledger is encrypted.
    damage();
    let plain = fs::read(root.join(Log::Records.name())).unwrap();
    let why = append(&root, Log::Records, event.clone()).unwrap_err();
    let why = why.to_string();
    assert!(
        why.starts_with("the record that names a records' key was not written: "),
        "{why}"
    );
    assert_eq!(fs::read(root.join(Log::Records.name())).unwrap(), plain);
    assert!(!root.join(Log::Sealed.name()).exists());
    fs::remove_file(&pack).unwrap();
    append(&root, Log::Records, event).unwrap();
    assert_eq!(status(&root).keys.last(), Some(&set));
    append(&root, Log::Records, marked("r1")).unwrap();
    let events = source::log_text(&root, Log::Events).unwrap();

    // What was read before is not given either while the keys can't be told.
    damage();
    fs::remove_file(note_file(&root)).unwrap();
    let found = check(&root);
    assert!(
        found.keys.none() && found.keys.refused.is_empty(),
        "{:?}",
        found.keys
    );
    let unread = |why: &String| why.starts_with("the records' key that number ");
    assert!(found.unread.iter().any(unread), "{:?}", found.unread);
    // Who reads is told so, and does not take the ledger for an empty one.
    assert!(sets(&root).is_err());
    let why = source::log_text(&root, Log::Events).unwrap_err().0;
    assert!(why.starts_with("the ledger is locked: "), "{why}");
    // Nor does a writer take it for one that is not encrypted.
    let why = append(&root, Log::Records, marked("r2")).unwrap_err();
    let why = why.to_string();
    assert!(why.starts_with("the ledger is encrypted and"), "{why}");
    assert_eq!(holding(&root), [""; 0]);
    fs::remove_file(&pack).unwrap();
    assert_eq!(check(&root).keys.last(), Some(&set));
    assert_eq!(source::log_text(&root, Log::Events).unwrap(), events);
}

/// What a locked text says of its own place, hash or signature is not taken:
/// the line says those.
#[test]
fn a_locked_text_says_nothing_of_its_place() {
    let sealed = encrypted("inner");
    let mut event = marked("r1");
    for (key, value) in [("lmchain", MARK), ("lmprev", ZERO), ("lmhash", ZERO)] {
        event.insert(key.into(), value.into());
    }
    event.insert("lmseq".into(), 7.into());
    event.insert("lmsig".into(), "SHA256:none ed25519 none".into());
    let line = sealed::lock(&sealed.set, Log::Tuning, event).unwrap();
    let line = crate::canonical::text(&Value::Object(line));
    let sets = std::slice::from_ref(&sealed.set);
    let ring = Ring::own(sets, &*Fake::of(&sealed.root)).unwrap();
    let (log, record) = Outer::read(&line).unwrap().open(&ring).unwrap();
    let record: Value = serde_json::from_str(&record).unwrap();
    assert_eq!(log, Log::Tuning);
    assert_eq!(
        (&record["lmseq"], &record["lmchain"]),
        (&json!(7), &json!(MARK))
    );
    assert!(record["lmsig"].is_null() && record["lmhash"].is_null());
    assert!(record["lmlog"].is_null() && record["run_id"].is_string());
    // Of a record that names a signing key the key shows on the line, as a
    // key is written: nothing else that stands in its place does.
    let key = crate::sign::Public::Ed25519(stranger().verifying_key());
    let shown = |key: &str| {
        let event = json!({"event": crate::identity::IDENTITY, "key": key});
        let line = sealed::lock(&sealed.set, Log::Records, map(event)).unwrap();
        line.get("lmpub").cloned()
    };
    assert_eq!(shown(&key.line()), Some(key.line().into()));
    assert_eq!(shown(WORDS[0]), None);
    let more = shown(&format!("{} {}", key.line(), WORDS[1]));
    assert!(more.is_none_or(|shown| shown == key.line().as_str()));
}

/// The locked file is one of the ledger's: it begins one, and a record in it
/// is a change of the records and of the event log.
#[test]
fn the_locked_file_is_one_of_the_ledgers_files() {
    let sealed = encrypted("door");
    let root = &sealed.root;
    append(root, Log::Records, marked("r1")).unwrap();
    let before = (source::stamp(root), source::events_stamp(root));
    append(root, Log::Events, marked_event("e1")).unwrap();
    assert_ne!(before.0, source::stamp(root));
    assert_ne!(before.1, source::events_stamp(root));
    let only = crate::scratch::test_dir("sealed-door-only");
    assert!(!source::begun(&only));
    fs::create_dir_all(only.join("sealed")).unwrap();
    fs::copy(root.join(Log::Sealed.name()), only.join(Log::Sealed.name())).unwrap();
    assert!(source::begun(&only));
}

/// A file that was made and has no line yet is not one that somebody wrote
/// to: the record after the chain's own one stands in the chain.
#[test]
fn a_file_without_a_line_puts_no_record_outside() {
    let root = super::tests::made("sealed-empty");
    // A line waits to be sealed, and the next record is the first of its file.
    let held = lock::take(&root, Duration::ZERO).unwrap();
    append_within(&root, Log::Records, marked("r1"), Duration::ZERO, None).unwrap();
    drop(held);
    for run in ["r2", "r3"] {
        append(&root, Log::Prompt, marked(run)).unwrap();
    }
    let text = fs::read_to_string(root.join(Log::Prompt.name())).unwrap();
    let chained = text.lines().filter(|l| l.contains("\"lmseq\"")).count();
    assert_eq!((chained, text.lines().count()), (2, 2));
    // And the note for the next writer is written.
    let note = fs::read_to_string(note_file(&root)).unwrap();
    assert!(note.contains(Log::Prompt.name()));
    assert!(check(&root).faults.is_empty());
}

/// A key that was handed over opens the ledger, and nothing before it does.
#[test]
fn a_ledger_opens_with_a_key_that_was_handed_over() {
    let root = crate::scratch::test_dir("sealed-handed");
    crate::identity::tests::command(&root, &["create", "Ana", "--kind", "person"]);
    let [reader, recovery] = [(); 2].map(|()| Private::new().unwrap());
    let (set, key) = Set::first(&[reader.public()], &recovery.public()).unwrap();
    crate::identity::name_readers(&root, &*Fake::of(&root), &set).unwrap();
    append(&root, Log::Records, marked("r1")).unwrap();
    let why = read(&root).unwrap_err();
    assert!(why.starts_with("the ledger is locked: "), "{why}");
    assert!(source::shut(&root).is_some());
    // Somebody else's key opens nothing.
    let sets = sets(&root).unwrap();
    assert!(Ring::injected(&sets, Private::new().unwrap()).is_err());
    source::unlocked(&root, Ring::injected(&sets, reader).unwrap());
    assert!(read(&root).unwrap().contains("r1-"));
    assert_eq!(source::shut(&root), None);
    // The next key names another reader: what it locks is locked for this
    // one, and is not taken for nothing.
    let other = Private::new().unwrap().public();
    let (two, _) = set.next(&key, &[other], &recovery.public()).unwrap();
    crate::identity::name_readers(&root, &*Fake::of(&root), &two).unwrap();
    append(&root, Log::Records, marked("r2")).unwrap();
    let why = read(&root).unwrap_err();
    assert!(why.starts_with("the ledger is locked: "), "{why}");
}

/// Writing a record to an encrypted ledger takes less than 5 ms. Measured
/// as it is built for its users: without that, the key step alone takes
/// longer.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "a measure of the optimized build: cargo test --release"
)]
fn a_locked_record_is_written_in_a_few_milliseconds() {
    let median = |root: &Path| {
        let mut took: Vec<_> = (0..200)
            .map(|i| {
                let record = marked(&format!("r{i}"));
                let start = Instant::now();
                append(root, Log::Records, record).unwrap();
                start.elapsed()
            })
            .collect();
        took.sort();
        took[took.len() / 2]
    };
    let sealed = encrypted("speed");
    let locked = median(&sealed.root);
    let plain = median(&super::tests::made("sealed-speed-plain"));
    eprintln!("a record: {locked:?} locked, {plain:?} in the clear (medians of 200)");
    assert!(
        locked < Duration::from_millis(5),
        "{locked:?}, in the clear {plain:?}"
    );
    let lines = sealed_lines(&sealed.root);
    let locked = lines.iter().filter(|l| l["lmbox"].is_string()).count();
    assert_eq!(locked, 200);
    assert_eq!(holding(&sealed.root), [""; 0]);
}
