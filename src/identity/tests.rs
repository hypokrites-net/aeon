// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::WRONG_WORDS;
use crate::chain::Log;
use crate::run::control::testing::{Sign, pretend};
use crate::sign::fake::Fake;
use crate::sign::{Keys, Method, message, write};
use crate::strike::{STRIKE, Strikes, UNDO};
use ed25519_dalek::{Signer, SigningKey};
use std::fs;
use std::sync::Arc;

mod keyring;
mod online;
pub(crate) mod who;

/// The network for a command that may not ask it.
struct Nobody;

impl fetch::Net for Nobody {
    fn tell(&self, text: &str) {
        panic!("nobody is to be asked: {text}");
    }

    fn get(&self, url: &str) -> Result<Option<Vec<u8>>, String> {
        panic!("nobody is to be asked: {url}");
    }
}

/// Run `aeon identity WORDS` for a ledger of these tests.
pub(crate) fn command(root: &Path, words: &[&str]) {
    let words: Vec<_> = words.iter().map(|w| (*w).to_owned()).collect();
    cli::answer(root, &*Fake::of(root), &Nobody, &words, false).unwrap();
}

/// A state dir with the keys of one account.
struct State {
    root: crate::scratch::Scratch,
    keys: Arc<Fake>,
}

impl State {
    fn new(name: &str) -> Self {
        let root = crate::scratch::test_dir(&format!("identity-{name}"));
        let keys = Fake::of(&root);
        Self { root, keys }
    }

    /// One where Ana is the administrator and `orch`, a model of its own,
    /// works for her.
    fn begun(name: &str) -> Self {
        let state = Self::new(name);
        state.say("create Ana --kind person").unwrap();
        state
            .say("create orch --kind orchestrator --model big-1")
            .unwrap();
        state.keys.questions();
        state
    }

    /// A new key that nobody vouched for, and what it says about itself.
    fn made(&self, who: &str, asks: bool, first: Map<String, Value>) -> Map<String, Value> {
        let new = crate::sign::keys::New {
            who,
            asks,
            passphrase: false,
            keep: None,
        };
        self.keys.make(&new, first).unwrap().first
    }

    fn say(&self, words: &str) -> Result<String, String> {
        let words: Vec<_> = words
            .split_whitespace()
            .map(|w| w.replace('~', " "))
            .collect();
        cli::run(&self.root, &*self.keys, &words, false)
    }

    /// A run of `agent`, which `orchestrator` created when it is named.
    fn run(&self, id: &str, agent: &str, orchestrator: Option<&str>) {
        if let Some(name) = orchestrator {
            self.task(id, agent, name, None).unwrap();
        }
        for e in [
            json!({"event": "start", "run_id": id, "agent": agent, "model": format!("{agent}-m"), "ts": "2026-12-20T10:00:00Z"}),
            json!({"event": "end", "run_id": id, "exit": 1, "cause": "failed", "ts": "2026-12-20T11:00:00Z"}),
        ] {
            self.record(e);
        }
    }

    fn task(&self, id: &str, agent: &str, by: &str, person: Option<&str>) -> Result<(), String> {
        let fields =
            json!({"run_id": id, "agent": agent, "model": format!("{agent}-m"), "for": person});
        created(&self.root, &*self.keys, by, fields)
    }

    fn record(&self, event: Value) {
        let Value::Object(map) = event else { panic!() };
        crate::store::record::append(&self.root, map).unwrap();
    }

    fn book(&self) -> Book {
        Book::load(&self.root, true).unwrap()
    }

    /// A statement signed by `who`, the same as the commands make it.
    fn signed(&self, who: &str, event: Value) -> Map<String, Value> {
        let Value::Object(mut event) = event else {
            panic!()
        };
        let machine = machine(&self.root, &*self.keys).unwrap();
        bind(&self.root, &mut event, Some(&machine)).unwrap();
        let book = self.book();
        let at = book.named(who).unwrap();
        sign_all(&*self.keys, &book.all[at], vec![event])
            .unwrap()
            .remove(0)
    }

    /// Write it and say whether it counts.
    fn write(&self, event: Map<String, Value>) -> Result<(), String> {
        let nonce = event["nonce"].as_str().unwrap().to_owned();
        let machine = machine(&self.root, &*self.keys).ok();
        crate::store::record::append_signed(&self.root, event, machine.as_ref()).unwrap();
        self.book().taken(&nonce)
    }

    fn decide(&self, who: &str, kind: &str, run: &str) -> Result<(), String> {
        self.write(self.signed(who, json!({"event": kind, "run_id": run, "reason": "r"})))
    }

    fn left(&self, run: &str) -> Option<String> {
        let strikes = Strikes::load(&self.root).unwrap();
        strikes.get(run).map(|s| s.decided_by.clone())
    }

    fn lines(&self) -> Vec<String> {
        let text = fs::read_to_string(self.root.join(Log::Records.name())).unwrap();
        text.lines().map(str::to_owned).collect()
    }

    /// Write the records anew, as somebody who can compute hashes would.
    fn forge(&self, events: Vec<Value>) {
        for witness in [
            self.root.join("chain.json"),
            crate::store::ledger_db(&self.root),
        ] {
            let _ = fs::remove_file(witness);
        }
        let (mut prev, mut text) = (crate::chain::ZERO.to_owned(), String::new());
        for (i, mut e) in events.into_iter().enumerate() {
            e["lmseq"] = (i + 1).into();
            e["lmprev"] = prev.into();
            e.as_object_mut().unwrap().remove("lmhash");
            let line = crate::canonical::text(&e);
            prev = crate::chain::sha256(format!("aeon-ledger/1\n{line}").as_bytes());
            e["lmhash"] = prev.clone().into();
            text += &(crate::canonical::text(&e) + "\n");
        }
        fs::write(self.root.join(Log::Records.name()), text).unwrap();
        assert!(!crate::chain::status(&self.root).broken());
    }

    fn events(&self) -> Vec<Value> {
        let lines = self.lines();
        lines
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// The table of who may do what, line by line.
#[test]
fn only_who_may_decide_decides() {
    let s = State::begun("table");
    s.say("create Ben --kind person").unwrap();
    s.say("create other --kind orchestrator --model big-2")
        .unwrap();
    s.run("r", "small", Some("orch"));
    s.run("own", "big-1", Some("orch"));
    s.run("nobody", "small", None);
    s.task("bens", "small", "orch", Some("Ben")).unwrap();

    // The worker has no identity; whoever signs with a key of its own is
    // nobody here.
    let stranger = SigningKey::from_bytes(&[3; 32]);
    let mut e = s.signed(
        "orch",
        json!({"event": STRIKE, "run_id": "r", "reason": "x"}),
    );
    let key = Public::Ed25519(stranger.verifying_key());
    e.insert("signer".into(), key.fingerprint().into());
    let text = message(Purpose::Statement, &statement(&e));
    let sig = write(Method::Ed25519, &stranger.sign(&text).to_bytes());
    e.insert("sig".into(), sig.into());
    assert_eq!(
        s.write(e).unwrap_err(),
        "nobody here has the key it is signed with"
    );

    for (who, run, why) in [
        // The orchestrator decides on its own runs only, and not on its work.
        ("orch", "r", None),
        ("orch", "own", Some("orch did the work itself")),
        ("orch", "nobody", Some("orch did not create the task")),
        ("other", "r", Some("other did not create the task")),
        // The person it is for decides always, on a run of nobody the one
        // who set this up.
        ("Ana", "r", None),
        ("Ana", "own", None),
        ("Ana", "nobody", None),
        ("Ben", "bens", None),
        // Another person flags, the administrator too.
        (
            "Ben",
            "r",
            Some("the run is for Ana: flag it, or dispute what was decided"),
        ),
        (
            "Ana",
            "bens",
            Some("the run is for Ben: flag it, or dispute what was decided"),
        ),
        (
            "machine",
            "r",
            Some("a machine says what happened, and decides nothing"),
        ),
    ] {
        assert_eq!(
            s.decide(who, STRIKE, run).err().as_deref(),
            why,
            "{who} on {run}"
        );
    }
    assert_eq!(s.left("r").unwrap(), "Ana (administrator)");
    assert_eq!(s.left("own").unwrap(), "Ana (administrator)");
    assert_eq!(s.left("bens").unwrap(), "Ben (person)");
    // What the person decided, their orchestrator does not change.
    assert_eq!(
        s.decide("orch", UNDO, "r").unwrap_err(),
        "Ana (administrator) decided it"
    );
    s.decide("Ana", UNDO, "r").unwrap();
    assert_eq!(s.left("r"), None);

    // Only a dispute brings the administrator in, and that is the last word.
    let settle = |who: &str, kind: &str| {
        let e = json!({"event": kind, "run_id": "bens", "reason": "seen", "settles": true});
        s.write(s.signed(who, e))
    };
    assert_eq!(
        settle("Ana", UNDO).unwrap_err(),
        "there is no open dispute about it"
    );
    s.record(json!({"event": DISPUTE, "run_id": "bens", "by": "small", "reason": "it worked"}));
    assert_eq!(s.book().disputes["bens"]["reason"], "it worked");
    for who in ["Ben", "orch"] {
        assert_eq!(
            settle(who, UNDO).unwrap_err(),
            "only the administrator settles a dispute"
        );
    }
    settle("Ana", UNDO).unwrap();
    assert!(s.book().disputes.is_empty() && s.left("bens").is_none());
    assert_eq!(
        s.decide("Ben", STRIKE, "bens").unwrap_err(),
        "Ana (administrator) settled it"
    );
    // Every refused one is still there, with the reason.
    assert_eq!(s.book().refused.len(), 12);
    assert!(!crate::chain::status(&s.root).broken());
}

#[test]
fn the_authorized_run_is_the_run_that_changes() {
    let s = State::begun("target");
    s.run("a", "small", Some("orch"));
    s.run("b", "small", None);
    let e = json!({"event": STRIKE, "run_id":"b", "replaces":"a", "reason":"setup"});
    assert!(s.write(s.signed("orch", e)).is_err());
    assert_eq!(s.left("b"), None);
}

#[test]
fn a_correction_that_restores_a_run_also_needs_a_signature() {
    let s = State::begun("restore");
    s.record(json!({"event":"end", "run_id":"r", "cause":"permission"}));
    assert!(s.left("r").is_some());
    s.record(json!({"event":"correct", "replaces":"r", "failure_kind":"model"}));
    assert!(s.left("r").is_some());
    assert_eq!(s.book().refused.last().unwrap().why, "it is not signed");
}

#[test]
fn a_rotation_does_not_erase_the_creators_model() {
    let s = State::begun("model-change");
    s.run("own", "big-1", Some("orch"));
    s.say("rotate orch --model other").unwrap();
    assert_eq!(
        s.decide("orch", STRIKE, "own").unwrap_err(),
        "orch did the work itself"
    );
}

#[test]
fn a_result_also_identifies_the_worker() {
    let s = State::begun("result-model");
    s.task("r", "other", "orch", None).unwrap();
    let result = json!({"type":crate::protocol::a2a::STATUS_TYPE,"lmrun":"r",
        "lmmodel":"vendor/big-1","data":{"status":{"state":"TASK_STATE_COMPLETED"}}});
    crate::chain::append_value(&s.root, Log::Events, &result).unwrap();
    assert!(s.decide("orch", STRIKE, "r").is_err());
    assert_eq!(s.left("r"), None);
}

#[test]
fn a_persons_key_is_not_a_machine_key() {
    let s = State::begun("machine-role");
    s.say("require on").unwrap();
    s.task("r", "small", "orch", None).unwrap();
    let book = s.book();
    let person = &book.all[book.admin().unwrap()];
    let end = json!({"event":"end","run_id":"r","exit":0});
    crate::chain::append_signed(
        &s.root,
        Log::Records,
        end.as_object().unwrap().clone(),
        &|text| {
            let item = crate::sign::keys::Item {
                purpose: Purpose::Record,
                text: text.into(),
            };
            let sig = s.keys.sign(&person.held, &[item], None)?.remove(0);
            Ok(format!("{} {sig}", person.fingerprint))
        },
    )
    .unwrap();
    assert!(s.left("r").is_some());
}

#[test]
fn verify_checks_recorded_end_signatures_too() {
    let s = State::begun("end-check");
    let end = json!({"event":"end","run_id":"r","exit":0});
    crate::chain::append_signed(
        &s.root,
        Log::Records,
        end.as_object().unwrap().clone(),
        &|_| Ok("damaged".into()),
    )
    .unwrap();
    let args = ["--root".into(), s.root.as_os_str().to_owned()];
    let (report, code) = crate::chain::verify(&args).unwrap();
    assert_eq!(code, 4, "{report}");
    assert!(report.contains("result on r"), "{report}");
}

#[test]
fn a_replaced_recovery_key_stays_reserved() {
    let s = State::begun("old-recovery");
    s.say("recovery --file first").unwrap();
    let book = s.book();
    let old = book.recovery(book.admin().unwrap()).unwrap().key().line();
    s.say("recovery --file second").unwrap();
    let e = json!({"event":IDENTITY, "op":"add", "name":"New", "kind":"person", "key":old});
    assert!(s.write(s.signed("Ana", e)).is_err());
}

#[test]
fn the_name_on_a_decision_agrees_with_the_signer() {
    let s = State::begun("attribution");
    s.run("r", "small", Some("orch"));
    let e = json!({"event": STRIKE,"run_id":"r","by":"Ana","reason":"setup"});
    assert!(s.write(s.signed("orch", e)).is_err());
    assert_eq!(s.left("r"), None);
}

#[test]
fn only_sealed_history_in_other_files_predates_the_first_person() {
    let s = State::new("legacy-files");
    let dir = crate::store::ledger_dir(&s.root);
    fs::create_dir_all(&dir).unwrap();
    let row = |run| format!("{}\n", json!({"event":STRIKE,"run_id":run,"by":"script"}));
    fs::write(dir.join("old.jsonl"), row("old")).unwrap();
    // The chain begins, and an older Aeon goes on beside it.
    s.record(json!({"event":"end","run_id":"first","exit":0}));
    fs::write(dir.join("beside.jsonl"), row("one") + &row("two")).unwrap();
    s.say("create Ana --kind person").unwrap();
    fs::write(dir.join("later.jsonl"), row("later")).unwrap();
    for run in ["old", "one", "two"] {
        assert_eq!(s.left(run).as_deref(), Some("script (unsigned)"), "{run}");
    }
    assert_eq!(s.left("later"), None);
}

#[test]
fn a_task_on_a_parallel_fork_did_not_precede_the_run() {
    let s = State::begun("fork");
    let other = State::new("parallel");
    let records = Log::Records.name();
    fs::create_dir_all(crate::store::ledger_dir(&other.root)).unwrap();
    fs::copy(s.root.join(records), other.root.join(records)).unwrap();
    let start = json!({"type":"start","lmrun":"r","lmagent":"small"});
    crate::chain::append_value(&other.root, Log::Events, &start).unwrap();
    s.task("r", "small", "orch", None).unwrap();
    let log = Log::Events.name();
    fs::copy(other.root.join(log), s.root.join(log)).unwrap();
    s.record(json!({"event":"end","run_id":"r","exit":0}));
    let status = crate::chain::status(&s.root);
    assert!(!status.broken() && status.forks[0].joined.is_some());
    assert!(s.book().origin("r").is_none());
    assert!(s.decide("orch", STRIKE, "r").is_err());
}

#[test]
fn a_statement_without_a_machine_cannot_be_relocated() {
    let s = State::begun("no-position");
    let book = s.book();
    let mut e = Map::new();
    e.insert("event".into(), STRIKE.into());
    e.insert("run_id".into(), "r".into());
    e.insert("reason".into(), "checked".into());
    bind(&s.root, &mut e, None).unwrap();
    let signed = sign_all(&*s.keys, &book.all[book.admin().unwrap()], vec![e])
        .unwrap()
        .remove(0);
    s.record(json!({"event":"start","run_id":"r","agent":"small"}));
    s.record(Value::Object(signed));
    assert_eq!(s.left("r"), None);
}

#[test]
fn signing_text_separates_fields_and_escapes_lookalikes() {
    let reason = format!(
        "{}; count run b\n\u{1b}[2J\u{202e}\u{0430}",
        "x".repeat(1024)
    );
    let e = json!({"event":STRIKE,"run_id":"a","reason":reason,"fault":"setup",
        "evidence":"sample","fix":"retry","flag_id":"f1"});
    let shown = saying(&crate::canonical::text(&e));
    assert!(shown.is_ascii() && !shown.chars().any(char::is_control));
    assert!(!shown.contains("; count run b"));
    for part in ["sample", "retry", "setup", "f1", &"x".repeat(1024)] {
        assert!(shown.contains(part));
    }
    let e = json!({"event":IDENTITY,"op":"vouch","of":"fingerprint","name":"o","kind":"machine"});
    assert!(saying(&crate::canonical::text(&e)).contains("fingerprint"));
}

#[test]
fn every_run_in_a_batch_is_shown() {
    let s = State::begun("prompt");
    let book = s.book();
    let items = ["one", "two", "three", "four"].map(|id| {
        json!({"event":STRIKE,"run_id":id,"reason":"checked"})
            .as_object()
            .unwrap()
            .clone()
    });
    sign_all(&*s.keys, &book.all[book.admin().unwrap()], items.into()).unwrap();
    let questions = s.keys.questions().join(" ");
    assert!(questions.contains("four"), "{questions}");
}

#[test]
fn a_settlement_must_have_a_reason() {
    let s = State::begun("settle-reason");
    s.record(json!({"event":DISPUTE,"run_id":"r","reason":"please review"}));
    let e = json!({"event":UNDO,"run_id":"r","settles":true,"reason":" "});
    assert!(s.write(s.signed("Ana", e)).is_err());
    assert!(s.book().disputes.contains_key("r"));
}

#[test]
fn an_unsigned_line_cannot_choose_a_number_before_enrolment() {
    let s = State::begun("partial-place");
    let row = json!({"event":STRIKE,"run_id":"r","lmseq":1});
    fs::write(
        crate::store::ledger_dir(&s.root).join("partial.jsonl"),
        format!("{row}\n"),
    )
    .unwrap();
    assert_eq!(s.left("r"), None);
}

/// Records and events of an older Aeon have no number. Where they stand says
/// that the run was there first.
#[test]
fn nobody_claims_a_run_whose_records_have_no_number() {
    let s = State::new("unnumbered-claim");
    fs::create_dir_all(crate::store::ledger_dir(&s.root)).unwrap();
    let end = |run| format!("{}\n", json!({"event":"end","run_id":run,"agent":"small"}));
    let event = |run| {
        format!(
            "{}\n",
            json!({"type":"start","lmrun":run,"lmagent":"small"})
        )
    };
    // A number without the rest of a place is none.
    let numbered = json!({"type":"start","lmrun":"by-number","lmseq":99,"lmhash":"x"});
    let records = s.root.join(Log::Records.name());
    fs::write(&records, end("by-record")).unwrap();
    let events = s.root.join(Log::Events.name());
    fs::write(&events, event("by-event") + &format!("{numbered}\n")).unwrap();
    s.say("create Ana --kind person").unwrap();
    s.say("create orch --kind orchestrator --model big-1")
        .unwrap();
    let mut text = fs::read_to_string(&records).unwrap();
    text += &end("later");
    fs::write(&records, text).unwrap();
    let text = fs::read_to_string(&events).unwrap();
    fs::write(&events, text + &event("later-event")).unwrap();
    for run in ["by-record", "by-event", "by-number", "later", "later-event"] {
        assert_eq!(
            s.task(run, "small", "orch", None).unwrap_err(),
            "the run was there before it",
            "{run}"
        );
        assert!(s.decide("orch", STRIKE, run).is_err());
        assert_eq!(s.left(run), None);
    }
    // One that comes after the claim takes nothing from it.
    s.task("new", "small", "orch", None).unwrap();
    let text = fs::read_to_string(&records).unwrap();
    fs::write(&records, text + &end("new")).unwrap();
    s.decide("orch", STRIKE, "new").unwrap();
}

#[test]
fn a_result_without_a_number_is_no_way_around_required_signatures() {
    let s = State::begun("unnumbered-required");
    let dir = crate::store::ledger_dir(&s.root);
    let end = |run| format!("{}\n", json!({"event":"end","run_id":run,"exit":0}));
    let add = |file: &str, run| {
        let path = dir.join(file);
        let text = fs::read_to_string(&path).unwrap_or_default();
        fs::write(path, text + &end(run)).unwrap();
    };
    add("records.jsonl", "before");
    add("sealed.jsonl", "before-too");
    s.say("require on").unwrap();
    add("records.jsonl", "in-the-records");
    add("other.jsonl", "elsewhere");
    let check = || {
        assert_eq!((s.left("before"), s.left("before-too")), (None, None));
        for run in ["in-the-records", "elsewhere"] {
            assert_eq!(s.left(run).as_deref(), Some("Aeon"), "{run}");
        }
    };
    check();
    // The next record seals them, which makes them no older.
    s.record(json!({"event":"dispute","run_id":"other","reason":"next"}));
    check();
}

/// Another process may write between the question for the place and the
/// record, and lines of an older Aeon are sealed first.
#[test]
fn a_new_machine_counts_wherever_its_record_comes_to_stand() {
    let s = State::new("machine-place");
    let end = json!({"event":"end","run_id":"first","exit":0});
    s.record(end.clone());
    let dir = crate::store::ledger_dir(&s.root);
    fs::write(dir.join("beside.jsonl"), format!("{end}\n")).unwrap();
    s.say("create Ana --kind person").unwrap();
    let book = s.book();
    assert!(book.refused.is_empty(), "{:?}", book.refused);
    let at = book.named("machine").unwrap();
    assert!(book.all[at].trusted() && book.all[at].number == 4);

    // Its own signature is for that place alone.
    let mut events = s.events();
    let made = events.remove(3);
    events.insert(4, made);
    s.forge(events);
    let refused = s.book().refused;
    let moved = |r: &Refused| {
        r.by.as_deref() == Some("machine") && r.why.starts_with("it was moved or changed")
    };
    assert!(refused.iter().any(moved), "{refused:?}");
}

/// Only the first record of a machine is signed in its place by its own key.
#[test]
fn nobody_else_signs_the_place_of_their_own_statement() {
    let s = State::begun("own-place");
    let e = s.signed("Ana", json!({"event":STRIKE,"run_id":"r","reason":"x"}));
    let book = s.book();
    let ana = &book.all[book.admin().unwrap()];
    crate::chain::append_signed(&s.root, Log::Records, e, &|text| {
        let item = crate::sign::keys::Item {
            purpose: Purpose::Record,
            text: text.into(),
        };
        let sig = s.keys.sign(&ana.held, &[item], None)?.remove(0);
        Ok(format!("{} {sig}", ana.fingerprint))
    })
    .unwrap();
    assert_eq!(s.left("r"), None);
    let why = s.book().refused.last().unwrap().why.clone();
    assert!(why.contains("was not a machine key"), "{why}");
}

#[test]
fn a_machine_that_was_refused_leaves_no_key() {
    let s = State::new("machine-refused");
    s.record(json!({"event":"end","run_id":"first","exit":0}));
    let dir = crate::store::ledger_dir(&s.root);
    fs::write(dir.join("beside.jsonl"), "{}\n").unwrap();
    // Without a signature of its place it does not follow what it names.
    s.keys.fail_after_make("no answer");
    assert!(machine(&s.root, &*s.keys).is_err());
    assert_eq!(s.keys.machine(), None);
    s.keys.fail(None);
    machine(&s.root, &*s.keys).unwrap();
    s.say("create Ana --kind person").unwrap();
}

#[test]
fn a_second_start_does_not_change_the_ledger_being_verified() {
    let s = State::begun("second-start");
    let other = json!({"event":crate::chain::EVENT,"what":crate::chain::START,"id":"other"});
    crate::chain::append_value(&s.root, Log::Records, &other).unwrap();
    let mut e = s.signed(
        "Ana",
        json!({"event":STRIKE,"run_id":"r","reason":"checked"}),
    );
    e.insert("chain".into(), "other".into());
    let book = s.book();
    let e = sign_all(&*s.keys, &book.all[book.admin().unwrap()], vec![e])
        .unwrap()
        .remove(0);
    assert!(s.write(e).is_err());
    assert_eq!(s.left("r"), None);
    assert!(crate::chain::status(&s.root).broken());
    // Also before a record names what is wrong.
    let mut events = crate::strike::rows(&s.root).unwrap();
    let known = s.book().chain;
    let mut last = other;
    last["lmseq"] = 99.into();
    events.push(last);
    assert_eq!(Book::read(&events, Marks::default()).0.chain, known);
}

#[test]
fn a_machine_signs_nothing_from_before_it_was_registered() {
    let s = State::begun("machine-early");
    let machine = machine(&s.root, &*s.keys).unwrap();
    let book = s.book();
    let number = book.all[book.named("machine").unwrap()].number;
    for (at, good) in [(number - 1, false), (number, false), (number + 1, true)] {
        let mut end = json!({"event":"end","run_id":"r","lmseq":at});
        end["lmsig"] = machine.sign(&placed(&end)).unwrap().into();
        assert_eq!(book.place(&end) == Ok(true), good, "{at}");
    }
}

#[test]
fn a_refused_decision_is_not_also_a_good_one() {
    let s = State::begun("counts");
    let before = audit(&s.root).unwrap().unwrap();
    s.decide("machine", STRIKE, "r").unwrap_err();
    let after = audit(&s.root).unwrap().unwrap();
    assert_eq!(after.refused.len(), 1);
    assert_eq!(after.signed, before.signed);
}

#[test]
fn an_untrusted_person_does_not_succeed_the_administrator() {
    let s = State::begun("succession");
    let mut e = json!({"event":IDENTITY,"op":"create","name":"Eve","kind":"person",
        "keeping":"software"})
    .as_object()
    .unwrap()
    .clone();
    let m = machine(&s.root, &*s.keys).unwrap();
    bind(&s.root, &mut e, Some(&m)).unwrap();
    s.write(s.made("Eve", true, e)).unwrap();
    assert!(s.say("retire Ana").is_err());
    s.say("create Ben --kind person").unwrap();
    s.say("retire Ana").unwrap();
    let book = s.book();
    assert_eq!(book.all[book.admin().unwrap()].name, "Ben");
    assert!(!book.all[book.named("Eve").unwrap()].trusted());
}

#[test]
fn a_clock_reset_does_not_restore_a_previous_decision() {
    let s = State::begun("clock");
    for (event, ts) in [
        (STRIKE, "2026-12-23T12:00:00Z"),
        (UNDO, "2025-01-01T00:00:00Z"),
    ] {
        let e = json!({"event":event,"run_id":"r","ts":ts,"reason":"checked"});
        s.write(s.signed("Ana", e)).unwrap();
    }
    assert_eq!(s.left("r"), None);
}

#[test]
fn vouching_authority_does_not_pass_to_a_namesake() {
    let s = State::begun("reuse-name");
    s.say("create Ben --kind person").unwrap();
    s.say("retire Ana").unwrap();
    s.say("create Ana --kind person").unwrap();
    let book = s.book();
    let of = &book.all[book.named("orch").unwrap()].fingerprint;
    let retire = json!({"event":IDENTITY, "op":"retire", "of":of});
    assert!(s.write(s.signed("Ana", retire)).is_err());
}

#[test]
fn a_failed_rotation_cannot_withdraw_an_existing_key() {
    let s = State::begun("reuse-key");
    let book = s.book();
    let old = &book.all[book.admin().unwrap()].held;
    let file = s.root.join("public");
    fs::write(&file, old.key.line()).unwrap();
    let args = ["rotate", "orch", "--public-key", file.to_str().unwrap()].map(str::to_owned);
    assert!(cli::run(&s.root, &*s.keys, &args, false).is_err());
    assert!(s.keys.holds(old));
}

#[test]
fn the_same_model_under_another_name_is_the_worker() {
    for (a, b, same) in [
        ("big-1", "vendor/big-1", true),
        ("big-1", "BIG-1", true),
        ("big.1", "big-1-20261101", true),
        ("big.1", "vendor/BIG-1-2026-11-01", true),
        ("big-1", "big-1[1m]", true),
        ("big-1:free", "big_1", true),
        ("big-1", "big-2", false),
        ("big-1", "big-1-mini", false),
        ("", "", false),
        ("Gemini-AG (Claude/GPT)", "Gemini-GPT", true),
        ("vendor/qwen", "Qwen", true),
    ] {
        assert_eq!(same_model(a, b), same, "{a} {b}");
    }
    let s = State::begun("worker");
    s.task("r", "x", "orch", None).unwrap();
    // The CLI said which model it really was.
    s.record(json!({"event": "end", "run_id": "r", "exit": 0, "model_used": "vendor/Big-1"}));
    assert_eq!(
        s.decide("orch", STRIKE, "r").unwrap_err(),
        "orch did the work itself"
    );
}

#[test]
fn a_statement_cannot_be_forged_moved_repeated_or_used_for_another_run() {
    let s = State::begun("bound");
    s.run("r", "small", Some("orch"));
    s.run("r2", "small", Some("orch"));
    s.decide("orch", STRIKE, "r").unwrap();
    s.decide("orch", UNDO, "r").unwrap();
    let all = s.events();
    let find = |kind: &str| {
        all.iter()
            .position(|e| e["event"] == kind && e["run_id"] == "r")
            .unwrap()
    };
    let (strike, undo) = (find(STRIKE), find(UNDO));
    let last = |s: &State| s.book().refused.pop().map(|r| r.why);
    assert_eq!((last(&s), s.left("r")), (None, None));

    // For another run, for another reason, with a part cut off.
    for (key, value) in [
        ("run_id", json!("r2")),
        ("reason", json!("another")),
        ("fault", json!("setup")),
        ("nonce", json!("n")),
        (
            "after",
            json!(format!("1:{}", all[0]["lmhash"].as_str().unwrap())),
        ),
        ("ts", Value::Null),
    ] {
        let mut forged = all.clone();
        forged.push(all[strike].clone());
        let e = forged.last_mut().unwrap();
        e[key] = value;
        if e[key].is_null() {
            e.as_object_mut().unwrap().remove(key);
        }
        s.forge(forged);
        assert_eq!(last(&s).unwrap(), "the signature does not fit", "{key}");
        assert_eq!((s.left("r"), s.left("r2")), (None, None));
    }
    let mut cut = all.clone();
    cut.push(all[strike].clone());
    let sig = all[strike]["sig"].as_str().unwrap();
    cut.last_mut().unwrap()["sig"] = sig[..sig.len() - 4].into();
    s.forge(cut);
    assert_eq!(last(&s).unwrap(), "the signature does not fit");

    // Told again, to stand after the undo.
    let mut again = all.clone();
    again.push(all[strike].clone());
    s.forge(again);
    assert_eq!(last(&s).unwrap(), "it is told a second time");
    assert_eq!(s.left("r"), None);

    // Moved behind the undo, with the machine's signature of the place it
    // had and with none.
    let mut moved = all.clone();
    let e = moved.remove(strike);
    moved.push(e);
    s.forge(moved.clone());
    let why = last(&s).unwrap();
    assert!(why.starts_with("it was moved or changed: machine"), "{why}");
    assert_eq!(s.left("r"), None);
    moved.last_mut().unwrap()["lmsig"] = "none: x".into();
    s.forge(moved);
    assert_eq!(
        last(&s).unwrap(),
        "the machine's signature of its place is missing"
    );
    assert_eq!(s.left("r"), None);

    // Moved before what it was made after.
    let mut early = all.clone();
    let e = early.remove(undo);
    early.insert(strike - 1, e);
    s.forge(early);
    let why = s.book().refused.remove(0).why;
    assert!(
        why.starts_with("it was moved: it was made after number"),
        "{why}"
    );

    // In another ledger with the same people.
    let mut other = all.clone();
    other[0]["id"] = "another".into();
    s.forge(other);
    let why = s.book().refused.remove(0).why;
    assert_eq!(why, "it was made for another ledger");
    s.forge(all.clone());
    let mut e = s.signed(
        "orch",
        json!({"event": STRIKE, "run_id": "r", "reason": "x"}),
    );
    e.insert("chain".into(), "another".into());
    let book = s.book();
    let orch = &book.all[book.named("orch").unwrap()];
    let e = sign_all(&*s.keys, orch, vec![e]).unwrap().remove(0);
    assert_eq!(s.write(e).unwrap_err(), "it was made for another ledger");

    // Without what it was made after.
    let mut gone = all.clone();
    gone[strike - 1]["exit"] = 2.into();
    s.forge(gone);
    let refused = s.book().refused;
    assert!(
        refused[0].why.contains("that is not in this ledger"),
        "{refused:?}"
    );
}

/// The machine signs the record in its place.
#[test]
fn the_machine_signs_the_place_of_a_record() {
    let s = State::begun("place");
    s.run("r", "small", Some("orch"));
    let machine = machine(&s.root, &*s.keys).unwrap();
    let e = s.signed(
        "orch",
        json!({"event": STRIKE, "run_id": "r", "reason": "x"}),
    );
    crate::store::record::append_signed(&s.root, e, Some(&machine)).unwrap();
    assert!(s.left("r").is_some());
    let all = s.events();
    let sig = all.last().unwrap()["lmsig"].as_str().unwrap();
    assert!(sig.starts_with("SHA256:") && sig.contains(" ed25519 "));
    // Moved by one place, everything else good.
    let mut moved = all.clone();
    moved.insert(
        all.len() - 1,
        json!({"event": "note", "run_id": "r", "lmchain": crate::chain::MARK}),
    );
    s.forge(moved);
    let why = s.book().refused.pop().unwrap().why;
    assert!(
        why.starts_with("it was moved or changed: machine machine"),
        "{why}"
    );
    assert_eq!(s.left("r"), None);
}

/// Somebody took long to say yes, and decided anew elsewhere meanwhile.
#[test]
fn of_two_decisions_the_one_made_later_stands() {
    let s = State::begun("late");
    s.run("r", "small", None);
    let early = s.signed(
        "Ana",
        json!({"event": STRIKE, "run_id": "r", "reason": "x"}),
    );
    s.record(json!({"event": "note", "run_id": "r"}));
    s.decide("Ana", UNDO, "r").unwrap();
    assert_eq!(
        s.write(early).unwrap_err(),
        "a newer decision of Ana (administrator) stands"
    );
    assert_eq!(s.left("r"), None);
}

/// A decision made after an event names that event by its hash.
#[test]
fn a_log_with_a_damaged_line_takes_no_decision_away() {
    use crate::protocol::bus::{Signed, Sink};
    use std::io::Write;
    let s = State::begun("damaged");
    s.run("r", "small", Some("orch"));
    let path = s.root.join(Log::Events.name());
    let mut log = Signed {
        root: s.root.clone(),
        keys: s.keys.clone(),
    };
    let event = json!({"specversion": "1.0", "type": "x", "id": "x", "source": "/x"});
    log.publish(&event).unwrap();
    s.decide("Ana", STRIKE, "r").unwrap();
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"half a line \xff\n").unwrap();
    assert_eq!(s.left("r").unwrap(), "Ana (administrator)");
}

/// Else the ledger looks like one where nobody has an identity yet, and an
/// unsigned decision counts.
#[test]
fn a_ledger_that_cannot_be_read_is_not_an_empty_one() {
    let s = State::begun("unread");
    let events = s.root.join(Log::Events.name());
    let _ = fs::remove_file(&events);
    fs::create_dir(&events).unwrap();
    assert!(Book::load(&s.root, false).is_err());
    assert!(s.say("create Ben --kind person").is_err());
    fs::remove_dir(&events).unwrap();
    assert!(Book::load(&s.root, false).is_ok());
    fs::create_dir(crate::store::ledger_dir(&s.root).join("archive")).unwrap();
    let packed = crate::store::ledger_dir(&s.root).join("archive/2026-01.jsonl.gz");
    fs::write(&packed, "damaged").unwrap();
    let why = Strikes::load(&s.root).unwrap_err().0;
    assert!(why.contains("2026-01.jsonl.gz"), "{why}");
    // It is looked at again, not remembered.
    fs::remove_file(&packed).unwrap();
    assert!(Strikes::load(&s.root).is_ok());
}

/// Not only a variable tells it, as `aeon target` knows: where the runs above
/// cannot be told, this counts as inside one.
#[test]
fn a_worker_is_also_told_by_the_runs_above_it() {
    let root = crate::scratch::test_dir("identity-inside");
    fs::write(root.join("pause.json"), "damaged").unwrap();
    let ask = |words: &str| {
        let words = words.split(' ').map(std::ffi::OsString::from);
        cli::execute(
            words
                .chain(["--root".into(), root.as_path().into()])
                .collect(),
        )
        .unwrap_err()
    };
    for sign in [
        Sign::Look,
        Sign::Processes,
        Sign::Variable("AEON_FEEDBACK_AGENT", "AgentA"),
    ] {
        let _inside = pretend(sign);
        assert!(cli::worker(&root));
        let why = ask("retire nobody");
        assert!(why.contains("inside a run of Aeon"), "{why}");
    }
    // The same words by the owner.
    fs::remove_file(root.join("pause.json")).unwrap();
    assert!(!cli::worker(&root));
    let why = ask("retire nobody");
    assert!(why.contains("nobody has no identity here"), "{why}");
}

/// A wrong command line is told to the owner as one, before anything is done.
#[test]
fn the_owner_is_told_that_the_words_are_wrong() {
    let root = crate::scratch::test_dir("identity-words");
    for words in [
        "create",
        "lookup --save x",
        "source add x",
        "keyring attach",
        "retire",
    ] {
        let words = words.split(' ').map(std::ffi::OsString::from);
        let words = words.chain(["--root".into(), root.as_path().into()]);
        assert_eq!(cli::execute(words.collect()).unwrap_err(), WRONG_WORDS);
    }
    assert_eq!(fs::read_dir(&*root).unwrap().count(), 0);
}

#[test]
fn a_worker_changes_no_identity_and_no_keyring() {
    let ask = |words: &str, worker: bool| {
        let words: Vec<_> = words.split(' ').map(str::to_owned).collect();
        cli::not_by_a_worker(&words, || worker)
    };
    for words in ["create X --kind person", "rotate X", "keyring attach F"] {
        assert!(ask(words, true).is_err(), "{words}");
        assert!(ask(words, false).is_ok(), "{words}");
    }
    for words in ["list", "lookup X", "keyring list"] {
        assert!(ask(words, true).is_ok(), "{words}");
    }
}

/// Somebody kept the key of a machine that was withdrawn.
#[test]
fn a_retired_machine_signs_no_new_place() {
    let s = State::begun("old-machine");
    s.run("r", "small", Some("orch"));
    s.decide("orch", STRIKE, "r").unwrap();
    let of = s.book().all[0].fingerprint.clone();
    let retire = json!({"event": IDENTITY, "op": "retire", "of": of});
    s.write(s.signed("Ana", retire)).unwrap();
    assert_eq!(
        s.decide("orch", UNDO, "r").unwrap_err(),
        "it was moved or changed: the key of machine was retired before"
    );
    // What it signed until then stays good.
    assert_eq!(s.left("r").unwrap(), "orch (orchestrator)");
    // The command deletes the key, and the next record makes another.
    let s = State::begun("new-machine");
    s.run("r", "small", Some("orch"));
    s.say("retire machine").unwrap();
    s.decide("orch", STRIKE, "r").unwrap();
    assert_eq!(s.left("r").unwrap(), "orch (orchestrator)");
}

/// Without the machine's key the record is written, and says why.
#[test]
fn a_record_is_written_also_without_the_machines_signature() {
    use crate::protocol::bus::{Signed, Sink};
    let s = State::begun("unsigned");
    let mut log = Signed {
        root: s.root.clone(),
        keys: s.keys.clone(),
    };
    let end = |run: &str, state: &str| {
        json!({"specversion": "1.0", "type": crate::protocol::a2a::STATUS_TYPE, "id": run,
            "source": "/x", "lmrun": run, "lmtask": "T", "lmagent": "small", "lmmodel": "small-m",
            "time": "2026-12-20T00:00:00Z", "data": {"status": {"state": state}}})
    };
    log.publish(&end("a", "TASK_STATE_WORKING")).unwrap();
    log.publish(&end("a", "TASK_STATE_COMPLETED")).unwrap();
    s.keys.fail(Some("the key did not answer in time"));
    log.publish(&end("b", "TASK_STATE_FAILED")).unwrap();
    s.keys.fail(None);
    let text = fs::read_to_string(s.root.join(Log::Events.name())).unwrap();
    let sig: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["lmsig"].clone())
        .collect();
    assert!(sig[0].is_null());
    assert!(sig[1].as_str().unwrap().starts_with("SHA256:"));
    assert_eq!(sig[2], "none: the key did not answer in time");
    let audit = audit(&s.root).unwrap().unwrap();
    assert_eq!((audit.unsigned, audit.refused.len()), (1, 0));
    // The agent it names is part of what is signed.
    let forged = text.replace("\"lmagent\":\"small\"", "\"lmagent\":\"large\"");
    fs::write(s.root.join(Log::Events.name()), forged).unwrap();
    let audit = super::audit(&s.root).unwrap().unwrap();
    assert_eq!(audit.refused[0].event, "result");
    assert_eq!(
        audit.refused[0].why,
        "machine machine: the signature does not fit"
    );
}

#[test]
fn used_alone_nothing_is_asked_before_the_first_decision() {
    let s = State::new("alone");
    s.run("r", "small", None);
    // As every program did before: it counts, and is marked.
    s.record(json!({"event": STRIKE, "run_id": "r", "reason": "x", "by": "script"}));
    assert_eq!(s.left("r").unwrap(), "script (unsigned)");
    assert!(machine(&s.root, &*s.keys).is_ok());
    assert!(s.keys.questions().is_empty(), "the machine asks nobody");
    assert_eq!(s.left("r").unwrap(), "script (unsigned)");
    first_person(&s.root, &*s.keys).unwrap().unwrap();
    assert_eq!(s.keys.questions().len(), 1);
    assert!(first_person(&s.root, &*s.keys).unwrap().is_none());
    let book = s.book();
    let me = book.persons().next().unwrap().1;
    assert!(me.admin && book.all[0].vouched == [me.name.clone()]);
    // What was decided before stays, and from now on a signature is needed.
    assert_eq!(s.left("r").unwrap(), "script (unsigned)");
    s.record(json!({"event": UNDO, "run_id": "r", "by": "script"}));
    assert_eq!(s.left("r").unwrap(), "script (unsigned)");
    assert_eq!(s.book().refused[0].why, "it is not signed");
    // Also for a line that an older Aeon writes without the chain, and for a
    // correction that names the setup.
    let path = s.root.join(Log::Records.name());
    s.run("r2", "small", None);
    let mut text = fs::read_to_string(&path).unwrap();
    text += "{\"event\":\"strike\",\"run_id\":\"r2\",\"reason\":\"x\"}\n";
    text += "{\"event\":\"correction\",\"replaces\":\"r2\",\"failure_kind\":\"stale-base\"}\n";
    fs::write(&path, text).unwrap();
    assert_eq!(s.left("r2"), None);
    assert_eq!(s.book().refused.len(), 3);
}

#[test]
fn nobody_counts_without_a_voucher_and_there_can_be_two() {
    let s = State::begun("vouch");
    s.say("create Ben --kind person").unwrap();
    s.run("r", "small", Some("orch"));
    // An orchestrator that made its own identity.
    let mut new = Map::new();
    for (key, value) in [
        ("event", IDENTITY),
        ("op", "create"),
        ("name", "sly"),
        ("kind", "orchestrator"),
        ("model", "sly-1"),
        ("keeping", "software"),
    ] {
        new.insert(key.into(), value.into());
    }
    bind(&s.root, &mut new, None).unwrap();
    let new = s.made("sly", false, new);
    s.write(new).unwrap();
    assert_eq!(
        s.task("t", "small", "sly", None).unwrap_err(),
        "nobody vouched for sly"
    );
    assert_eq!(
        s.decide("sly", STRIKE, "r").unwrap_err(),
        "nobody vouched for sly"
    );
    // Nor does a person claim runs as an orchestrator does.
    let claim = json!({"event": CREATED, "run_id": "mine"});
    assert_eq!(
        s.write(s.signed("Ana", claim)).unwrap_err(),
        "only an orchestrator creates a task for a person"
    );
    assert!(s.say("list").unwrap().contains("nobody vouched for it"));
    // An orchestrator cannot vouch, and only the administrator for a person.
    let sly = s.book().named("sly").unwrap();
    let of = s.book().all[sly].fingerprint.clone();
    let vouch = json!({"event": IDENTITY, "op": "vouch", "of": of});
    assert_eq!(
        s.write(s.signed("orch", vouch.clone())).unwrap_err(),
        "orch is no person: only a person can vouch"
    );
    // Nor a person who made their own identity.
    let mut eve = Map::new();
    for (key, value) in [
        ("event", IDENTITY),
        ("op", "create"),
        ("name", "Eve"),
        ("kind", "person"),
        ("keeping", "software"),
    ] {
        eve.insert(key.into(), value.into());
    }
    bind(&s.root, &mut eve, None).unwrap();
    let eve = s.made("Eve", true, eve);
    s.write(eve).unwrap();
    assert_eq!(
        s.write(s.signed("Eve", vouch.clone())).unwrap_err(),
        "nobody vouched for Eve"
    );
    assert!(!s.book().all[sly].trusted());
    s.write(s.signed("Ben", vouch)).unwrap();
    s.say("vouch sly").unwrap();
    assert_eq!(s.book().all[sly].vouched, ["Ben", "Ana"]);
    assert!(s.say("list").unwrap().contains("vouched for by Ben, Ana"));
    // The task is for who vouched first, unless it says otherwise.
    s.task("t", "small", "sly", None).unwrap();
    assert_eq!(s.book().origin("t"), Some(("sly", "Ben")));
    let person = json!({"event": IDENTITY, "op": "add", "name": "Eve", "kind": "person",
        "key": Public::Ed25519(SigningKey::from_bytes(&[4; 32]).verifying_key()).line()});
    assert_eq!(
        s.write(s.signed("Ben", person)).unwrap_err(),
        "only the administrator can vouch for a person"
    );
}

#[test]
fn a_run_that_is_there_is_not_taken_over() {
    let s = State::begun("taken");
    s.say("create other --kind orchestrator --model o").unwrap();
    s.run("old", "small", None);
    assert_eq!(
        s.task("old", "small", "orch", None).unwrap_err(),
        "the run was there before it"
    );
    s.task("new", "small", "orch", None).unwrap();
    assert_eq!(
        s.task("new", "small", "other", None).unwrap_err(),
        "the run has an orchestrator already"
    );
    // Also when only the event log knows it.
    let event = json!({"type": "x", "lmrun": "logged", "id": "1"});
    crate::chain::append_value(&s.root, Log::Events, &event).unwrap();
    assert!(s.task("logged", "small", "orch", None).is_err());
    assert_eq!(
        s.task("n", "small", "orch", Some("Zoe")).unwrap_err(),
        "Zoe is no person with an identity here"
    );
}

#[test]
fn a_retired_and_a_replaced_key_sign_nothing_new_and_what_they_signed_stays() {
    let s = State::begun("retire");
    s.run("r", "small", Some("orch"));
    s.run("r2", "small", Some("orch"));
    s.decide("orch", STRIKE, "r").unwrap();
    let old = s.book().all[s.book().named("orch").unwrap()].clone();
    // The old key signs the new one, and the person is not asked.
    s.keys.questions();
    s.say("rotate orch").unwrap();
    assert!(s.keys.questions().is_empty());
    assert!(!s.keys.holds(&old.held), "the old key is deleted");
    let new = s.book().all[s.book().named("orch").unwrap()].clone();
    assert_ne!(new.fingerprint, old.fingerprint);
    assert_eq!(
        (new.vouched.as_slice(), new.kind),
        (&["Ana".to_owned()][..], old.kind)
    );
    // It is the same orchestrator: its runs stay its own.
    s.decide("orch", STRIKE, "r2").unwrap();
    assert_eq!(s.left("r").unwrap(), "orch (orchestrator)");
    assert_eq!(s.left("r2").unwrap(), "orch (orchestrator)");

    // Somebody kept the old key.
    let secret = SigningKey::from_bytes(&[5; 32]);
    let held = s.keys.insert(secret, false);
    let rotate = json!({"event": IDENTITY, "op": "rotate", "of": new.fingerprint, "key": held.key.line(), "keeping": "software"});
    assert_eq!(
        s.write(s.signed("Ana", rotate)).unwrap_err(),
        "only the old key can name the new one"
    );
    let mut e = s.signed("orch", json!({"event": UNDO, "run_id": "r"}));
    s.say("retire orch --reason lost~it").unwrap();
    let why = s.write(std::mem::take(&mut e)).unwrap_err();
    assert!(
        why.starts_with("the key of orch was retired at number"),
        "{why}"
    );
    assert_eq!(s.left("r").unwrap(), "orch (orchestrator)");
    assert!(s.say("list").unwrap().contains("lost it"));
    // One who can decide has to stay.
    assert_eq!(
        s.say("retire Ana").unwrap_err(),
        "nobody would be left who can decide"
    );
    s.say("create Ben --kind person").unwrap();
    s.say("retire Ana").unwrap();
    assert!(s.book().persons().next().unwrap().1.admin);
}

/// The one thing a recovery key does: the administrator, whose key is lost,
/// gets a new one.
#[test]
fn a_lost_key_is_replaced_with_the_recovery_key() {
    let s = State::new("recovery");
    let at = |s: &State| s.book().all[s.book().named("Ana").unwrap()].clone();
    assert!(!s.say("list").unwrap().contains("recovery"));
    assert!(
        s.say("recovery --file x")
            .unwrap_err()
            .contains("nobody is the administrator")
    );
    let said = s.say("create Ana --kind person").unwrap();
    assert!(said.contains("no recovery key: ") && said.contains("identity recovery --file FILE"));
    assert_eq!(s.say("list").unwrap().matches("no recovery key").count(), 1);
    s.say("create Ben --kind person").unwrap();
    s.run("r", "small", None);
    s.decide("Ana", STRIKE, "r").unwrap();
    let lost = at(&s);
    let why = s.say("recover --file stick").unwrap_err();
    assert_eq!(why, "Ana has no recovery key: the ledger names none");

    s.keys.questions();
    let said = s.say("recovery --file stick").unwrap();
    assert!(said.starts_with("recovery key of Ana: SHA256:"), "{said}");
    let questions = s.keys.questions();
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0], "a recovery key for Ana");
    assert!(
        questions[1].starts_with(&format!(
            "Key of Ana, {} (software key). ",
            lost.fingerprint
        )),
        "{questions:?}"
    );
    assert!(questions[1].contains(". Sign: name the recovery key "));
    assert!(questions[1].contains(r#""name":"Ana""#));
    assert!(
        questions[1].contains(
            &s.book()
                .recovery(s.book().admin().unwrap())
                .unwrap()
                .key()
                .line()
        )
    );
    assert!(
        !s.lines().concat().contains("stick"),
        "where it is stays out"
    );
    assert!(
        s.say("list")
            .unwrap()
            .contains("recovery key of Ana: SHA256:")
    );

    // The account lost the key, and gets another.
    s.keys.withdraw(&lost.held).unwrap();
    let why = s.say("recovery --file other").unwrap_err();
    assert!(why.contains("does not have their key"), "{why}");
    assert!(s.say("recover --file elsewhere").is_err());
    assert_eq!(at(&s).fingerprint, lost.fingerprint);
    s.keys.questions();
    let said = s.say("recover --file stick").unwrap();
    assert!(
        said.contains("got this key with the recovery key, number"),
        "{said}"
    );
    assert_eq!(s.keys.questions().len(), 2, "for the new key, and to sign");
    let new = at(&s);
    assert!(new.admin && new.recovered && new.fingerprint != lost.fingerprint);
    let list = s.say("list").unwrap();
    assert!(
        list.contains("lost, and replaced with the recovery key by"),
        "{list}"
    );
    // What was decided stays, and the new key decides on.
    assert_eq!(s.left("r").unwrap(), "Ana (administrator)");
    s.decide("Ana", UNDO, "r").unwrap();
    let args = ["--root".into(), s.root.as_os_str().to_owned()];
    let (text, code) = crate::chain::verify(&args).unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("Ana got a new key with the recovery key: SHA256:"),
        "{text}"
    );
    // The same file helps again, until another takes its place.
    s.say("recover --file stick").unwrap();
    s.say("recovery --file second").unwrap();
    let before = at(&s).fingerprint;
    let why = s.say("recover --file stick").unwrap_err();
    assert_eq!(why, "the signature does not fit");
    assert_eq!(at(&s).fingerprint, before);
}

/// Everything else a recovery key could be tried for.
#[test]
fn a_recovery_key_does_nothing_else() {
    let s = State::new("recovery-only");
    s.say("create Ana --kind person --recovery stick").unwrap();
    assert!(
        s.say("list")
            .unwrap()
            .contains("recovery key of Ana: SHA256:")
    );
    s.say("create orch --kind orchestrator --model big-1")
        .unwrap();
    s.say("create Ben --kind person").unwrap();
    for words in [
        "create Cat --kind person --recovery x",
        "create o2 --kind orchestrator --model m --recovery x",
    ] {
        let why = s.say(words).unwrap_err();
        assert_eq!(
            why,
            "only the first person, the administrator, has a recovery key"
        );
    }
    for words in [
        "recovery",
        "recover",
        "recovery Ana --file x",
        "recover Ana --file x",
    ] {
        assert_eq!(s.say(words).unwrap_err(), crate::WRONG_WORDS, "{words}");
    }
    s.run("r", "small", None);
    let secret = s.keys.files.lock().unwrap()[Path::new("stick")].clone();
    let recovery = Public::Ed25519(secret.verifying_key());
    let of = |name: &str| {
        let book = s.book();
        book.all[book.named(name).unwrap()].fingerprint.clone()
    };
    let new = Public::Ed25519(SigningKey::from_bytes(&[8; 32]).verifying_key());
    let with = |secret: &SigningKey, mut e: Value| {
        e["event"] = e.get("event").cloned().unwrap_or(IDENTITY.into());
        let mut e = s.signed("Ana", e);
        let key = Public::Ed25519(secret.verifying_key());
        e.insert("signer".into(), key.fingerprint().into());
        let text = message(Purpose::Statement, &statement(&e));
        let sig = write(Method::Ed25519, &secret.sign(&text).to_bytes());
        e.insert("sig".into(), sig.into());
        s.write(e).unwrap_err()
    };
    let recover = |name: &str, key: &Public| json!({"op": "recover", "of": of(name), "key": key.line(), "keeping": "software"});
    // It decides nothing and says nothing about anybody else.
    for e in [
        json!({"event": STRIKE, "run_id": "r", "reason": "x"}),
        json!({"op": "rotate", "of": of("Ana"), "key": new.line()}),
        json!({"op": "vouch", "of": of("orch")}),
        json!({"op": "retire", "of": of("Ben")}),
        json!({"op": "require", "on": true}),
        json!({"op": "recovery", "of": of("Ana"), "key": new.line()}),
    ] {
        assert_eq!(
            with(&secret, e),
            "nobody here has the key it is signed with"
        );
    }
    for name in ["Ben", "orch"] {
        assert_eq!(
            with(&secret, recover(name, &new)),
            "there is no recovery key for it"
        );
    }
    assert_eq!(
        with(&secret, recover("Ana", &recovery)),
        "the new key has an identity already"
    );
    // And no other key does what it does.
    let other = SigningKey::from_bytes(&[9; 32]);
    assert_eq!(
        with(&other, recover("Ana", &new)),
        "it is not signed with the recovery key that counts now"
    );
    for (who, name) in [
        ("Ben", "Ben"),
        ("orch", "Ana"),
        ("Ben", "Ana"),
        ("Ana", "Ben"),
    ] {
        let e = json!({"event": IDENTITY, "op": "recovery", "of": of(name), "key": new.line()});
        let why = s.write(s.signed(who, e)).unwrap_err();
        assert!(why.starts_with("only the administrator names"), "{why}");
    }
    let known =
        json!({"event": IDENTITY, "op": "recovery", "of": of("Ana"), "key": recovery.line()});
    assert_eq!(
        s.write(s.signed("Ana", known)).unwrap_err(),
        "the recovery key is known here already"
    );
    // Nobody becomes somebody with it.
    let e = json!({"event": IDENTITY, "op": "add", "name": "Eve", "kind": "person",
        "key": recovery.line(), "keeping": "own"});
    assert_eq!(
        s.write(s.signed("Ana", e)).unwrap_err(),
        "its key has an identity already"
    );
}

/// Another person may not withdraw a key they did not vouch for.
#[test]
fn who_may_withdraw_a_key() {
    let s = State::begun("withdraw");
    s.say("create Ben --kind person").unwrap();
    let of = |name: &str| {
        s.book().all[s.book().named(name).unwrap()]
            .fingerprint
            .clone()
    };
    let retire = |who: &str, name: &str| {
        s.write(s.signed(
            who,
            json!({"event": IDENTITY, "op": "retire", "of": of(name)}),
        ))
    };
    for (who, name) in [("Ben", "orch"), ("orch", "Ben"), ("Ben", "Ana")] {
        let why = retire(who, name).unwrap_err();
        assert!(why.starts_with("only the administrator"), "{why}");
    }
    retire("orch", "orch").unwrap();
    retire("Ana", "Ben").unwrap();
    assert!(s.book().named("Ben").is_none());
}

#[test]
fn signatures_can_be_asked_for_on_everything() {
    let s = State::begun("require");
    s.run("before", "small", None);
    s.say("require on").unwrap();
    s.run("plain", "small", Some("orch"));
    let counts = |run: &str| s.left(run).is_none();
    assert!(counts("before") && !counts("plain"));
    let strikes = Strikes::load(&s.root).unwrap();
    assert_eq!(
        strikes.why("plain").unwrap(),
        "record: no machine that somebody vouched for signed its result"
    );
    assert_eq!(strikes.who("plain"), "Aeon");
    // The person still decides, and a machine's signature is enough.
    s.decide("Ana", UNDO, "plain").unwrap();
    assert!(counts("plain"));
    s.task("good", "small", "orch", None).unwrap();
    let machine = machine(&s.root, &*s.keys).unwrap();
    let end = json!({"event": "end", "run_id": "good", "exit": 0});
    let end = end.as_object().unwrap().clone();
    crate::store::record::append_signed(&s.root, end, Some(&machine)).unwrap();
    assert!(counts("good"));
    // A good result of a task that nobody signed is not enough.
    let end = json!({"event": "end", "run_id": "loose", "exit": 0});
    let end = end.as_object().unwrap().clone();
    crate::store::record::append_signed(&s.root, end, Some(&machine)).unwrap();
    assert_eq!(
        Strikes::load(&s.root).unwrap().why("loose").unwrap(),
        "record: no orchestrator signed its task"
    );
    let off = json!({"event": IDENTITY, "op": "require", "on": false});
    assert_eq!(
        s.write(s.signed("orch", off)).unwrap_err(),
        "only the administrator can ask for signatures"
    );
    s.run("plain2", "small", None);
    assert!(!counts("plain2"));
    s.say("require off").unwrap();
    assert!(counts("plain2"));
}

#[test]
fn the_command_takes_only_what_is_right() {
    let s = State::new("command");
    let refused = |words: &str| s.say(words).unwrap_err();
    for words in [
        "",
        "create",
        "create A",
        "list A",
        "vouch",
        "make A",
        "create A --kind boss",
        "create A --kind person --kind person",
        "create A --kind person --keep cloud",
        "create A --kind person --keep own",
        "create A --kind person --public-key f",
        "create A --kind person --keep chip --public-key f",
        "create A --kind person --keep own --public-key f --passphrase",
        "create A --kind person --keep own --public-key f --recovery r",
        "create A --keep own --public-key f",
        "add A --keep own --public-key f",
        "require maybe",
        "retire A --json",
    ] {
        assert_eq!(refused(words), crate::WRONG_WORDS, "{words}");
    }
    assert!(refused("create orch --kind orchestrator --model m").contains("--kind person"));
    assert!(refused("create orch --kind orchestrator").contains("which model it is"));
    assert!(refused("create \u{1b}[2J --kind person").contains("a name has"));
    let said = s.say("create Ana --kind person").unwrap();
    assert!(said.contains("Ana  (person, administrator)") && said.contains("SHA256:"));
    assert!(said.contains("Ed25519, software key") && said.contains("set up this Aeon"));
    assert_eq!(
        refused("create Ana --kind person"),
        "Ana has an identity already: two keys with one name could not be told apart"
    );
    // The public half of a key from elsewhere; the private one is not taken.
    let file = s.root.join("key");
    let key = Public::Ed25519(SigningKey::from_bytes(&[6; 32]).verifying_key());
    fs::write(
        &file,
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n",
    )
    .unwrap();
    let add = [
        "add",
        "far",
        "--kind",
        "orchestrator",
        "--model",
        "m",
        "--public-key",
        file.to_str().unwrap(),
    ]
    .map(str::to_owned);
    let run = || cli::run(&s.root, &*s.keys, &add, false);
    let before = s.lines();
    let why = run().unwrap_err();
    assert!(why.starts_with("this is a private key") && !why.contains("b3Bl"));
    assert_eq!(s.lines(), before);
    fs::write(&file, key.line()).unwrap();
    let said = run().unwrap();
    assert!(
        said.contains("own SSH key") && said.contains("vouched for by Ana"),
        "{said}"
    );
    let doc: Value =
        serde_json::from_str(&cli::run(&s.root, &*s.keys, &["list".into()], true).unwrap())
            .unwrap();
    assert_eq!(doc["identities"].as_array().unwrap().len(), 3);
    assert_eq!(doc["identities"][2]["public_key"], key.line());
}

#[test]
fn verify_says_which_signatures_are_not_good() {
    let s = State::begun("verify");
    s.run("r", "small", Some("orch"));
    let run = || {
        let args = ["--root".into(), s.root.as_os_str().to_owned()];
        crate::chain::verify(&args).unwrap()
    };
    let (text, code) = run();
    assert!(
        code == 0 && text.contains(" 0 refused, 3 identities"),
        "{text}"
    );
    s.decide("machine", STRIKE, "r").unwrap_err();
    let (text, code) = run();
    assert_eq!(code, 4, "{text}");
    assert!(
        text.contains("strike on r: a machine says what happened, and decides nothing"),
        "{text}"
    );
    assert!(text.starts_with("whole: "));
}

/// A statement says to the person what it is, whatever is asked.
#[test]
fn the_person_is_told_what_they_sign() {
    for (e, says) in [
        (
            json!({"event": STRIKE, "run_id": "r", "reason": "no net"}),
            "leave the run out of the figures",
        ),
        (json!({"event": UNDO, "run_id": "r"}), "count the run"),
        (
            json!({"event": UNDO, "run_id": "r", "settles": true, "reason": "y"}),
            "settle the dispute: count the run",
        ),
        (
            json!({"event": "flag", "status":"refused", "run_id": "r"}),
            "refuse the flag",
        ),
        (
            json!({"event": IDENTITY, "op": "vouch", "name": "o", "kind": "orchestrator"}),
            "vouch for the identity",
        ),
        (
            json!({"event": IDENTITY, "op": "require", "on": true}),
            "require signatures on everything",
        ),
        (
            json!({"event": IDENTITY, "op": "recover", "name": "Ana"}),
            "replace the administrator's lost key",
        ),
        (json!({"event": "odd"}), "ledger record"),
    ] {
        let statement = crate::canonical::text(&e);
        assert_eq!(saying(&statement), format!("{says} {statement}"));
    }
}

/// A key is made in the chip where one works. Where none does it is a
/// software key, and that is said; a chip that was named is never replaced.
#[test]
fn the_chip_is_the_first_choice_and_software_is_said() {
    use std::sync::atomic::Ordering::Relaxed;
    let s = State::new("keep");
    let why = s.say("create Ana --kind person --keep chip").unwrap_err();
    assert_eq!(why, "no chip");
    let said = s.say("create Ana --kind person").unwrap();
    assert!(said.contains("software key") && said.contains("\n  a software key: no chip"));
    s.keys.works.store(true, Relaxed);
    let said = s.say("create Ben --kind person").unwrap();
    assert!(
        said.contains(", key in the security chip\n") && !said.contains("no chip"),
        "{said}"
    );
    let orch = "create orch --kind orchestrator --model m";
    s.say(&format!("{orch} --keep software")).unwrap();
    let keeping = |name: &str| {
        let book = s.book();
        book.all[book.named(name).unwrap()].held.keeping.clone()
    };
    assert_eq!(keeping("orch"), "software");
    s.say("rotate orch").unwrap();
    assert_eq!(keeping("orch"), "chip");
    // The machine made its own key before anybody was asked.
    assert_eq!(keeping("machine"), "software");
    // Again and again: while it has two keys, the known one signs.
    for _ in 0..12 {
        s.say("rotate machine --keep chip").unwrap();
    }
    assert_eq!(s.keys.machine().unwrap().keeping, "chip");
    s.run("r", "small", None);
    s.decide("Ana", STRIKE, "r").unwrap();

    // Each key by name, fingerprint, where it is and as what, and whether it
    // still signs.
    let list = s.say("list").unwrap();
    let ben = s.book().all[s.book().named("Ben").unwrap()].clone();
    assert!(list.contains("Ben  (person)\n"), "{list}");
    assert!(
        list.contains(&format!(
            "  {}  Ed25519, key in the security chip as \"Aeon Ben\", in this account\n",
            ben.fingerprint
        )),
        "{list}"
    );
    assert_eq!(list.matches("; active").count(), 4, "{list}");
    assert_eq!(list.matches("; retired at number").count(), 13, "{list}");

    let said = cli::look(&s.root, &*s.keys, false).unwrap();
    assert!(said.starts_with("security chip: TPM 2.0, ready"), "{said}");
    let doc: Value = serde_json::from_str(&cli::look(&s.root, &*s.keys, true).unwrap()).unwrap();
    assert_eq!(doc["chip"]["state"], "ready");
}

/// A key that needs the prompt of Windows is named, with the month and the
/// way out, until it is moved. What it signed stays good.
#[test]
fn a_key_with_the_prompt_of_windows_is_named_until_it_is_moved() {
    let s = State::begun("prompt");
    let json = |words: &[&str]| -> Value {
        let words: Vec<_> = words.iter().map(|w| (*w).to_owned()).collect();
        serde_json::from_str(&cli::run(&s.root, &*s.keys, &words, true).unwrap()).unwrap()
    };
    let doctor = || cli::look(&s.root, &*s.keys, false).unwrap();
    let quiet = doctor();
    assert!(!s.say("list").unwrap().contains("2027") && !quiet.contains("2027"));
    let old = s.book().all[s.book().named("Ana").unwrap()].held.clone();
    s.keys.made_with_prompt(&old.key);
    s.run("r", "small", None);
    s.decide("Ana", STRIKE, "r").unwrap();

    let how = "before April 2027: Windows removes the prompt that it needs, and nobody can open \
               it after that. aeon identity rotate \"Ana\" makes the new one in the chip";
    let list = s.say("list").unwrap();
    assert_eq!(list.matches("move this key").count(), 1, "{list}");
    let (_, of_ana) = list.split_once("Ana  (person, administrator)").unwrap();
    let (of_ana, _) = of_ana.split_once("orch  (").unwrap();
    assert!(
        of_ana.contains(&format!("\n  move this key {how}")),
        "{list}"
    );
    let print = old.key.fingerprint();
    let said = doctor();
    assert_eq!(
        said.strip_prefix(&*quiet).unwrap().lines().count(),
        2,
        "{said}"
    );
    assert!(
        said.contains(&format!("\nmove the key of Ana, {print}, {how}")),
        "{said}"
    );
    let ends = |doc: &Value| -> Vec<Value> {
        let all = doc["identities"].as_array().unwrap().iter();
        all.map(|i| i["move_before"].clone()).collect()
    };
    let doc = json(&["list"]);
    assert_eq!(
        ends(&doc).iter().filter(|e| **e == "2027-04").count(),
        1,
        "{doc}"
    );
    let look =
        || -> Value { serde_json::from_str(&cli::look(&s.root, &*s.keys, true).unwrap()).unwrap() };
    assert_eq!(
        look()["move"],
        json!([{"name": "Ana", "fingerprint": print, "move_before": "2027-04"}])
    );

    s.say("rotate Ana --keep software").unwrap();
    assert!(!s.keys.holds(&old));
    assert!(!s.say("list").unwrap().contains("2027"));
    assert!(ends(&json(&["list"])).iter().all(Value::is_null));
    assert_eq!(doctor(), quiet);
    assert_eq!(look()["move"], json!([]));
    // The old decision stands, and the new key decides.
    assert_eq!(s.left("r").unwrap(), "Ana (administrator)");
    s.decide("Ana", UNDO, "r").unwrap();
    assert_eq!(s.left("r"), None);
    let args = ["--root".into(), s.root.as_os_str().to_owned()];
    let (text, code) = crate::chain::verify(&args).unwrap();
    assert!(code == 0 && text.contains(" 0 refused"), "{text}");
}

/// The keys are files of their own: a chip that says nothing hides none.
#[test]
fn doctor_names_the_keys_when_the_chip_does_not_answer() {
    let s = State::begun("silent-chip");
    let ana = s.book().all[s.book().named("Ana").unwrap()].held.clone();
    s.keys.made_with_prompt(&ana.key);
    let says = |why| *s.keys.silent.lock().unwrap() = Some(why);
    says(crate::sign::keys::LATE);
    let said = cli::look(&s.root, &*s.keys, false).unwrap();
    let print = ana.key.fingerprint();
    assert!(
        said.starts_with(&format!(
            "security chip: no-answer\n  the security chip did not answer in time\n\
             --keep software makes a new key without asking the chip\n\
             move the key of Ana, {print}, before April 2027"
        )),
        "{said}"
    );
    says("its process did not start");
    let doc: Value = serde_json::from_str(&cli::look(&s.root, &*s.keys, true).unwrap()).unwrap();
    assert_eq!(
        doc["chip"],
        json!({"state": "no-answer", "version": null, "maker": null, "keys": null,
            "why": "its process did not start"})
    );
    assert_eq!(doc["move"][0]["fingerprint"], print);
}

/// Whoever has no key is told what helps: the first key where nobody has one,
/// then the recovery key.
#[test]
fn an_account_without_a_key_is_told_how_it_gets_one() {
    let s = State::new("no-person");
    let first = "this account has no key of a person: aeon identity create NAME --kind person";
    assert!(no_person(&s.book()).starts_with(first));
    let orch = "create orch --kind orchestrator --model m";
    let why = s.say(orch).unwrap_err();
    assert!(
        why.contains(&format!("vouches for it, and {first}")),
        "{why}"
    );
    s.say("create Ana --kind person").unwrap();
    let ana = s.book().all[s.book().named("Ana").unwrap()].held.clone();
    let said = no_person(&s.book());
    assert!(
        said.contains("If you are Ana, the administrator, and yours is lost, there is no recovery")
            && !said.contains("identity recover"),
        "{said}"
    );
    s.say("recovery --file away").unwrap();
    s.keys.withdraw(&ana).unwrap();
    let said = no_person(&s.book());
    assert!(
        said.contains("and yours is lost, aeon identity recover --file FILE makes a new one"),
        "{said}"
    );
    // Not the command that fails here again.
    let why = s.say(orch).unwrap_err();
    assert!(
        why.ends_with(&said) && !why.contains("identity create"),
        "{why}"
    );
}

/// A new account of Windows, or another computer, with the folder of the old
/// one: every key has its files there and none opens, the machine's neither.
/// What the manual says for that day has to work.
#[test]
fn the_recovery_key_helps_where_no_key_of_the_old_account_opens() {
    let s = State::begun("account-gone");
    s.run("r", "small", None);
    s.say("recovery --file away").unwrap();
    s.keys.shut();
    let strike = || {
        let args = json!({"run_ids": ["r"], "reason": "x"});
        crate::strike::screen(&s.root, STRIKE, args, &*s.keys)
    };
    let why = strike().unwrap_err().to_string();
    assert!(why.contains("opens only in another account"), "{why}");
    let said = s.say("recover --file away --keep software").unwrap();
    assert!(
        said.contains("got this key with the recovery key"),
        "{said}"
    );
    strike().unwrap();
    assert_eq!(s.left("r").unwrap(), "Ana (administrator)");
    // Also when a program of before left a line that nobody sealed yet.
    let beside = crate::store::ledger_dir(&s.root).join("beside.jsonl");
    fs::write(beside, "{}\n").unwrap();
    // Whatever is signed counts without the machine, which is retired last.
    s.say("rotate Ana --keep software").unwrap();
    s.say("retire orch").unwrap();
    s.say("create orch --kind orchestrator --model big-1")
        .unwrap();
    s.task("n", "small", "orch", None).unwrap();
    let dispute = ["n", "--reason", "x", "--by", "orch", "--root"].map(Into::into);
    let root = s.root.as_os_str().to_owned();
    crate::strike::dispute(dispute.into_iter().chain([root]).collect()).unwrap();
    assert_eq!(s.book().disputes["n"]["signed"], true);
    s.say("retire machine").unwrap();
    s.task("n2", "small", "orch", None).unwrap();
    s.say("vouch machine").unwrap();
    let book = s.book();
    let machine = &book.all[book.named("machine").unwrap()];
    assert!(machine.trusted() && s.keys.holds(&machine.held));
    let now = working_machine(&s.root, &*s.keys).unwrap();
    assert_eq!(now.fingerprint(), machine.fingerprint);
    assert!(book.refused.is_empty(), "{:?}", book.refused);
}

/// Without a machine that signs, a statement stands right after the record it
/// was made after: of several made at once only the first would count.
#[test]
fn several_runs_at_once_need_a_machine_that_signs() {
    let s = State::begun("batch-shut");
    s.run("a", "small", None);
    s.run("b", "small", None);
    let strike = || {
        let args = json!({"run_ids": ["a", "b"], "reason": "x"});
        crate::strike::screen(&s.root, STRIKE, args, &*s.keys)
    };
    s.keys.shut_machine();
    let before = s.lines();
    let why = strike().unwrap_err().to_string();
    assert!(
        why.starts_with("nothing was written")
            && why.contains("only one run can be decided at a time. If it stays so, aeon identity retire machine"),
        "{why}"
    );
    assert_eq!(s.lines(), before);
    assert!(s.keys.questions().is_empty(), "nobody is asked for nothing");
    s.say("retire machine").unwrap();
    strike().unwrap();
    assert!(s.left("a").is_some() && s.left("b").is_some());
    // One that is late once signs all the same.
    s.keys.questions();
    *s.keys.stumbles.lock().unwrap() = 1;
    assert!(working_machine(&s.root, &*s.keys).is_some());
    assert_eq!(*s.keys.stumbles.lock().unwrap(), 0);
    assert!(s.book().refused.is_empty());
}

/// The same before anybody has an identity: the first decision counts.
#[test]
fn the_first_person_needs_no_machine_that_signs() {
    let s = State::new("first-shut");
    s.run("r", "small", None);
    machine(&s.root, &*s.keys).unwrap();
    s.keys.shut();
    assert!(working_machine(&s.root, &*s.keys).is_none());
    first_person(&s.root, &*s.keys).unwrap().unwrap();
    let args = json!({"run_ids": ["r"], "reason": "x"});
    crate::strike::screen(&s.root, STRIKE, args, &*s.keys).unwrap();
    assert!(s.left("r").unwrap().ends_with("(administrator)"));
    assert!(s.book().refused.is_empty());
}

/// A retired key needs no other place, also where its files are still there.
/// Where the ledger can't be read nobody knows, and it is named.
#[test]
fn a_retired_key_is_not_to_be_moved() {
    let s = State::begun("prompt-retired");
    let secret = SigningKey::from_bytes(&[4; 32]);
    let key = Public::Ed25519(secret.verifying_key());
    let file = s.root.join("key.pub");
    fs::write(&file, key.line()).unwrap();
    let add = ["add", "Ben", "--public-key", file.to_str().unwrap()].map(str::to_owned);
    cli::run(&s.root, &*s.keys, &add, false).unwrap();
    s.keys.insert(secret, true);
    s.keys.made_with_prompt(&key);
    let doctor = || cli::look(&s.root, &*s.keys, false).unwrap();
    assert!(s.say("list").unwrap().contains("2027") && doctor().contains("2027"));
    s.say("retire Ben").unwrap();
    s.keys.insert(SigningKey::from_bytes(&[4; 32]), true);
    s.keys.made_with_prompt(&key);
    assert!(!s.say("list").unwrap().contains("2027") && !doctor().contains("2027"));
    let records = s.root.join(Log::Records.name());
    fs::remove_file(&records).unwrap();
    fs::create_dir(&records).unwrap();
    assert!(s.say("list").is_err() && doctor().contains("2027"));
    // Then the name is only what the key's note says.
    let first = Map::from_iter([("kind".to_owned(), "person".into())]);
    let odd = s.made("O\u{1b}[2J", true, first);
    let odd = Public::parse(odd["key"].as_str().unwrap()).unwrap();
    s.keys.made_with_prompt(&odd);
    assert!(doctor().contains("the key of O [2J, SHA256:"));
}

/// The view has the keyboard: it makes no first key that is typed.
#[test]
fn a_first_key_with_a_passphrase_is_asked_for_on_the_terminal() {
    use std::sync::atomic::Ordering::Relaxed;
    let s = State::new("first-terminal");
    let why = || on_terminal(&s.root, &*s.keys);
    let asks = || why().is_some();
    let first = why().unwrap();
    assert!(first.starts_with("nobody has a key here yet"), "{first}");
    s.keys.works.store(true, Relaxed);
    assert_eq!(asks(), cfg!(not(windows)), "Windows asks for one in it");
    s.keys.works.store(false, Relaxed);
    s.say("create Ana --kind person").unwrap();
    assert!(!asks(), "as the key itself says");
    s.keys.terminal(true);
    assert!(
        why()
            .unwrap()
            .starts_with("your key asks for its passphrase")
    );
    // One of another account: no key is made for this one.
    let ana = s.book().all[s.book().named("Ana").unwrap()].held.clone();
    s.keys.withdraw(&ana).unwrap();
    assert!(!asks());
}

#[test]
fn a_persons_own_key_is_named_in_the_same_way() {
    let s = State::new("keep-own");
    let file = s.root.join("own.pub");
    let key = Public::Ed25519(SigningKey::from_bytes(&[8; 32]).verifying_key());
    fs::write(&file, key.line()).unwrap();
    s.say("create Ana --kind person").unwrap();
    let mut words: Vec<_> = "create far --kind person --keep own --public-key"
        .split(' ')
        .map(str::to_owned)
        .collect();
    words.push(file.to_str().unwrap().into());
    let said = cli::run(&s.root, &*s.keys, &words, false).unwrap();
    assert!(
        said.contains("own SSH key") && said.contains("vouched for by Ana"),
        "{said}"
    );
}

#[test]
fn two_keys_do_not_have_one_name() {
    let s = State::begun("one-name");
    let file = s.root.join("key.pub");
    let key = Public::Ed25519(SigningKey::from_bytes(&[8; 32]).verifying_key());
    fs::write(&file, key.line()).unwrap();
    for name in ["Ana", "ana", "ORCH"] {
        for words in [
            format!("create {name} --kind person"),
            format!("add {name} --public-key {}", file.display())
                .replace(' ', "~")
                .replacen('~', " ", 3),
        ] {
            let why = s.say(&words).unwrap_err();
            assert!(why.contains("has an identity already: two keys"), "{why}");
        }
    }
    // One that signs no more leaves its name free, and is told apart.
    s.say("retire orch").unwrap();
    s.say("create orch --kind person").unwrap();
}

/// Of several persons of one account the settings say who decides.
#[test]
fn the_settings_say_whose_key_signs_and_where_a_new_one_is_made() {
    let state = State::begun("settings");
    state.say("create Ben --kind person").unwrap();
    let home = crate::scratch::test_dir("identity-settings");
    let trial = |text: &str| crate::settings::tests::trial(&home, text);
    let who = |kind, name| {
        let book = state.book();
        let at = mine(&book, &*state.keys, kind, name)?;
        Some(book.all[at].name.clone())
    };
    assert_eq!(who(Kind::Person, None).as_deref(), Some("Ana"));
    let made = trial("[identity]\nname = Ben");
    assert_eq!(who(Kind::Person, None).as_deref(), Some("Ben"));
    assert_eq!(who(Kind::Person, Some("Ana")).as_deref(), Some("Ana"));
    assert_eq!(who(Kind::Orchestrator, None).as_deref(), Some("orch"));
    drop(made);
    let made = trial("[identity]\nkeep = software");
    assert!(
        state
            .say("create Cleo --kind person")
            .unwrap()
            .contains("software key")
    );
    let kept = |kind, passphrase, asked| super::act::keep(kind, passphrase, asked);
    assert_eq!(kept(Kind::Person, false, None), Ok(Some("software")));
    assert_eq!(kept(Kind::Person, false, Some("chip")), Ok(Some("chip")));
    assert_eq!(kept(Kind::Person, true, None), Ok(None));
    assert_eq!(kept(Kind::Orchestrator, false, None), Ok(None));
    drop(made);
    // One who is not here is told, and no other key signs instead.
    let _trial = trial("[identity]\nname = Dora\nkeep = own");
    assert_eq!(who(Kind::Person, None), None);
    let why = state.say("vouch orch").unwrap_err();
    assert!(
        why.contains("no key of Dora") && why.contains("identity.name"),
        "{why}"
    );
    let why = kept(Kind::Person, false, None).unwrap_err();
    assert!(why.contains("--public-key FILE"), "{why}");
}
