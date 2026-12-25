// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::chain::{Log, append};
use crate::run::control::testing::{Sign, pretend};
use crate::scratch::{Scratch, test_dir};
use crate::sign::fake::Fake;
use crate::strike::Strikes;
use std::sync::Arc;

const DAY: &str = "2026-12-23";

/// A made-up computer.
fn tower() -> Value {
    json!({"system": "Acme Tower 9", "board": "Acme B1", "bios": "1.2.3",
        "cpu": ["Chip 9"], "cores": 8, "threads": 16, "memory_gb": 64,
        "memory": ["32 GB MM-32", "32 GB MM-32"], "gpus": ["Pixel 5"],
        "disks": ["Fast SSD 2000 GB"], "nics": ["Net 10"], "os": "Some OS 11"})
}

fn with(part: &str, value: Value) -> Value {
    let mut all = tower();
    all[part] = value;
    all
}

fn new(name: &str) -> (Scratch, Arc<Fake>) {
    let root = test_dir(&format!("host-{name}"));
    let keys = Fake::of(&root);
    (root, keys)
}

#[test]
fn a_worker_says_nothing_about_a_host() {
    assert!(cli::by_the_owner(|| true).is_err());
    assert!(cli::by_the_owner(|| false).is_ok());
    // Where the runs above cannot be told, this counts as inside one.
    let root = test_dir("host-inside");
    std::fs::write(root.join("pause.json"), "damaged").unwrap();
    let ask = |words: &[&str]| {
        let words = words.iter().map(std::ffi::OsString::from);
        cli::execute(
            words
                .chain(["--root".into(), root.as_path().into()])
                .collect(),
        )
    };
    {
        let _inside = pretend(Sign::Look);
        assert!(ask(&["list"]).is_ok());
        let why = ask(&["import", "no-such-file"]).unwrap_err();
        assert!(why.contains("inside a run of Aeon"), "{why}");
    }
    // The owner is told what is wrong with the words themselves, and names it.
    std::fs::remove_file(root.join("pause.json")).unwrap();
    let why = ask(&["import", "no-such-file"]).unwrap_err();
    assert!(why.starts_with("no-such-file: "), "{why}");
    assert_eq!(ask(&["name"]).unwrap_err(), crate::WRONG_WORDS);
    for id in ["Test-Desk", "Test-Tower"] {
        let said = ask(&["name", id, "--json"]).unwrap();
        let doc: Value = serde_json::from_str(&said).unwrap();
        assert_eq!((&doc["id"], &doc["here"]), (&json!(id), &json!(true)));
    }
}

fn hosts(root: &Path) -> Hosts {
    let book = Book::load(root, false).unwrap();
    let refused: Vec<_> = book.refused.iter().map(|r| r.say()).collect();
    assert!(refused.is_empty(), "{refused:?}");
    book.hosts
}

fn revisions(root: &Path) -> Vec<u64> {
    let hosts = hosts(root);
    let own = hosts.own().expect("a host");
    own.revisions.iter().map(|r| r.rev).collect()
}

fn records(root: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(crate::store::records_file(root)).unwrap();
    let lines = text.lines().map(serde_json::from_str);
    lines.collect::<Result<_, _>>().unwrap()
}

fn add(root: &Path, event: Value) {
    let Value::Object(event) = event else {
        panic!("no object")
    };
    append(root, Log::Records, event).unwrap();
}

/// A run that ended: its two records.
fn run(root: &Path, id: &str, host: Option<&str>) {
    for (event, ts) in [
        ("start", "2026-12-20T10:00:00Z"),
        ("end", "2026-12-20T10:05:00Z"),
    ] {
        let mut e = json!({"event": event, "run_id": id, "agent": "Codex", "model": "m",
            "role": "coder", "ts": ts, "exit": 0});
        if let Some(host) = host {
            e[ID] = host.into();
        }
        add(root, e);
    }
    let mut e = json!({"event": "outcome", "run_id": id, "agent": "Codex", "model": "m",
        "role": "coder", "result": "landed", "ts": "2026-12-20T11:00:00Z"});
    if let Some(host) = host {
        e[ID] = host.into();
    }
    add(root, e);
}

fn verified(root: &Path) -> Value {
    let args = ["--json", "--root"].map(Into::into).into_iter();
    let args: Vec<_> = args.chain([root.as_os_str().to_owned()]).collect();
    let (text, code) = crate::chain::verify(&args).unwrap();
    assert_eq!(code, 0, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_changed_part_makes_the_next_revision_once_a_day() {
    let (root, keys) = new("revisions");
    let look = |day: &str, parts: Value| look(&root, &*keys, day, || parts).unwrap();
    look(DAY, tower());
    let own = hosts(&root).own().unwrap().clone();
    assert!(own.name().starts_with("host-"), "{}", own.name());
    assert_eq!(own.revisions[0].hardware, tower());
    assert_eq!(current(&root), Some(format!("{}#1", own.name())));
    // The same day nobody looks again.
    look(DAY, with("gpus", json!(["Pixel 6"])));
    assert_eq!(revisions(&root), [1]);
    look("2026-12-24", tower());
    assert_eq!(revisions(&root), [1]);
    // What can't be read now has not changed, nor has what the system keeps.
    look("2026-12-25", with("memory", Value::Null));
    look("2026-12-26", with("memory_gb", json!(63)));
    assert_eq!(revisions(&root), [1]);
    look("2026-12-27", with("gpus", json!(["Pixel 6"])));
    assert_eq!(revisions(&root), [1, 2]);
    assert_eq!(current(&root), Some(format!("{}#2", own.name())));
    // The old part is back: that is a change, too.
    look("2026-12-28", tower());
    assert_eq!(revisions(&root), [1, 2, 3]);
    // A part that was unknown is compared with what was known before.
    look("2026-12-29", with("disks", json!(["Fast SSD 4000 GB"])));
    let mut unknown = tower();
    (unknown["disks"], unknown["bios"]) = (Value::Null, json!("1.3"));
    look("2026-12-30", unknown);
    look("2026-12-31", with("bios", json!("1.3")));
    assert_eq!(revisions(&root), [1, 2, 3, 4, 5, 6]);
    verified(&root);
}

#[test]
fn a_lost_note_is_made_again_from_the_ledger() {
    let (root, keys) = new("note");
    look(&root, &*keys, DAY, tower).unwrap();
    let was = current(&root);
    std::fs::remove_file(note_file(&root)).unwrap();
    assert_eq!(current(&root), None);
    look(&root, &*keys, DAY, tower).unwrap();
    assert_eq!((current(&root), revisions(&root)), (was, vec![1]));
    // And the other way round: a ledger that is gone has no host.
    std::fs::remove_dir_all(crate::store::ledger_dir(&root)).unwrap();
    std::fs::remove_file(root.join("chain.json")).unwrap();
    look(&root, &*keys, DAY, tower).unwrap();
    assert_eq!(revisions(&root), [1]);
}

#[test]
fn two_systems_in_one_state_dir_are_one_host() {
    let (root, keys) = new("two");
    look(&root, &*keys, DAY, tower).unwrap();
    let id = hosts(&root).own().unwrap().name().to_owned();
    // The other one sees the computer in its own way.
    add(
        &root,
        json!({"event": EVENT, "host": id, "rev": 2, "family": "other", "ts": "2026-12-23T01:00:00Z",
            "hardware": with("os", json!("Other OS")), ID: format!("{id}#2")}),
    );
    look(&root, &*keys, "2026-12-24", tower).unwrap();
    assert_eq!(revisions(&root), [1, 2]);
    assert_eq!(current(&root), Some(format!("{id}#1")));
}

#[test]
fn every_record_names_the_host_and_one_from_elsewhere_keeps_its_own() {
    let (root, keys) = new("records");
    look(&root, &*keys, DAY, tower).unwrap();
    let here = current(&root).unwrap();
    add(&root, json!({"event": "note", "run_id": "r1"}));
    add(&root, json!({"event": "note", "run_id": "r2", ID: "far#4"}));
    let all = records(&root);
    let last: Vec<_> = all.iter().map(|e| e[ID].as_str()).collect();
    // The first one begins the chain and stands before the host.
    assert_eq!(last, [None, Some(&*here), Some(&*here), Some("far#4")]);
    let event = json!({"specversion": "1.0", "id": "a", "type": "x", "source": "/x"});
    crate::chain::append_value(&root, Log::Events, &event).unwrap();
    let text = std::fs::read_to_string(root.join("events.jsonl")).unwrap();
    let event: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(event[LOG_ID], here.as_str());
    assert_eq!(event[ID], Value::Null, "no name of a CloudEvent");
    assert_eq!(verified(&root)["no_host"], 0);
}

#[test]
fn a_run_of_aeon_keeps_the_host_of_its_events() {
    let (root, keys) = new("events");
    look(&root, &*keys, DAY, tower).unwrap();
    let event = json!({"specversion": "1.0", "id": "r1-1", "source": "/aeon/run/r1",
        "type": crate::protocol::a2a::STATUS_TYPE, "time": "2026-12-23T10:00:00Z",
        "lmtask": "T1", "lmrun": "r1", "lmagent": "Codex",
        "data": {"status": {"state": "TASK_STATE_SUBMITTED"}}});
    crate::chain::append_value(&root, Log::Events, &event).unwrap();
    let mut rows = Vec::new();
    crate::ledger::own::add_records(&mut rows, &root);
    assert_eq!(rows[0][ID], current(&root).unwrap());
}

#[test]
fn a_correction_does_not_move_a_run_to_another_host() {
    let lines = [
        json!({"event": "end", "run_id": "r", "exit": 1, ID: "mac#1"}),
        json!({"event": "correction", "run_id": "r", "exit": 0, ID: "desk#1"}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let ledger = crate::ledger::read(text.as_bytes()).unwrap();
    assert_eq!(ledger.runs["r"]["end"][ID], "mac#1");
    assert_eq!(ledger.runs["r"]["end"]["exit"], 0);
}

#[test]
fn the_owner_can_say_that_earlier_records_are_of_this_host() {
    let (root, keys) = new("claim");
    assert!(
        cli::claim(&root, &*keys)
            .unwrap_err()
            .contains("no host yet")
    );
    run(&root, "old", None);
    look(&root, &*keys, DAY, tower).unwrap();
    // An older Aeon writes beside this one.
    std::fs::remove_file(note_file(&root)).unwrap();
    run(&root, "beside", None);
    look(&root, &*keys, DAY, tower).unwrap();
    run(&root, "new", None);
    let of = |id| say(Strikes::load(&root).unwrap().host(id).unwrap());
    assert_eq!((of("old"), of("beside")), (NONE.into(), NONE.into()));
    let name = hosts(&root).own().unwrap().name().to_owned();
    let doc = cli::claim(&root, &*keys).unwrap();
    // The start of the chain and the three records of the run.
    assert_eq!(
        (&doc["earlier"]["to"], &doc["earlier"]["by"]),
        (&json!(4), &Value::Null)
    );
    assert_eq!(of("old"), format!("{name} (stated later)"));
    assert_eq!((of("beside"), of("new")), (NONE.into(), name));
    assert_eq!(verified(&root)["no_host"], 6);
    // It never speaks for what names a host itself.
    let event = json!({"event": EVENT, "op": CLAIM, "to": 100, "ts": "2026-12-23T00:00:00Z"});
    add(&root, event);
    let refused = Book::load(&root, false).unwrap().refused;
    assert!(
        refused[0].why.contains("name a host themselves"),
        "{refused:?}"
    );
    assert_eq!(of("beside"), NONE);
}

#[test]
fn once_there_is_an_administrator_only_they_claim() {
    let (root, keys) = new("claim-signed");
    run(&root, "old", None);
    look(&root, &*keys, DAY, tower).unwrap();
    identity::first_person(&root, &*keys).unwrap();
    // Nobody signed it.
    let event = json!({"event": EVENT, "op": CLAIM, "to": 1, "ts": "2026-12-23T00:00:00Z"});
    add(&root, event);
    let book = Book::load(&root, false).unwrap();
    assert!(
        book.refused[0].why.contains("not signed"),
        "{:?}",
        book.refused
    );
    assert!(book.hosts.claim.is_none());
    keys.questions();
    // Also where the machine's key opens no more.
    keys.shut_machine();
    let doc = cli::claim(&root, &*keys).unwrap();
    assert!(doc["earlier"]["by"].is_string(), "{doc}");
    let asked = keys.questions();
    assert!(
        asked[0].contains("say that this host made the earlier records"),
        "{asked:?}"
    );
    // Another person is not asked, and nothing is written.
    let words = ["create", "Ben", "--kind", "person", "--root"].map(Into::into);
    let words = words.into_iter().chain([root.as_os_str().to_owned()]);
    identity::execute(words.collect()).unwrap();
    let book = Book::load(&root, false).unwrap();
    let (_, admin) = book.persons().find(|(_, p)| p.admin).unwrap();
    keys.withdraw(&admin.held).unwrap();
    let count = records(&root).len();
    let err = cli::claim(&root, &*keys).unwrap_err();
    assert!(err.contains("only the administrator"), "{err}");
    assert_eq!(records(&root).len(), count);
}

#[test]
fn the_machines_key_and_the_host_are_one() {
    // The host first: the new key names it in its first word.
    let (root, keys) = new("key-later");
    look(&root, &*keys, DAY, tower).unwrap();
    let machine = identity::machine(&root, &*keys).unwrap();
    let own = |root: &Path| cli::show(root, None).unwrap();
    assert_eq!(own(&root)["machine"], machine.fingerprint());
    assert_eq!(own(&root)["revisions"][0]["signed"], false);
    // Then the key signs the next revision.
    let parts = || with("gpus", json!(["Pixel 6"]));
    look(&root, &*keys, "2026-12-24", parts).unwrap();
    assert_eq!(own(&root)["revisions"][1]["signed"], true);
    // The key first: it signs the host.
    let (root, keys) = new("key-first");
    let machine = identity::machine(&root, &*keys).unwrap();
    look(&root, &*keys, DAY, tower).unwrap();
    assert_eq!(own(&root)["machine"], machine.fingerprint());
    assert_eq!(own(&root)["revisions"][0]["signed"], true);
}

#[test]
fn a_machine_does_not_sign_for_another_host() {
    let (root, keys) = new("foreign");
    let machine = identity::machine(&root, &*keys).unwrap();
    look(&root, &*keys, DAY, tower).unwrap();
    cli::import(&root, &line("far", 1, &tower())).unwrap();
    let end = |id: &str, host: &str| {
        let e = json!({"event": "end", "run_id": id, "agent": "Codex", "exit": 0, ID: host});
        let Value::Object(e) = e else { panic!() };
        crate::store::record::append_signed(&root, e, Some(&machine)).unwrap();
    };
    end("mine", &current(&root).unwrap());
    let audit = identity::audit(&root).unwrap().unwrap();
    assert!(audit.refused.is_empty(), "{:?}", audit.refused);
    end("theirs", "far#1");
    let audit = identity::audit(&root).unwrap().unwrap();
    let [refused] = &audit.refused[..] else {
        panic!("{:?}", audit.refused)
    };
    assert_eq!(refused.run.as_deref(), Some("theirs"));
    assert!(refused.why.contains("names the host far"), "{refused:?}");
}

#[test]
fn a_changed_host_record_is_refused() {
    let (root, keys) = new("tampered");
    identity::machine(&root, &*keys).unwrap();
    look(&root, &*keys, DAY, tower).unwrap();
    let mut rows = crate::strike::rows(&root).unwrap();
    let host = rows.iter_mut().find(|e| e["event"] == EVENT).unwrap();
    host["hardware"]["cores"] = json!(64);
    let marks = identity::Marks::read(&root, false).unwrap();
    let book = Book::read(&rows, marks).0;
    assert!(book.hosts.own().is_none());
    assert_eq!(book.refused.len(), 1);
}

#[test]
fn a_host_gets_the_id_of_its_owners_choice() {
    let (root, keys) = new("name");
    let name = |id, same| cli::name(&root, &*keys, Rename { id, same }, tower);
    // On a new state dir it is the first one.
    let doc = name("desk", false).unwrap();
    assert_eq!(
        (&doc["id"], doc["revisions"][0]["rev"].as_u64()),
        (&json!("desk"), Some(1))
    );
    run(&root, "r", None);
    let doc = name("tower", false).unwrap();
    assert_eq!(doc["names"], json!(["desk", "tower"]));
    assert_eq!(
        (current(&root), revisions(&root)),
        (Some("tower#2".into()), vec![1, 2])
    );
    run(&root, "later", None);
    let all = records(&root);
    let end = all.iter().find(|e| e["run_id"] == "later").unwrap();
    assert_eq!(end[ID], "tower#2");
    // A record keeps the old ID, and is shown with the new one.
    let end = all.iter().find(|e| e["run_id"] == "r").unwrap();
    assert_eq!(end[ID], "desk#1");
    assert_eq!(
        say(Strikes::load(&root).unwrap().host("r").unwrap()),
        "tower"
    );
    name("tower", false).unwrap();
    assert_eq!(revisions(&root), [1, 2], "it has that name");
    assert_eq!(cli::show(&root, Some("desk")).unwrap()["id"], "tower");
    assert!(name("far", true).unwrap_err().contains("no other host"));
}

#[test]
fn the_names_of_the_computer_and_its_user_are_no_id() {
    let here = ["MY-PC".to_owned(), "ana".to_owned()];
    assert_eq!(cli::own_id("desk-1", &here), Ok("desk-1"));
    for id in ["my-pc", "Ana"] {
        assert!(
            cli::own_id(id, &here)
                .unwrap_err()
                .contains("does not keep"),
            "{id}"
        );
    }
    for id in ["", "a b", "a#1", "-a", "ä", &"a".repeat(65)] {
        assert!(cli::own_id(id, &here).is_err(), "{id}");
    }
}

fn line(host: &str, rev: u64, hardware: &Value) -> String {
    json!({"ts": "2026-12-22T08:00:00Z", "event": "host", "host": host, "rev": rev,
        "hardware": hardware})
    .to_string()
}

#[test]
fn hosts_of_other_computers_are_brought_in() {
    let (root, keys) = new("import");
    look(&root, &*keys, DAY, tower).unwrap();
    let mut second = tower();
    second["serial"] = json!("X1");
    second["cores"] = json!(12);
    second.as_object_mut().unwrap().remove("nics");
    let mut noted: Value = serde_json::from_str(&line("far", 2, &second)).unwrap();
    noted["note"] = json!("the big one");
    let lines = format!("{}\n\n{noted}\n", line("far", 1, &tower()));
    let doc = cli::import(&root, &lines).unwrap();
    assert_eq!(
        doc,
        json!({"brought_in": 2, "known": 0, "dropped": ["note", "serial"]})
    );
    let text = std::fs::read_to_string(crate::store::records_file(&root)).unwrap();
    assert!(!text.contains("X1") && !text.contains("big one"), "{text}");
    let far = cli::show(&root, Some("far")).unwrap();
    assert_eq!(
        (&far["here"], &far["machine"]),
        (&json!(false), &Value::Null)
    );
    assert_eq!(far["revisions"][1]["hardware"]["cores"], 12);
    assert_eq!(far["revisions"][1]["ts"], "2026-12-22T08:00:00Z");
    assert!(far["revisions"][1]["hardware"]["missing"]["nics"].is_string());
    let own = hosts(&root).own().unwrap().clone();
    assert_ne!(own.name(), "far");
    // A second time there is nothing new.
    assert_eq!(cli::import(&root, &lines).unwrap()["known"], 2);
    let count = records(&root).len();
    // One bad line keeps all out.
    let good = line("near", 1, &tower());
    for (bad, why) in [
        (line("far", 1, &second), "revision 1 already"),
        (line(own.name(), 9, &tower()), "is this computer"),
        (line("a b", 1, &tower()), "no ID"),
        (line("c", 0, &tower()), "no revision"),
        (
            line("c", 1, &with("nics", json!(["Net 02:00:5e:10:20:30"]))),
            "nics has a serial",
        ),
        (
            line("c", 1, &with("system", json!("Acme 10.0.0.7"))),
            "system has a serial",
        ),
        (
            line("c", 1, &with("disks", json!(["Fast S/N 123"]))),
            "disks has a serial",
        ),
        (
            line("c", 1, &with("cores", json!("8"))),
            "cores has another form",
        ),
        ("{\"event\":\"end\"}".into(), "event"),
    ] {
        let err = cli::import(&root, &format!("{good}\n{bad}")).unwrap_err();
        assert!(err.starts_with("line 2: ") && err.contains(why), "{err}");
    }
    assert_eq!(records(&root).len(), count);
}

#[test]
fn a_host_that_was_brought_in_can_turn_out_to_be_this_one() {
    let (root, keys) = new("same");
    look(&root, &*keys, DAY, tower).unwrap();
    identity::machine(&root, &*keys).unwrap();
    cli::import(&root, &line("desk", 1, &tower())).unwrap();
    run(&root, "far", Some("desk#1"));
    let name = |same| cli::name(&root, &*keys, Rename { id: "desk", same }, tower);
    assert!(name(false).unwrap_err().contains("--same"));
    let doc = name(true).unwrap();
    assert_eq!((&doc["id"], &doc["here"]), (&json!("desk"), &json!(true)));
    assert_eq!(current(&root), Some("desk#2".into()));
    assert!(doc["machine"].is_string());
    assert_eq!(
        cli::list(&root).unwrap()["hosts"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        say(Strikes::load(&root).unwrap().host("far").unwrap()),
        "desk"
    );
    // The next change goes on from there.
    let parts = || with("bios", json!("9"));
    look(&root, &*keys, "2999-01-01", parts).unwrap();
    assert_eq!(current(&root), Some("desk#3".into()));
}

/// A state dir with runs of two hosts and of none.
fn mixed(name: &str) -> (Scratch, Arc<Fake>) {
    let (root, keys) = new(name);
    run(&root, "none", None);
    cli::name(
        &root,
        &*keys,
        Rename {
            id: "desk",
            same: false,
        },
        tower,
    )
    .unwrap();
    for n in 0..3 {
        run(&root, &format!("desk-{n}"), None);
    }
    cli::import(&root, &line("far", 1, &tower())).unwrap();
    for n in 0..2 {
        run(&root, &format!("far-{n}"), Some("far#1"));
    }
    (root, keys)
}

fn rating(root: &Path, of: crate::report::Of, json: bool) -> String {
    let asked = crate::report::Invocation::Rating {
        root: root.to_owned(),
        agent: None,
        role: None,
        history: false,
        json,
        of,
    };
    crate::report::execute(&asked).unwrap()
}

#[test]
fn a_report_is_of_one_host_or_says_that_it_is_of_several() {
    use crate::report::Of;
    let (root, keys) = mixed("reports");
    let tasks = |doc: &Value| doc["ratings"][0]["work"]["tasks"].clone();
    let read = |of| serde_json::from_str::<Value>(&rating(&root, of, true)).unwrap();
    let all = read(Of::All);
    assert_eq!(tasks(&all), 6);
    assert_eq!(
        all["hosts"]["results"],
        json!({"desk": 3, "far": 2, NONE: 1})
    );
    assert!(rating(&root, Of::All, false).contains("several computers together"));
    for (host, n) in [("desk", 3), ("far#1", 2), (NONE, 1)] {
        let doc = read(Of::Host(host.into()));
        assert_eq!((tasks(&doc), &doc["host"]), (json!(n), &json!(host)));
        assert_eq!(doc["left_out"]["runs"], 6 - n);
        assert!(doc.get("hosts").is_none());
    }
    let each = read(Of::Each);
    let names: Vec<_> = each["hosts"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["desk", "far", NONE]);
    assert_eq!(tasks(&each["hosts"]["far"]), 2);
    let text = rating(&root, Of::Each, false);
    assert!(text.contains("Host far\n") && text.contains("only results of the host far"));
    let nobody = super::with(&root, Some("nobody"), || Ok(()));
    assert!(nobody.unwrap_err().contains("hosts: desk, far"));
    assert!(only().is_none(), "nothing is left of it");
    // The owner's word puts the oldest with the others of its host.
    cli::claim(&root, &*keys).unwrap();
    assert_eq!(tasks(&read(Of::Host("desk".into()))), 4);
    assert_eq!(read(Of::All)["hosts"]["results"]["desk (stated later)"], 1);
}

#[test]
fn profile_and_the_stored_reports_take_a_host() {
    let (root, _) = mixed("profile");
    let profile = |more: &[&str]| {
        let mut args: Vec<std::ffi::OsString> = vec!["--json".into(), "--root".into()];
        args.push(root.as_os_str().to_owned());
        args.extend(more.iter().map(Into::into));
        serde_json::from_str::<Value>(&crate::profile::execute(args).unwrap()).unwrap()
    };
    let runs = |doc: &Value| doc["profiles"][0]["work"]["overall"]["n"].clone();
    assert_eq!(runs(&profile(&[])), 6);
    assert_eq!(runs(&profile(&["--host", "far"])), 2);
    assert_eq!(runs(&profile(&["--by-host"])["hosts"]["desk"]), 3);
    crate::ledger::cost::build(&root).unwrap();
    let ledger = |host| {
        let read = || crate::report::render("ledger", &root, None, crate::report::Format::Json);
        let doc = super::with(&root, host, read).unwrap();
        serde_json::from_str::<Value>(&doc).unwrap()["agents"][0]["landings"].clone()
    };
    assert_eq!((ledger(None), ledger(Some("far"))), (json!(6), json!(2)));
}

#[test]
fn runs_that_only_the_database_holds_name_no_host() {
    let (root, _) = mixed("database");
    crate::ledger::cost::build(&root).unwrap();
    let db = crate::store::ledger_db(&root);
    let conn = rusqlite::Connection::open(db).unwrap();
    let sql =
        "INSERT INTO dispatch (run_id, agent, sent) VALUES ('gone','Codex','2026-01-01T00:00:00Z')";
    conn.execute(sql, []).unwrap();
    let left = || {
        let doc = Strikes::load(&root).unwrap().table(&conn);
        doc.unwrap();
        let sql = "SELECT count(*) FROM temp.struck_run WHERE run_id = 'gone'";
        let n: i64 = conn.query_row(sql, [], |r| r.get(0)).unwrap();
        conn.execute("DELETE FROM temp.struck_run", []).unwrap();
        Ok(n)
    };
    assert_eq!(left(), Ok(0));
    assert_eq!(super::with(&root, Some("far"), left), Ok(1));
    assert_eq!(super::with(&root, Some(NONE), left), Ok(0));
}

#[test]
fn a_benchmark_pass_is_of_the_host_it_names() {
    let (root, _) = mixed("bench");
    for (id, host) in [("bench-1", Some("far#1")), ("bench-2", None)] {
        let dir = crate::store::bench(&root).join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let doc = json!({"suite": "s", "role": "coder", "version": 1, "agent": "Grok", "model": "m",
            "trials": 1, "timestamp": 100, ID: host, "attempts": [
                {"run_id": format!("{id}-a"), "task": "t", "pass": true, "trial": 1}]});
        std::fs::write(dir.join("result.json"), doc.to_string()).unwrap();
    }
    assert_eq!(results(&root).unwrap()["far"], 3);
    let tests = |host| {
        let read = || {
            let doc = crate::bench::rating::read(&root, i64::MAX / 2, Some("Grok"), None, false);
            Ok(doc.unwrap()["ratings"][0]["test"]["tasks"].clone())
        };
        super::with(&root, host, read).unwrap()
    };
    assert_eq!((tests(None), tests(Some("far"))), (json!(2), json!(1)));
}

#[test]
fn a_run_is_of_the_host_that_ran_it() {
    let (root, _) = mixed("judged");
    add(
        &root,
        json!({"event": "verdict", "run_id": "far-0", "verdict": "done"}),
    );
    assert_eq!(records(&root).last().unwrap()[ID], "desk#1");
    assert_eq!(
        say(Strikes::load(&root).unwrap().host("far-0").unwrap()),
        "far"
    );
    let doc = crate::run::explain::explain(&root, "far-0").unwrap();
    assert_eq!(doc["host"], "far");
    assert!(crate::run::explain::text(&doc).contains("Made on: far"));
}

#[test]
fn a_host_is_written_by_its_own_command_only() {
    let (root, _) = new("command");
    let run = |event: Value| {
        let words = ["event".to_owned(), event.to_string()];
        crate::store::record::run(&root, &words)
    };
    let err = run(json!({"event": EVENT, "host": "a", "rev": 1})).unwrap_err();
    assert!(err.to_string().contains("use aeon host"), "{err}");
    let err = run(json!({"event": "note", "run_id": "r", ID: "my pc"})).unwrap_err();
    assert!(err.to_string().contains("ID#REVISION"), "{err}");
    run(json!({"event": "note", "run_id": "r", ID: "far#2"})).unwrap();
}

/// A computer that has no name in the ledger yet gets the one of the
/// settings, in the ledger that they speak of; one that has one keeps it.
#[test]
fn a_new_host_has_the_name_of_the_settings() {
    let home = test_dir("host-settings");
    let _trial = crate::settings::tests::trial(&home, "[ledger]\nfolder = ~\nhost = desk");
    let keys = Fake::of(&home);
    look(&home, &*keys, DAY, tower).unwrap();
    assert_eq!(hosts(&home).own().unwrap().name(), "desk");
    let (other, keys) = new("settings-other");
    look(&other, &*keys, DAY, tower).unwrap();
    assert!(hosts(&other).own().unwrap().name().starts_with("host-"));
}
