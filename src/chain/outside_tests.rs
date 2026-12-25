// SPDX-License-Identifier: BSD-3-Clause
//! Lines that were not written through the chain: which of them are sealed,
//! which are an alarm, and which only wait for the next record.
use super::check::Status;
use super::follow::Watch;
use super::tests::{add, aged, alone, check, event, forged, kinds, made, put, read, verdict};
use super::*;
use chrono::TimeDelta;
use serde_json::json;
use std::fs;

/// As a program that knows no chain adds it.
fn line(root: &Path, file: &str, line: &str) {
    let path = root.join(file);
    let text = fs::read_to_string(&path).unwrap_or_default();
    fs::write(path, format!("{text}{line}\n")).unwrap();
}

fn old(run: &str) -> String {
    format!("{{\"event\":\"note\",\"run_id\":\"{run}\"}}")
}

/// What `verify` prints, and its exit code.
fn verified(root: &Path) -> (String, i32) {
    cli::verify(&["--root".into(), root.as_os_str().into()]).unwrap()
}

fn in_json(root: &Path) -> Value {
    let args = ["--json".into(), "--root".into(), root.as_os_str().into()];
    serde_json::from_str(&cli::verify(&args).unwrap().0).unwrap()
}

/// The state that a check finds which is made so long after now.
fn later(root: &Path, seconds: i64) -> Status {
    let watch = Watch::full(root, true, Vec::new()).unwrap();
    watch.now(crate::clock::now() + TimeDelta::seconds(seconds))
}

/// The folder as another system sees it that knows nothing of our lock.
fn twin(root: &Path, name: &str) -> crate::scratch::Scratch {
    let other = crate::scratch::test_dir(&format!("chain-twin-{name}"));
    fs::create_dir_all(other.join("records")).unwrap();
    for dir in ["", "records"] {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            let entry = entry.unwrap();
            if entry.path().is_file() {
                fs::copy(entry.path(), other.join(dir).join(entry.file_name())).unwrap();
            }
        }
    }
    other
}

/// The live view of a folder: it reads on. The one of the whole process may
/// be dropped by other tests at any time, and reads all of it then.
#[derive(Default)]
struct View(Option<Watch>);

impl View {
    fn see(&mut self, root: &Path) -> Status {
        super::follow::follow(root, &mut self.0)
    }
}

/// How many are sealed, late and waiting.
fn counts(status: &Status) -> [u64; 3] {
    [status.sealed.lines, status.late.count, status.waiting.count]
}

/// The line of `text` with `word`.
fn with<'a>(text: &'a str, word: &str) -> &'a str {
    text.lines().find(|l| l.contains(word)).unwrap_or_default()
}

#[test]
fn sealed_lines_are_told_calmly_and_a_new_one_among_them_is_the_warning() {
    let root = made("calm");
    // Two older files that are put beside the records, one line in the events.
    for (file, lines) in [("records/a.jsonl", 40), ("records/b.jsonl", 2)] {
        for i in 0..lines {
            line(&root, file, &old(&format!("{file}{i}")));
        }
    }
    line(&root, Log::Events.name(), r#"{"type":"x","id":"old"}"#);
    let before = crate::clock::now() - TimeDelta::seconds(1);
    add(&root, "next");
    let status = check(&root);
    assert_eq!((status.word(), counts(&status)), ("whole", [43, 0, 0]));
    assert_eq!((status.warning(), status.sealed.files.len()), (None, 3));
    let since = status.sealed.since.unwrap();
    assert!(since >= before && since <= crate::clock::now());
    let (text, code) = verified(&root);
    let calm = with(&text, "43 ");
    let when = crate::clock::seconds(since);
    assert_eq!(
        calm,
        format!(
            "43 older lines in 3 files were written without the chain and are sealed by it since {when}: a change would show"
        )
    );
    assert!(code == 0 && !text.contains("not sealed"), "{text}");
    let doc = in_json(&root);
    assert_eq!(doc["state"], "whole");
    let is = &doc["outside"];
    let has = |key: &str, value: Value| assert_eq!(is[key], value, "{key}: {is}");
    has("lines", json!(43));
    has("unsealed", json!(0));
    has("file", json!("events.jsonl"));
    has("line", json!(4));
    has("sealed", json!(43));
    has("sealed_files", json!(3));
    has("sealed_since", json!(when));
    has("sealed_last", json!(when));
    has("waiting", json!(0));
    has("unsealed_file", json!(null));

    // A new line in one of the old files that nothing seals.
    line(&root, "records/a.jsonl", &old("new"));
    let status = later(&root, 61);
    assert_eq!((status.word(), counts(&status)), ("outside", [43, 1, 0]));
    let want = "1 line was not written through the ledger's chain and is not sealed, the first in \
                records/a.jsonl line 41: an older Aeon or another program writes into this folder";
    assert_eq!(status.warning().as_deref(), Some(want));
    let file = fs::File::options()
        .write(true)
        .open(root.join("records/a.jsonl"));
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(61);
    file.unwrap().set_modified(then).unwrap();
    let (text, code) = verified(&root);
    assert!(
        code == 4 && text.contains(want) && text.contains(calm),
        "{text}"
    );
    let doc = in_json(&root);
    assert_eq!(doc["state"], "outside");
    let is = &doc["outside"];
    assert_eq!((&is["lines"], &is["unsealed"]), (&json!(44), &json!(1)));
    assert_eq!(is["unsealed_file"], "records/a.jsonl");
    assert_eq!(is["unsealed_line"], 41);
    // It is sealed in its turn, and both times are told.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    add(&root, "after");
    let (text, code) = verified(&root);
    let calm = with(&text, "44 older lines in 3 files");
    let first = format!("the first since {when} and the last since ");
    assert!(code == 0 && calm.contains(&first), "{text}");
    assert_ne!(in_json(&root)["outside"]["sealed_last"], json!(when));
}

#[test]
fn a_line_is_no_alarm_in_its_first_minute() {
    let root = made("minute");
    line(&root, Log::Records.name(), &old("new"));
    let status = check(&root);
    assert_eq!((status.word(), counts(&status)), ("whole", [0, 0, 1]));
    assert_eq!((status.warning(), status.unsealed()), (None, 1));
    let (text, code) = verified(&root);
    let says = with(&text, "waits for the next record");
    assert!(
        code == 0
            && says.starts_with("1 new line")
            && says.contains("records.jsonl line 6: an old"),
        "{text}"
    );
    let is = &in_json(&root)["outside"];
    assert_eq!((&is["unsealed"], &is["waiting"]), (&json!(1), &json!(1)));
    assert_eq!(is["unsealed_file"], Log::Records.name());
    // The live view asks again, and nothing is written meanwhile.
    assert_eq!(counts(&later(&root, 20)), [0, 0, 1]);
    assert_eq!(counts(&later(&root, 61)), [0, 1, 0]);
    // A file from the future says nothing about its lines.
    assert_eq!(counts(&later(&root, -300)), [0, 1, 0]);
}

/// Where records can not join the chain for hours, its files are written to
/// all the time.
#[test]
fn a_file_that_is_written_to_all_the_time_hides_no_older_line() {
    let root = made("busy");
    let at = |ago: i64| {
        let time = crate::clock::now() - TimeDelta::seconds(ago);
        crate::clock::millis(time)
    };
    let mut last = verdict("last");
    last.insert("ts".into(), at(600).into());
    append(&root, Log::Records, last).unwrap();
    for (ago, is) in [(500, [0, 1, 0]), (5, [0, 1, 1])] {
        let event = json!({"type": "x", "time": at(ago), "lmchain": "none: no lock"});
        line(&root, Log::Events.name(), &event.to_string());
        assert_eq!(counts(&check(&root)), is, "{ago}");
    }
    assert!(check(&root).warning().unwrap().ends_with("line 4: no lock"));
    // A line can be about a time before the last record: it is new itself.
    let root = made("about");
    let mut last = verdict("last");
    last.insert("ts".into(), at(600).into());
    append(&root, Log::Records, last).unwrap();
    let event = json!({"event": "verdict", "run_id": "r", "ts": at(700)});
    line(&root, Log::Records.name(), &event.to_string());
    assert_eq!(counts(&check(&root)), [0, 0, 1]);
}

/// A seal proves something only with a right hash of its own and of what
/// stands there now.
#[test]
fn a_seal_that_does_not_fit_or_cannot_be_checked_proves_nothing() {
    let root = made("proof");
    let file = "records/old.jsonl";
    line(&root, file, &old("a"));
    line(&root, file, &old("b"));
    add(&root, "next");
    let whole = read(&root, Log::Records);
    let seal = with(&whole, "\"what\":\"outside\"").to_owned();
    let lines = format!("{}\n{}\n", old("a"), old("b"));
    let doubt = |status: &Status, text: &str| {
        assert_eq!(counts(status), [0, 0, 0], "{status:?}");
        assert_eq!(status.outside.count, 2);
        assert!(
            text.contains("2 lines from outside the chain in a part"),
            "{text}"
        );
        assert!(!text.contains("older line"), "{text}");
    };
    // A changed line, one put in above, and what is left of a cut file.
    let above = format!("{}\n{lines}", old("x"));
    for (text, says) in [
        (
            lines.replace("\"a\"", "\"A\""),
            "it was changed since number 9",
        ),
        (above, "it was changed since number 9"),
    ] {
        fs::write(root.join(file), text).unwrap();
        let status = alone(&root);
        assert_eq!(kinds(&status)[0], ("changed", None), "{status:?}");
        assert!(status.warning().unwrap().contains(says), "{status:?}");
        assert_eq!(status.sealed.lines, 0);
        let (text, code) = verified(&root);
        assert!(code == 3 && !text.contains("older line"), "{text}");
    }
    fs::write(root.join(file), format!("{}\n", old("a"))).unwrap();
    let status = alone(&root);
    assert!(status.warning().unwrap().contains("it was cut since"));
    doubt(&status, &verified(&root).0);
    assert_eq!(in_json(&root)["outside"]["doubtful"], 2);
    fs::remove_file(root.join(file)).unwrap();
    let status = alone(&root);
    assert!(status.warning().unwrap().contains("the file went since"));
    doubt(&status, &verified(&root).0);
    fs::write(root.join(file), &lines).unwrap();
    assert_eq!(counts(&alone(&root)), [2, 0, 0]);

    // The seal by a method that this version does not know: not proven, but
    // no sign of a line that was put in either.
    let other = seal.replacen("aeon-ledger/1 sha256", "aeon-ledger/1 sha3", 1);
    put(&root, Log::Records, &whole.replace(&seal, &other));
    let status = alone(&root);
    assert_eq!((status.word(), kinds(&status).len()), ("unchecked", 0));
    doubt(&status, &verified(&root).0);
    // The seal was made to say something else and has not its hash.
    let other = seal.replacen("\"what\"", "\"more\":1,\"what\"", 1);
    put(&root, Log::Records, &whole.replace(&seal, &other));
    let status = alone(&root);
    assert_eq!(kinds(&status), [("changed", Some(9))]);
    doubt(&status, &verified(&root).0);
    // With a new hash the next record knows better.
    let other = forged(&seal, "\"what\"", "\"more\":1,\"what\"", None);
    put(&root, Log::Records, &whole.replace(&seal, &other));
    let status = alone(&root);
    assert_eq!(kinds(&status), [("changed", Some(9))]);
    doubt(&status, &verified(&root).0);
}

/// The record that seals can be the second one of a fork, when the other
/// system did not see the line.
#[test]
fn a_line_that_only_one_side_of_a_fork_sealed_is_sealed() {
    let root = made("fork-seal");
    let other = twin(&root, "seal");
    // Theirs: the line, its seal and a record. Ours: one event.
    line(&other, Log::Records.name(), &old("old"));
    add(&other, "theirs");
    append(&root, Log::Events, event("ours")).unwrap();
    fs::copy(
        other.join(Log::Records.name()),
        root.join(Log::Records.name()),
    )
    .unwrap();
    let status = alone(&root);
    assert!(kinds(&status).is_empty(), "{status:?}");
    assert_eq!((status.word(), counts(&status)), ("forked", [1, 0, 0]));
    add(&root, "joins");
    let status = check(&root);
    assert_eq!((status.word(), counts(&status)), ("whole", [1, 0, 0]));
    assert!(status.breaks.is_empty());
    // It is sealed as well as any: a change shows.
    let text = read(&root, Log::Records);
    put(&root, Log::Records, &text.replace("\"old\"", "\"odd\""));
    assert_eq!(kinds(&alone(&root))[0], ("changed", None));
}

#[test]
fn a_line_that_both_sides_of_a_fork_sealed_is_one_line() {
    let root = made("fork-twice");
    line(&root, "records/old.jsonl", &old("old"));
    let other = twin(&root, "twice");
    let before = read(&root, Log::Records);
    append(&other, Log::Events, event("theirs")).unwrap();
    let seal = read(&other, Log::Records)[before.len()..].to_owned();
    add(&root, "ours");
    put(&root, Log::Records, &(read(&root, Log::Records) + &seal));
    let status = alone(&root);
    assert_eq!((status.word(), status.outside.count), ("forked", 1));
    assert_eq!(counts(&status), [1, 0, 0], "{status:?}");
    // Changed, it is still one.
    fs::write(root.join("records/old.jsonl"), old("odd") + "\n").unwrap();
    let status = alone(&root);
    assert_eq!((status.outside.count, status.doubtful), (1, 1));
}

/// Two systems that begin the chain of one folder at once.
#[test]
fn what_two_starts_seal_counts_once() {
    let root = crate::scratch::test_dir("chain-starts");
    fs::create_dir_all(root.join("records")).unwrap();
    line(&root, "records/old.jsonl", &old("old"));
    let other = twin(&root, "starts");
    add(&other, "theirs");
    let start = read(&other, Log::Records)
        .lines()
        .next()
        .unwrap()
        .to_owned();
    add(&root, "ours");
    line(&root, Log::Records.name(), &start);
    let status = alone(&root);
    assert_eq!((status.word(), status.outside.count), ("forked", 0));
    assert_eq!(status.sealed_files, 1);
}

#[test]
fn parts_that_touch_are_one_and_a_gap_is_none() {
    // Every pair of parts and one more, in any order, against a plain row.
    let parts: Vec<(u64, u64)> = (0..6)
        .flat_map(|a| (a + 1..7).map(move |b| (a, b)))
        .collect();
    for (i, one) in parts.iter().enumerate() {
        for (j, two) in parts.iter().enumerate() {
            let more = parts[(i * 7 + j * 3) % parts.len()];
            let mut spans = super::check::Spans::default();
            let mut row = [false; 7];
            for (from, end) in [*one, *two, more] {
                spans.add(1, from, end);
                row[from as usize..end as usize].fill(true);
            }
            for (from, end) in &parts {
                let want = row[*from as usize..*end as usize].iter().all(|on| *on);
                let is = spans.hold(1, *from, *end);
                assert_eq!(is, want, "{one:?} {two:?} {more:?}: {from} {end}");
                assert!(!spans.hold(0, *from, *end) && !spans.hold(2, *from, *end));
            }
        }
    }
}

/// A file that became longer because something was put in further up: the
/// live view and the next writer read only what was added.
#[test]
fn a_line_put_into_a_sealed_file_shows_at_once() {
    let root = made("put-in");
    let mut view = View::default();
    let file = root.join("records/old.jsonl");
    let lines: String = (0..200).map(|i| old(&format!("a{i}")) + "\n").collect();
    fs::write(&file, &lines).unwrap();
    add(&root, "next");
    assert_eq!(view.see(&root).word(), "whole");
    let note = fs::read_to_string(note_file(&root)).unwrap();
    fs::write(&file, lines.replacen('\n', &format!("\n{}\n", old("x")), 1)).unwrap();
    let status = view.see(&root);
    assert_eq!(kinds(&status)[0], ("changed", None), "{status:?}");
    // The writer goes on from its note, and names it.
    assert_eq!(fs::read_to_string(note_file(&root)).unwrap(), note);
    add(&root, "after");
    fs::write(&file, &lines).unwrap();
    let status = check(&root);
    assert_eq!(status.breaks.len(), 1, "{status:?}");
    assert_eq!(status.breaks[0].faults[0].file, "records/old.jsonl");
}

/// The same length and one line more, in one go: only a whole reading shows
/// that. Aeon adds nothing to such a file, so it is read whole.
#[test]
fn a_change_that_hides_behind_an_added_line_shows_at_once() {
    let root = made("hides");
    let mut view = View::default();
    let file = root.join("records/old.jsonl");
    let lines: String = (0..200).map(|i| old(&format!("a{i:03}")) + "\n").collect();
    fs::write(&file, &lines).unwrap();
    add(&root, "next");
    assert_eq!(view.see(&root).word(), "whole");
    let changed = lines.replacen("a000", "b000", 1) + &old("more") + "\n";
    fs::write(&file, changed).unwrap();
    let status = view.see(&root);
    assert_eq!(kinds(&status), [("changed", None)], "{status:?}");
    add(&root, "after");
    assert_eq!(check(&root).breaks.len(), 1);
}

/// The live view takes no line that has no end yet. The record that seals it
/// comes first then.
#[test]
fn a_seal_that_is_read_before_its_line_counts() {
    for (text, want, halves) in [
        ("{\"half\":", [0, 0, 0], 1),
        ("{\"type\":\"x\"}", [1, 0, 0], 0),
    ] {
        let root = made("early");
        let mut view = View::default();
        assert_eq!(view.see(&root).word(), "whole");
        put(&root, Log::Events, &(read(&root, Log::Events) + text));
        add(&root, "seals");
        assert_eq!(view.see(&root).word(), "whole");
        append(&root, Log::Events, event("e9")).unwrap();
        let status = view.see(&root);
        assert_eq!((status.word(), counts(&status)), ("whole", want));
        assert_eq!((status.unsealed(), status.halves.len()), (0, halves));
        let status = alone(&root);
        assert_eq!((status.word(), counts(&status)), ("whole", want));
    }
}

/// But the line is looked at again when it is read: it had time to change.
#[test]
fn a_line_that_changed_before_it_was_read_shows() {
    for text in ["{\"half\":", "{\"type\":\"x\"}"] {
        let root = made("early-changed");
        let mut view = View::default();
        assert_eq!(view.see(&root).word(), "whole");
        put(&root, Log::Events, &(read(&root, Log::Events) + text));
        add(&root, "seals");
        assert_eq!(view.see(&root).word(), "whole");
        append(&root, Log::Events, event("e9")).unwrap();
        let other = text.replace('"', "'");
        let events = read(&root, Log::Events);
        assert_eq!(events.matches(text).count(), 1);
        put(&root, Log::Events, &events.replace(text, &other));
        let status = view.see(&root);
        assert_eq!(kinds(&status), [("changed", None)], "{status:?}");
    }
}

/// A program that ends no line, and one that goes on behind it: one line with
/// two seals, each on its part.
#[test]
fn a_line_that_was_sealed_in_two_parts_is_sealed() {
    let root = made("parts");
    let add_to = |text: &str| put(&root, Log::Events, &(read(&root, Log::Events) + text));
    add_to("{\"type\":\"a\"}");
    add(&root, "one");
    add_to("{\"type\":\"b\"}\n");
    add(&root, "two");
    let status = alone(&root);
    assert_eq!((status.word(), counts(&status)), ("whole", [1, 0, 0]));
    // What lies between two seals is sealed by none.
    add_to("{\"type\":\"c\"}\n");
    add(&root, "three");
    let text = read(&root, Log::Events);
    put(&root, Log::Events, &text.replace("\"b\"}\n{", "\"b\"} {"));
    aged(&root, Log::Events);
    let status = alone(&root);
    assert_eq!(kinds(&status), [("changed", None)], "{status:?}");
    assert_eq!(status.faults[0].line, Some(4));
    assert!(status.faults[0].text.contains("goes on behind"));
    // Behind half a line it is no change: that never was one.
    let root = made("half-part");
    let add_to = |text: &str| put(&root, Log::Events, &(read(&root, Log::Events) + text));
    add_to("{\"half\":");
    add(&root, "one");
    add_to("{\"type\":\"b\"}\n");
    let status = alone(&root);
    assert_eq!((kinds(&status).len(), counts(&status)), (0, [0, 0, 1]));
}

/// What was read in the middle of a write is no alarm for good.
#[test]
fn a_fault_that_is_gone_is_no_longer_told() {
    let root = made("gone");
    let mut view = View::default();
    let add_to = |text: &str| put(&root, Log::Events, &(read(&root, Log::Events) + text));
    add_to("{\"type\":\"a\"}");
    add(&root, "one");
    add_to("{\"type\":\"b\"}\n");
    // Nothing shows yet that the second part was not written into the line.
    let mut watch = super::follow::anew(&root, None).unwrap();
    assert_eq!(kinds(&watch.now(crate::clock::now())), [("changed", None)]);
    add(&root, "two");
    assert!(watch.goes_on(), "not read again and again");
    watch.begun -= std::time::Duration::from_secs(60);
    assert!(!watch.goes_on());
    assert_eq!(view.see(&root).word(), "whole");
    let mut watch = super::follow::anew(&root, None).unwrap();
    watch.begun -= std::time::Duration::from_secs(60);
    assert!(watch.goes_on(), "nothing is wrong");
}

/// Lines that name no time, in a file that never rests: how long they were
/// seen tells it.
#[test]
fn a_line_without_a_time_does_not_wait_for_ever() {
    let root = made("no-time");
    line(&root, Log::Records.name(), &old("a"));
    let mut watch = Watch::full(&root, false, Vec::new()).unwrap();
    line(&root, Log::Records.name(), &old("b"));
    let busy = || {
        let file = fs::File::options()
            .write(true)
            .open(root.join(Log::Records.name()));
        let soon = std::time::SystemTime::now() + std::time::Duration::from_secs(61);
        file.unwrap().set_modified(soon).unwrap();
    };
    busy();
    watch.grow(false, false).unwrap();
    let soon = crate::clock::now() + TimeDelta::seconds(61);
    assert_eq!(counts(&watch.now(soon)), [0, 2, 0]);
    // A reading from the start does not begin the minute again.
    let again = super::follow::anew(&root, Some(&watch)).unwrap();
    assert_eq!(watch.checker.seen().len(), 2);
    assert_eq!(again.checker.seen(), watch.checker.seen());
}

/// Every line that a record has sealed, in a file of its own and between
/// records, changed in any way: `verify` and the live view say it.
#[test]
fn no_sealed_line_can_change_or_go_unseen() {
    let root = made("every");
    let mut view = View::default();
    for (file, lines) in [("records/old.jsonl", 3), (Log::Events.name(), 2)] {
        for i in 0..lines {
            line(&root, file, &old(&format!("old{i}")));
        }
    }
    line(&root, Log::Records.name(), &old("old9"));
    add(&root, "one");
    append(&root, Log::Events, event("two")).unwrap();
    line(&root, Log::Events.name(), &old("old5"));
    add(&root, "three");
    let status = check(&root);
    assert_eq!((status.word(), counts(&status)), ("whole", [7, 0, 0]));
    let mut tried = 0;
    for file in ["records/old.jsonl", Log::Events.name(), Log::Records.name()] {
        let path = root.join(file);
        let whole = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = whole.split_inclusive('\n').collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains("\"old") {
                continue;
            }
            let with = |new: &str| lines[..i].concat() + new + &lines[i + 1..].concat();
            for text in [
                with(&line.replace("old", "alt")),
                with(&line.replace("old", "older")),
                with(&line.replace('}', "} ")),
                with(&line.replace("{", " {")),
                with(&line.replace('\n', " ")),
                with(""),
                with(&format!("{line}{line}")),
                with(&format!("{line}\n{line}")),
                with(&format!("{}\n{line}", old("new"))),
            ] {
                assert_eq!(view.see(&root).word(), "whole");
                fs::write(&path, &text).unwrap();
                let live = view.see(&root);
                // To the view a last line without an end is on its way, and one
                // that was only added is new for a minute.
                let new = !text.ends_with('\n') || text.starts_with(&whole);
                let live = (!new).then_some(live);
                for status in live.into_iter().chain([later(&root, 61)]) {
                    let told = status.warning();
                    assert!(told.is_some() && status.word() != "whole", "{file} {text}");
                }
                // Put right again, and written to once more: the view reads
                // it from the start and not only what came back.
                fs::write(&path, &whole).unwrap();
                view.see(&root);
                let file = fs::File::options().write(true).open(&path).unwrap();
                let then = std::time::SystemTime::now() - std::time::Duration::from_secs(300);
                file.set_modified(then).unwrap();
                tried += 1;
            }
        }
    }
    assert_eq!(tried, 7 * 9);
}

/// A day's file with `lines`, packed as `ledger archive` packs it.
fn packed(root: &Path, day: &str, lines: &str) {
    use std::io::Write;
    let dir = crate::store::ledger_dir(root).join("archive");
    fs::create_dir_all(&dir).unwrap();
    let file = fs::File::create(dir.join(format!("{}.jsonl.gz", &day[..7]))).unwrap();
    let mut gz = flate2::GzBuilder::new()
        .filename(format!("{day}.jsonl"))
        .write(file, flate2::Compression::default());
    gz.write_all(lines.as_bytes()).unwrap();
    gz.finish().unwrap();
}

/// A line that waits for its seal can be packed before it gets one.
#[test]
fn a_line_in_an_archive_is_sealed_and_a_change_of_it_shows() {
    let root = made("packed");
    let mut view = View::default();
    let lines = old("a") + "\n" + &old("b") + "\n";
    packed(&root, "2026-10-30", &lines);
    let status = alone(&root);
    assert_eq!((status.word(), counts(&status)), ("outside", [0, 2, 0]));
    add(&root, "seals");
    let mut sealed = || {
        for status in [check(&root), alone(&root), view.see(&root)] {
            assert_eq!((status.word(), counts(&status)), ("whole", [2, 0, 0]));
            assert!(status.breaks.is_empty() && status.faults.is_empty());
        }
    };
    sealed();
    add(&root, "after");
    sealed();
    // One line changed, one lost, and all of them.
    for (text, kind) in [
        (Some(lines.replace("\"a\"", "\"A\"")), "changed"),
        (Some(old("a") + "\n"), "changed"),
        (None, "missing"),
    ] {
        match text {
            Some(text) => packed(&root, "2026-10-30", &text),
            None => {
                fs::remove_file(root.join("records/archive/2026-10.jsonl.gz")).unwrap();
            }
        }
        assert_eq!(kinds(&view.see(&root)), [(kind, None)], "the live view");
        let status = alone(&root);
        assert_eq!(kinds(&status), [(kind, None)], "{status:?}");
        assert_eq!(verified(&root).1, 3);
        assert!(
            status
                .warning()
                .unwrap()
                .contains("records/2026-10-30.jsonl")
        );
    }
}

/// An archive that is damaged is told, and hides no other: the chain goes on.
#[test]
fn a_damaged_archive_does_not_keep_records_out_of_the_chain() {
    let root = made("damaged");
    let mut view = View::default();
    let dir = crate::store::ledger_dir(&root).join("archive");
    packed(&root, "2026-10-30", &(old("a") + "\n"));
    packed(&root, "2026-11-01", &(old("b") + "\n"));
    let good = fs::read(dir.join("2026-10.jsonl.gz")).unwrap();
    fs::write(dir.join("2026-10.jsonl.gz"), "x").unwrap();
    let _ = fs::remove_file(note_file(&root));
    add(&root, "next");
    assert!(
        read(&root, Log::Records)
            .lines()
            .last()
            .unwrap()
            .contains("lmseq")
    );
    let status = view.see(&root);
    assert_eq!((status.word(), counts(&status)), ("unchecked", [1, 0, 0]));
    // Whole again, it is read again. What it holds waits for a seal.
    fs::write(dir.join("2026-10.jsonl.gz"), good).unwrap();
    let status = view.see(&root);
    assert_eq!((status.word(), counts(&status)), ("outside", [1, 1, 0]));
    // A seal of a file that no archive has, while one cannot be read.
    fs::remove_file(note_file(&root)).unwrap();
    add(&root, "seals");
    assert_eq!(view.see(&root).word(), "whole");
    fs::write(dir.join("2026-11.jsonl.gz"), "x").unwrap();
    let mut watch = super::follow::anew(&root, None).unwrap();
    let status = watch.now(crate::clock::now());
    assert_eq!((status.word(), status.faults.len()), ("unchecked", 0));
    // It may be in the one that cannot be read: not known is not gone.
    let part = watch.part_on_disk();
    assert!(part("records/2026-11-01.jsonl", 0, 1).is_err());
    assert_eq!(
        part("records/2026-10-30.jsonl", 0, 1),
        Ok(Some(b"{"[..].into()))
    );
    drop(part);
    assert!(watch.goes_on(), "not read again and again");
    watch.begun -= std::time::Duration::from_secs(60);
    assert!(!watch.goes_on());
}

/// A packed file that comes back is no new one.
#[test]
fn a_changed_copy_of_a_packed_file_shows_at_once() {
    let root = made("back");
    let mut view = View::default();
    let lines = old("a") + "\n" + &old("b") + "\n";
    packed(&root, "2026-10-30", &lines);
    let _ = fs::remove_file(note_file(&root));
    add(&root, "seals");
    let file = root.join("records/2026-10-30.jsonl");
    for more in ["", "\n"] {
        assert_eq!(view.see(&root).word(), "whole");
        let copy = lines.replace("\"a\"", "\"A\"") + more;
        fs::write(&file, copy).unwrap();
        let status = view.see(&root);
        assert_eq!(kinds(&status), [("changed", None)], "{status:?}");
        fs::remove_file(&file).unwrap();
    }
    fs::write(&file, lines.replace("\"a\"", "\"A\"")).unwrap();
    add(&root, "names it");
    assert_eq!(check(&root).breaks.len(), 1);
}

/// What cannot be sealed is not packed. The logs are.
#[test]
fn an_archive_that_cannot_seal_keeps_the_files() {
    let root = made("keeps");
    let dir = crate::store::ledger_dir(&root);
    for day in ["2026-10-30", "2026-12-01"] {
        fs::write(dir.join(format!("{day}.jsonl")), old(day) + "\n").unwrap();
    }
    crate::ledger::db::build(&root).unwrap();
    let log = root.join("logs/2026-10-30/T1/out.txt");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "text").unwrap();
    let options = crate::ledger::archive::Options {
        older_than: 14,
        dry_run: false,
        today: "2026-12-18".parse().unwrap(),
        archived_at: "2026-12-18".into(),
    };
    // One file of the chain cannot be read, and then none of them.
    for hidden in [&[Log::Events][..], &[Log::Events, Log::Records]] {
        let of = |log: &Log| (root.join(log.name()), root.join(format!("kept-{log:?}")));
        for (file, kept) in hidden.iter().map(of) {
            fs::rename(&file, &kept).unwrap();
            fs::create_dir(&file).unwrap();
        }
        let report = crate::ledger::archive::run(&root, &options).unwrap();
        assert!(report.ledger_files.is_empty() && dir.join("2026-10-30.jsonl").is_file());
        let why = &report.kept[0];
        assert!(why.starts_with("records: lines are not sealed: "), "{why}");
        assert!(!log.exists(), "{:?}", report.kept);
        for (file, kept) in hidden.iter().map(of) {
            fs::remove_dir(&file).unwrap();
            fs::rename(&kept, &file).unwrap();
        }
    }
    let report = crate::ledger::archive::run(&root, &options).unwrap();
    assert_eq!(report.ledger_files.len(), 1);
    let status = check(&root);
    assert_eq!((status.word(), counts(&status)), ("whole", [2, 0, 0]));
}

/// Nothing but the archive looks at a file for the last time: what waits is
/// sealed before, and not one line is another or gone.
#[test]
fn an_archive_seals_first_and_keeps_every_line() {
    let root = made("archive");
    let dir = crate::store::ledger_dir(&root);
    for day in ["2026-10-30", "2026-11-01", "2026-12-01"] {
        let lines = old(&format!("{day}a")) + "\r\n\n" + &old(&format!("{day}b")) + "\n";
        fs::write(dir.join(format!("{day}.jsonl")), lines).unwrap();
    }
    crate::ledger::db::build(&root).unwrap();
    let files = || -> Vec<_> {
        let all = crate::ledger::archive::sources(&dir).unwrap().into_iter();
        all.filter(|(name, _)| name.starts_with("2026-")).collect()
    };
    let (before, records) = (files(), read(&root, Log::Records));
    let mut options = crate::ledger::archive::Options {
        older_than: 14,
        dry_run: true,
        today: "2026-12-18".parse().unwrap(),
        archived_at: "2026-12-18".into(),
    };
    crate::ledger::archive::run(&root, &options).unwrap();
    assert_eq!(read(&root, Log::Records), records, "a trial writes nothing");
    options.dry_run = false;
    let packed = crate::ledger::archive::run(&root, &options).unwrap();
    assert_eq!(packed.ledger_files.len(), 2);
    assert_eq!((files(), before.len()), (before, 3));
    assert!(read(&root, Log::Records).starts_with(&records));
    for _ in 0..2 {
        let status = check(&root);
        assert_eq!((status.word(), counts(&status)), ("whole", [6, 0, 0]));
        assert!(status.breaks.is_empty());
        // The next record goes on from the note.
        add(&root, "after");
    }
    // With nothing to seal no record is added.
    let records = read(&root, Log::Records);
    crate::ledger::archive::run(&root, &options).unwrap();
    assert_eq!(read(&root, Log::Records), records);
}

#[test]
fn an_older_aeon_that_goes_on_is_told_for_its_new_lines_alone() {
    let root = made("goes-on");
    let mut view = View::default();
    let mut see = || view.see(&root);
    let now = |status: Status| (status.outside.count, counts(&status));
    for i in 1..4 {
        line(&root, Log::Events.name(), &old(&format!("old{i}")));
        assert_eq!(now(see()), (i, [i - 1, 0, 1]));
        aged(&root, Log::Events);
        assert_eq!(now(see()), (i, [i - 1, 1, 0]));
        assert!(see().warning().unwrap().starts_with("1 line"));
        add(&root, &format!("new{i}"));
        assert_eq!(now(see()), (i, [i, 0, 0]));
        assert_eq!(see().warning(), None);
    }
    // Read anew the same is found.
    assert_eq!(counts(&alone(&root)), [3, 0, 0]);
}

/// Half a line is one, too, when both systems saw it.
#[test]
fn half_a_line_that_both_sides_of_a_fork_sealed_is_told_once() {
    let root = made("fork-half");
    let events = read(&root, Log::Events) + "{\"half\":";
    put(&root, Log::Events, &events);
    let other = twin(&root, "half");
    let before = read(&root, Log::Records);
    append(&other, Log::Events, event("theirs")).unwrap();
    let seal = read(&other, Log::Records)[before.len()..].to_owned();
    add(&root, "ours");
    put(&root, Log::Records, &(read(&root, Log::Records) + &seal));
    let status = alone(&root);
    assert_eq!((status.word(), status.halves.len()), ("forked", 1));
}

/// A break is one, whichever side of a fork saw it.
#[test]
fn a_break_that_one_side_of_a_fork_named_stays() {
    let root = made("fork-break");
    let other = twin(&root, "break");
    let whole = read(&root, Log::Events);
    let wrong = whole.replacen("SUBMITTED", "COMPLETED", 1);
    put(&other, Log::Events, &wrong);
    append(&root, Log::Events, event("ours")).unwrap();
    add(&other, "theirs");
    fs::copy(
        other.join(Log::Records.name()),
        root.join(Log::Records.name()),
    )
    .unwrap();
    // The record that was wrong is right again: only the break tells of it.
    let status = alone(&root);
    assert!(status.faults.is_empty(), "{status:?}");
    assert_eq!((status.word(), status.breaks.len()), ("broken", 1));
}

#[test]
fn a_seal_without_a_time_is_told_without_one() {
    let status = Status {
        sealed: super::check::Sealed {
            lines: 1,
            files: ["records/a.jsonl".to_owned()].into(),
            ..Default::default()
        },
        ..Status::default()
    };
    let want = "1 older line in 1 file was written without the chain and is sealed by it: a change would show";
    assert_eq!(status.say_sealed().as_deref(), Some(want));
}
