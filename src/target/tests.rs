// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::agents::usage::{Usage, rows};
use crate::run::control::testing::{Sign, pretend};
use crate::sign::keys::Item;
use crate::sign::{Purpose, system};
use crate::zone::tests::west;
use std::sync::Arc;

const NOW: &str = "2026-12-23T20:30:00Z";

fn time(s: &str) -> Time {
    s.parse().unwrap()
}

/// A state dir whose administrator is Ana, with the orchestrator `planner`.
struct State {
    root: crate::scratch::Scratch,
    keys: Arc<dyn Keys>,
    now: Time,
    inside: bool,
    owner: bool,
}

impl State {
    fn new(name: &str) -> Self {
        let root = crate::scratch::test_dir(&format!("target-{name}"));
        let keys = system(&root);
        Self {
            root,
            keys,
            now: time(NOW),
            inside: false,
            owner: true,
        }
    }

    fn begun(name: &str) -> Self {
        let state = Self::new(name);
        state.identity("create Ana --kind person");
        state.identity("create planner --kind orchestrator --model big-1");
        state
    }

    fn identity(&self, words: &str) {
        let mut args: Vec<OsString> = words.split(' ').map(Into::into).collect();
        args.extend(["--root".into(), self.root.as_os_str().to_owned()]);
        crate::identity::execute(args).unwrap();
    }

    fn told(&self, verb: &str, words: &[&str], input: &str) -> Option<Told> {
        let args = Args::parse(verb, words.iter().map(Into::into).collect())?;
        let home = self.root.join("home");
        let here = Here {
            root: &self.root,
            home: &home,
            keys: &*self.keys,
            now: self.now,
            at: &west,
            inside: &|| self.inside,
            owner: &|| self.owner,
            read: &|_| Ok(input.to_owned()),
        };
        here.run(verb, &args)
    }

    fn run(&self, verb: &str, words: &[&str], input: &str) -> String {
        let (text, why, code) = self.told(verb, words, input).unwrap();
        assert_eq!((code, why), (0, None), "{verb} {words:?}");
        text
    }

    /// The exit code and the reason of a command that changes nothing.
    fn refused(&self, verb: &str, words: &[&str], input: &str) -> (i32, String) {
        let before = self.records();
        let (_, why, code) = self.told(verb, words, input).unwrap();
        assert_eq!(self.records(), before, "{verb} {words:?} {input}");
        (code, why.unwrap_or_default())
    }

    fn records(&self) -> String {
        std::fs::read_to_string(crate::store::records_file(&self.root)).unwrap_or_default()
    }

    /// An envelope by `who` for `message`, signed after `change`.
    fn envelope(&self, who: &str, message: Value, change: impl FnOnce(&mut Value)) -> Value {
        let book = Book::load(&self.root, false).unwrap();
        let who = book.all.iter().rfind(|i| i.name == who).unwrap();
        let mut e = json!({"message": message, "signer": who.fingerprint,
            "chain": crate::chain::status(&self.root).id, "made": crate::clock::seconds(self.now),
            "until": crate::clock::seconds(self.now + Duration::hours(1)), "nonce": crate::chain::name()});
        change(&mut e);
        e["sig"] = self.signature(who, Purpose::Command, &e).into();
        e
    }

    fn signature(&self, who: &crate::identity::Identity, purpose: Purpose, e: &Value) -> String {
        let text = crate::canonical::text(e);
        let made = self.keys.sign(&who.held, &[Item { purpose, text }], None);
        made.unwrap().remove(0)
    }

    fn holds(&self) -> BTreeMap<String, Standing> {
        holding(
            &crate::history::storage::read_ledger_lossy(&self.root),
            self.now,
        )
    }
}

fn message() -> Value {
    json!({"kind": "target", "agent": "Claude", "ends": "2026-12-25T07:00:00Z", "use": 98,
        "why": "reset pressed then"})
}

#[test]
fn the_owner_sets_a_target_sees_it_and_takes_it_back() {
    let s = State::begun("owner");
    let none = "No target holds: every agent counts to its provider's reset";
    assert_eq!(s.run("target", &[], ""), none);
    let set = "Claude: 100% until Thu 2026-12-24 23:00 PST (UTC-08:00), set by machine: reset then";
    let by = ["claude", "--by", "2026-12-24 23:00", "--why", "reset then"];
    assert_eq!(s.run("target", &by, ""), set);
    assert_eq!(s.run("target", &[], ""), set);
    // The newest one counts.
    let second = ["Anthropic", "98.5%", "--by", "Thu 09:00", "--why", "sooner"];
    let said = s.run("target", &second, "");
    let new = "Claude: 98.5% until Thu 2026-12-24 09:00 PST (UTC-08:00), set by machine: sooner";
    assert_eq!(said, format!("{new} (was {})", &set[8..]));
    // The reports read the records on a way of their own.
    let records = crate::report::hourly::read_records(&s.root)
        .unwrap()
        .unwrap();
    let row = records.iter().rfind(|r| r["event"] == EVENT).unwrap();
    assert_eq!(Said::read(row.as_object().unwrap()).unwrap().by, "machine");
    let all: Value = serde_json::from_str(&s.run("target", &["--json"], "")).unwrap();
    assert_eq!(
        all,
        json!([{"agent": "Claude", "ends": "2026-12-24T17:00:00Z", "use": 98.5, "by": "machine",
            "why": "sooner", "ends_effective": "2026-12-24T17:00:00Z"}])
    );
    let clear = ["Claude (Anthropic)", "--clear", "--why", "not pressed"];
    let said = s.run("target", &clear, "");
    let gone = "Claude: no target, it counts to its provider's reset";
    assert_eq!(said, format!("{gone} (was {})", &new[8..]));
    assert_eq!(s.run("target", &[], ""), none);
    let last: Value = serde_json::from_str(s.records().lines().last().unwrap()).unwrap();
    assert_eq!(
        (&last["event"], &last["way"]),
        (&json!("target"), &json!("local"))
    );
    assert!(last["lmsig"].as_str().unwrap().starts_with("SHA256:"));
    assert!(!crate::chain::status(&s.root).broken());
}

#[test]
fn without_a_key_a_target_counts_and_says_so() {
    let s = State::new("unsigned");
    let said = s.run(
        "target",
        &["codex", "99", "--by", "06:00", "--why", "use it up"],
        "",
    );
    assert_eq!(
        said,
        "Codex: 99% until Thu 2026-12-24 06:00 PST (UTC-08:00), set by unsigned: use it up"
    );
}

#[test]
fn a_signed_message_from_elsewhere_counts_once() {
    let mut s = State::begun("signed");
    let text = message().to_string();
    // Another account made it, and another brings it.
    let envelope = s.run("sign", &["--as", "planner"], &text);
    s.owner = false;
    s.now += Duration::minutes(10);
    let dry = s.run("apply", &["--dry-run"], &envelope);
    assert!(
        dry.starts_with("Would set Claude: 98% until Thu 2026-12-24 23:00 PST"),
        "{dry}"
    );
    assert!(dry.ends_with(", signed by planner. Nothing was changed") && s.holds().is_empty());
    let set = "Claude: 98% until Thu 2026-12-24 23:00 PST (UTC-08:00), set by planner: reset pressed then";
    assert_eq!(s.run("apply", &["-"], &envelope), set);
    let last: Value = serde_json::from_str(s.records().lines().last().unwrap()).unwrap();
    assert_eq!(
        last["envelope"],
        serde_json::from_str::<Value>(&envelope).unwrap()
    );
    assert_eq!(last["way"], "signed");
    let (code, why) = s.refused("apply", &[], &envelope);
    assert_eq!(
        (code, why.as_str()),
        (15, "refused, number: it was carried out before")
    );
    let (doc, _, _) = s.told("apply", &["--json"], &envelope).unwrap();
    assert_eq!(
        doc,
        r#"{"check":"number","refused":"it was carried out before"}"#
    );
}

#[test]
fn two_that_bring_one_envelope_at_once_carry_it_out_once() {
    let s = State::begun("twice");
    for round in 1..=4 {
        let envelope = s.envelope("planner", message(), |_| {}).to_string();
        let ready = std::sync::Barrier::new(2);
        let bring = || {
            ready.wait();
            s.told("apply", &[], &envelope).unwrap().2
        };
        let mut codes = std::thread::scope(|scope| {
            let other = scope.spawn(bring);
            [bring(), other.join().unwrap()]
        });
        codes.sort_unstable();
        assert_eq!(codes, [0, Check::Number as i32]);
        assert_eq!(s.records().matches("\"way\":\"signed\"").count(), round);
    }
}

#[test]
fn a_message_said_before_the_newest_changes_nothing_when_it_comes_late() {
    let mut s = State::begun("late");
    let old = s.envelope("planner", message(), |_| {}).to_string();
    s.now += Duration::minutes(5);
    s.run(
        "target",
        &["Claude", "50", "--by", "22:00", "--why", "newer"],
        "",
    );
    s.now += Duration::minutes(5);
    let said = s.run("apply", &[], &old);
    assert!(said.starts_with("Recorded, but it does not hold"), "{said}");
    assert_eq!(s.holds()["Claude"].why, "newer");
}

/// One bad envelope for each check, good in all else: what is refused, the
/// exit code and a word of the reason.
#[test]
fn each_check_refuses_the_envelope_that_only_it_can_see() {
    let mut s = State::begun("checks");
    s.identity("create old --kind orchestrator --model big-2");
    let retired = s.envelope("old", message(), |_| {});
    s.identity("retire old");
    let at =
        |s: &State, minutes: i64| json!(crate::clock::seconds(s.now + Duration::minutes(minutes)));
    let with = |key: &str, value: Value| {
        let mut m = message();
        m[key] = value;
        m
    };
    let plain = |s: &State, m: Value| s.envelope("planner", m, |_| {});
    let day = 24 * 60;
    let mut bad: Vec<(&str, Value, i32, &str)> = Vec::new();
    // Form, of the message and of the envelope.
    let cases = [
        (with("extra", json!(1)), "unknown field \"extra\""),
        (with("kind", json!("limit")), "kind"),
        (with("agent", json!("Nobody")), "there are "),
        (with("why", json!(" ")), "does not say why"),
        (with("why", json!("x".repeat(201))), "200 characters"),
        (with("why", json!("a\u{202e}b")), "do not show"),
        (with("why", json!("a\u{61c}b")), "do not show"),
        (with("why", json!("a\u{180e}b")), "do not show"),
        (with("agent", json!("Clau\u{ad}de")), "do not show"),
        (with("use", json!(0.5)), "from 1 to 100"),
        (with("use", json!(101)), "from 1 to 100"),
        (with("use", json!("all")), "from 1 to 100"),
        (
            with("ends", json!("2026-12-25 07:00")),
            "no time with a zone",
        ),
        (with("clear", json!(true)), "without ends and use"),
    ];
    for (m, why) in cases {
        bad.push(("message", plain(&s, m), 10, why));
    }
    let extra = s.envelope("planner", message(), |e| e["extra"] = json!(1));
    bad.push(("field", extra, 10, "unknown field"));
    let word = s.envelope("planner", message(), |e| e["nonce"] = json!("x".repeat(65)));
    bad.push(("nonce", word, 10, "nonce"));
    let other = s.envelope("planner", message(), |e| e["chain"] = json!("feed"));
    bad.push(("ledger", other, 11, "another ledger"));
    // Time, of the envelope and of the target.
    let made = |s: &State, made: Value, until: Value| {
        s.envelope("planner", message(), |e| {
            (e["made"], e["until"]) = (made, until);
        })
    };
    bad.push((
        "future",
        made(&s, at(&s, 6), at(&s, 60)),
        12,
        "in the future",
    ));
    bad.push((
        "over",
        made(&s, at(&s, -60), at(&s, 0)),
        12,
        "counted until",
    ));
    let long = made(&s, at(&s, -1), at(&s, 7 * day));
    bad.push(("long", long, 12, "longer than a week"));
    let ends = |s: &State, minutes| plain(s, with("ends", at(s, minutes)));
    bad.push(("passed", ends(&s, 0), 12, "has passed"));
    bad.push(("far", ends(&s, 60 * day + 1), 12, "60 days"));
    bad.push(("retired", retired, 13, "retired"));
    bad.push((
        "machine",
        s.envelope("machine", message(), |_| {}),
        13,
        "a machine",
    ));
    let stranger = s.envelope("planner", message(), |e| e["signer"] = json!("SHA256:x"));
    bad.push(("stranger", stranger, 13, "nobody here has the key"));
    // A changed message, another signer, and a signature for something else.
    let mut changed = plain(&s, message());
    changed["message"]["use"] = json!(99);
    bad.push(("changed", changed, 14, "does not fit"));
    let ana = Book::load(&s.root, false).unwrap();
    let ana = &ana.all[ana.named("Ana").unwrap()];
    let as_ana = s.envelope("planner", message(), |e| {
        e["signer"] = json!(ana.fingerprint)
    });
    bad.push(("as another", as_ana, 14, "does not fit"));
    let mut statement = s.envelope("Ana", message(), |_| {});
    statement.as_object_mut().unwrap().remove("sig");
    statement["sig"] = s.signature(ana, Purpose::Statement, &statement).into();
    bad.push(("purpose", statement, 14, "does not fit"));
    s.owner = false;
    for (name, envelope, code, why) in bad {
        let told = s.refused("apply", &[], &envelope.to_string());
        assert_eq!(told.0, code, "{name}: {}", told.1);
        assert!(told.1.contains(why), "{name}: {}", told.1);
    }
    // The size of each, with nothing else wrong.
    let fits = |n| plain(&s, message()).to_string() + &" ".repeat(n);
    assert_eq!(s.refused("apply", &[], &fits(envelope::MOST)).0, 10);
    let mut long = message();
    long["why"] = json!("x".to_owned() + &"\u{1F600}".repeat(199));
    long["agent"] = json!("Claude (".to_owned() + &"\u{1F600}".repeat(190));
    let dry = plain(&s, long.clone()).to_string();
    s.run("apply", &["--dry-run"], &dry);
    long["ends"] = json!("2026-12-25T07:00:00.".to_owned() + &"0".repeat(3000) + "Z");
    let told = s.refused("apply", &[], &plain(&s, long).to_string());
    assert!(told.0 == 10 && told.1.contains("4096 bytes"), "{told:?}");
    // The last moments that are still good.
    let good = [
        made(&s, at(&s, 5), at(&s, 60)),
        made(&s, at(&s, 0), at(&s, 7 * day)),
        ends(&s, 60 * day),
        s.envelope("Ana", message(), |_| {}),
    ];
    for envelope in good {
        s.run("apply", &["--dry-run"], &envelope.to_string());
    }
}

#[test]
fn one_nobody_vouched_for_commands_nothing() {
    let s = State::begun("vouch");
    // A second identity that made and named itself.
    let first =
        json!({"event": "identity", "op": "create", "name": "self", "kind": "orchestrator"});
    let Value::Object(mut first) = first else {
        panic!()
    };
    let machine = crate::identity::machine(&s.root, &*s.keys).unwrap();
    crate::identity::bind(&s.root, &mut first, Some(&machine)).unwrap();
    let new = crate::sign::keys::New {
        who: "self",
        asks: false,
        passphrase: false,
        keep: None,
    };
    let first = s.keys.make(&new, first).unwrap().first;
    crate::store::record::append_signed(&s.root, first, Some(&machine)).unwrap();
    let told = s.refused(
        "apply",
        &[],
        &s.envelope("self", message(), |_| {}).to_string(),
    );
    assert_eq!(told, (13, "refused, key: nobody vouched for self".into()));
}

#[test]
fn a_plain_message_is_the_owners_and_nothing_comes_from_inside_a_run() {
    let mut s = State::begun("right");
    let (plain, wrapped) = (
        message().to_string(),
        s.envelope("planner", message(), |_| {}),
    );
    let wrapped = wrapped.to_string();
    let by = ["Claude", "--by", "23:00", "--why", "w"];
    s.owner = false;
    for told in [
        s.refused("apply", &[], &plain),
        s.refused("target", &by, ""),
    ] {
        assert!(told.0 == 4 && told.1.contains("aeon sign"), "{told:?}");
    }
    (s.owner, s.inside) = (true, true);
    for (verb, words, input) in [
        ("target", &by[..], ""),
        ("apply", &[], &plain),
        ("apply", &[], &wrapped),
        ("apply", &["--dry-run"], &wrapped),
        ("sign", &["--as", "planner"], &plain),
    ] {
        let told = s.refused(verb, words, input);
        assert!(told.0 == 4 && told.1.contains("inside a run"), "{told:?}");
    }
    // The command itself asks whether it is inside one.
    let mut words: Vec<OsString> = by.iter().map(Into::into).collect();
    words.extend(["--root".into(), s.root.as_os_str().to_owned()]);
    let inside = pretend(Sign::Processes);
    let (_, why, code) = execute("target", words).unwrap();
    assert!(code == 4 && why.unwrap().contains(INSIDE));
    drop(inside);
    // Looking is free.
    assert!(s.run("target", &[], "").starts_with("No target"));
    s.inside = false;
    assert!(s.run("apply", &[], &plain).contains("set by machine"));
    // A record written by hand would get around all of that.
    let event = r#"{"event":"target","agent":"Claude","clear":true,"why":"w"}"#;
    let words = ["event".to_owned(), event.to_owned()];
    let told = crate::store::record::run(&s.root, &words).unwrap_err();
    assert!(told.to_string().contains("use aeon target"));
}

#[test]
fn signing_names_who_for_how_long_and_for_which_ledger() {
    let s = State::begun("sign");
    let text = message().to_string();
    let told = s.refused("sign", &[], &text);
    assert_eq!(told, (1, "say who signs with --as: Ana, planner".into()));
    assert!(s.refused("sign", &["--as", "Bob"], &text).1.contains("Bob"));
    let words = ["--as", "planner", "--for", "7d", "--ledger", "feed"];
    let made: Value = serde_json::from_str(&s.run("sign", &words, &text)).unwrap();
    assert_eq!(
        (&made["chain"], &made["until"]),
        (&json!("feed"), &json!("2026-12-30T20:30:00Z"))
    );
    assert_eq!(
        s.refused("sign", &["--as", "planner", "--for", "8d"], &text)
            .0,
        12
    );
    let past = r#"{"kind":"target","agent":"X","ends":"2026-12-23T20:30:00Z","why":"w"}"#;
    assert_eq!(s.refused("sign", &["--as", "planner"], past).0, 12);
    assert_eq!(s.refused("sign", &["--as", "planner"], "{}").0, 10);
    assert_eq!(
        s.refused(
            "sign",
            &["--as", "planner"],
            &(text.clone() + &" ".repeat(4096))
        )
        .0,
        10
    );
    let empty = State::new("sign-empty");
    assert!(empty.refused("sign", &[], &text).1.contains("--ledger"));
    assert!(
        empty
            .refused("sign", &["--ledger", "feed"], &text)
            .1
            .contains("no key")
    );
}

#[test]
fn a_wrong_command_line_is_no_command() {
    let s = State::new("line");
    for (verb, words) in [
        ("target", &["Claude"][..]),
        ("target", &["Claude", "--why", "w"]),
        ("target", &["Claude", "--by", "23:00"]),
        ("target", &["Claude", "50", "--clear", "--why", "w"]),
        (
            "target",
            &["Claude", "--clear", "--by", "23:00", "--why", "w"],
        ),
        ("target", &["Claude", "half", "--by", "23:00", "--why", "w"]),
        ("target", &["--clear"]),
        ("target", &["--by", "23:00"]),
        ("sign", &["a", "b"]),
        ("sign", &["--for", "soon"]),
        ("apply", &["--force"]),
    ] {
        assert!(s.told(verb, words, "").is_none(), "{verb} {words:?}");
    }
    assert_eq!(
        s.refused("target", &["Claude", "--by", "soon", "--why", "w"], "")
            .0,
        10
    );
}

// Pace, the mark and the ETA. It is Thursday 12:00; Codex's week began on
// Monday and is half over.
const AT: &str = "2026-12-17T12:00:00Z";
const READ: &str = r#"{"event":"probe","agent":"Codex","window":"weekly","used_pct":54,"resets_at":"2026-12-21T00:00:00Z","ts":"2026-12-17T11:59:00Z"}"#;

fn said(agent: &str, ends: &str, used: u32, ts: &str) -> String {
    format!(
        r#"{{"event":"target","agent":"{agent}","ends":"{ends}","use":{used},"why":"w","by":"n","lmsig":"x y","ts":"{ts}"}}"#
    )
}

fn usage(lines: &[&str]) -> BTreeMap<String, Usage> {
    let text = lines.join("\n");
    let ledger = crate::ledger::read(text.as_bytes()).unwrap();
    assert_eq!((ledger.malformed, ledger.unknown), (0, 0));
    rows(&ledger, time(AT))
}

fn codex(lines: &[&str]) -> (&'static str, f64, Option<String>) {
    let all = usage(&[&[READ], lines].concat());
    let row = &all["Codex"];
    let ends = row
        .target
        .as_ref()
        .map(|t| crate::clock::seconds(t.ends_effective));
    let even = (row.even(time(AT)).unwrap() * 1000.).round() / 1000.;
    (row.pace, even, ends)
}

#[test]
fn pace_counts_to_the_earlier_of_target_and_reset() {
    let plain = ("on time", 0.5, None);
    assert_eq!(codex(&[]), plain);
    let set = "2026-12-15T00:00:00Z";
    // All by Friday 0:00: 87.5% should be used by now.
    let friday = "2026-12-18T00:00:00Z";
    let early = said("Codex", friday, 100, set);
    assert_eq!(codex(&[&early]), ("behind", 0.125, Some(friday.into())));
    // One after the reset counts to the reset.
    let reset = Some("2026-12-21T00:00:00Z".to_owned());
    let late = said("Codex", "2026-12-25T00:00:00Z", 60, set);
    assert_eq!(codex(&[&late]), ("ahead", 0.7, reset));
    // The newest one counts, in whatever order they are written.
    let newer = said("codex", friday, 60, "2026-12-15T01:00:00Z");
    let sixty = ("on time", 0.475, Some(friday.into()));
    assert_eq!(codex(&[&early, &newer]), sixty);
    assert_eq!(codex(&[&newer, &early]), sixty);
    // Taken back, over, and not said yet.
    let clear = r#"{"event":"target","agent":"Codex","clear":true,"why":"w","by":"n","ts":"2026-12-16T00:00:00Z"}"#;
    assert_eq!(codex(&[&early, clear]), plain);
    assert_eq!(codex(&[&said("Codex", AT, 100, set)]), plain);
    assert_eq!(
        codex(&[&said("Codex", friday, 100, "2026-12-17T12:00:01Z")]),
        plain
    );
    // Another agent's.
    assert_eq!(codex(&[&said("Grok", friday, 100, set)]), plain);
}

#[test]
fn a_name_without_a_signature_is_nobodys() {
    let by = |line: &str| {
        let all = usage(&[READ, line]);
        all["Codex"].target.as_ref().unwrap().by.clone()
    };
    let line = said("Codex", "2026-12-18T00:00:00Z", 100, "2026-12-15T00:00:00Z");
    assert_eq!(by(&line), "n");
    assert_eq!(by(&line.replace("x y", "none: no key")), "unsigned");
    assert_eq!(by(&line.replace("lmsig", "other")), "unsigned");
}

#[test]
fn a_target_ends_with_the_week_it_was_set_in() {
    let friday = "2026-12-18T00:00:00Z";
    let before = said("Codex", friday, 100, "2026-12-13T23:58:00Z");
    assert_eq!(codex(&[&before]), ("on time", 0.5, None));
    // A reset that is told a few seconds off is no other one.
    let just = said("Codex", friday, 100, "2026-12-13T23:59:30Z");
    assert_eq!(codex(&[&just]).0, "behind");
    // The week is over, and nobody read the new one yet.
    let over = r#"{"event":"probe","agent":"Codex","window":"weekly","used_pct":54,"resets_at":"2026-12-17T09:00:00Z","ts":"2026-12-17T08:00:00Z"}"#;
    let held = |ts: &str| {
        let line = said("Codex", friday, 100, ts);
        usage(&[over, &line])["Codex"].target.is_some()
    };
    assert!(!held("2026-12-17T08:30:00Z"));
    assert!(held("2026-12-17T10:00:00Z"));
}

#[test]
fn money_counts_to_a_target_too() {
    let money = [
        r#"{"event":"balance","agent":"OpenRouter","note":"opening","usd_remaining":100,"ts":"2026-12-16T12:00:00Z"}"#,
        r#"{"event":"balance","agent":"GLM-OR","cost_usd":15.1,"ts":"2026-12-17T09:00:00Z"}"#,
        r#"{"event":"balance","agent":"OpenRouter","usd_remaining":84.9,"ts":"2026-12-17T10:00:00Z"}"#,
    ];
    let of = |more: &[&str]| {
        let row = usage(&[&money, more].concat()).remove("GLM-OR").unwrap();
        (row.pace, row.eta.unwrap())
    };
    assert_eq!(of(&[]), ("ahead", "ETA Wed 23 Dec".into()));
    let ends = "2026-12-18T12:00:00Z";
    let set = said("GLM-OR", ends, 40, "2026-12-17T11:00:00Z");
    assert_eq!(of(&[&set]), ("on time", "ETA Sat 19 Dec".into()));
    // The account's own target is for all who are paid from it.
    let all = said("OpenRouter", ends, 40, "2026-12-17T11:00:00Z");
    assert_eq!(of(&[&all]), ("on time", "ETA Sat 19 Dec".into()));
}

#[test]
fn a_target_stands_in_json_beside_the_readings_it_does_not_change() {
    let old = json!(usage(&[READ])["Codex"]);
    assert!(old.get("target").is_none());
    let line = said("Codex", "2026-12-25T00:00:00Z", 60, "2026-12-15T00:00:00Z");
    let mut new = json!(usage(&[READ, &line])["Codex"]);
    let target = new.as_object_mut().unwrap().remove("target").unwrap();
    assert_eq!(
        target,
        json!({"ends": "2026-12-25T00:00:00Z", "ends_effective": "2026-12-21T00:00:00Z",
            "use": 60, "by": "n", "why": "w"})
    );
    new["pace"] = old["pace"].clone();
    assert_eq!(new, old);
}

#[test]
fn a_folder_of_another_account_is_told_apart() {
    let s = State::new("owned");
    assert!(crate::sign::owned(&s.root).unwrap());
    assert!(crate::sign::owned(&s.root.join("not-yet")).unwrap());
    let system = if cfg!(windows) { "C:\\Windows" } else { "/etc" };
    assert!(!crate::sign::owned(Path::new(system)).unwrap());
}
