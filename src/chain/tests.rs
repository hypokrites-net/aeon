// SPDX-License-Identifier: BSD-3-Clause
use super::check::{Status, Witness};
use super::write::append_within;
use super::*;
use serde_json::json;
use std::fs;
use std::time::Duration;

fn map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(map) => map,
        _ => panic!("an object"),
    }
}

pub(super) fn verdict(run: &str) -> Map<String, Value> {
    map(json!({"event": "verdict", "run_id": run, "verdict": "pass", "ts": "2026-12-20T00:00:00Z"}))
}

pub(super) fn event(run: &str) -> Map<String, Value> {
    map(
        json!({"specversion": "1.0", "type": "a2a.v1.TaskStatusUpdateEvent", "id": run,
        "lmrun": run, "lmtask": "T1", "time": "2026-12-20T00:00:00Z",
        "data": {"status": {"state": "TASK_STATE_SUBMITTED"}}}),
    )
}

pub(super) fn add(root: &Path, run: &str) {
    append(root, Log::Records, verdict(run)).unwrap();
}

pub(super) fn read(root: &Path, log: Log) -> String {
    fs::read_to_string(root.join(log.name())).unwrap()
}

pub(super) fn put(root: &Path, log: Log, text: &str) {
    fs::write(root.join(log.name()), text).unwrap();
}

pub(super) fn check(root: &Path) -> Status {
    cli::check(root, None, &mut Default::default())
}

/// Nothing was written to `log` for some minutes.
pub(super) fn aged(root: &Path, log: Log) {
    let file = fs::File::options().write(true).open(root.join(log.name()));
    let then = std::time::SystemTime::now() - Duration::from_secs(300);
    file.unwrap().set_modified(then).unwrap();
}

/// Without the notes of an earlier head: what the chain shows by itself.
pub(super) fn alone(root: &Path) -> Status {
    let _ = fs::remove_file(note_file(root));
    check(root)
}

/// A chain of `start`, r1..r4 in the records and e1..e3 between them.
pub(super) fn made(name: &str) -> crate::scratch::Scratch {
    let root = crate::scratch::test_dir(&format!("chain-{name}"));
    for i in 1..=4 {
        add(&root, &format!("r{i}"));
        if i < 4 {
            append(&root, Log::Events, event(&format!("e{i}"))).unwrap();
        }
    }
    root
}

pub(super) fn kinds(status: &Status) -> Vec<(&str, Option<u64>)> {
    let kind = |f: &'_ super::check::Fault| (f.number, f.kind.clone());
    let all: Vec<_> = status.faults.iter().map(kind).collect();
    let names = [
        "changed",
        "missing",
        "inserted",
        "out of order",
        "cut at the end",
    ];
    all.into_iter()
        .map(|(n, k)| (*names.iter().find(|name| **name == k).unwrap(), n))
        .collect()
}

#[test]
fn one_row_of_numbers_runs_through_both_files_and_every_hash_is_right() {
    let root = made("row");
    let status = check(&root);
    assert_eq!((status.word(), status.records), ("whole", 8), "{status:?}");
    let mut all: Vec<Value> = [Log::Records, Log::Events]
        .iter()
        .flat_map(|log| {
            let text = read(&root, *log);
            let lines: Vec<Value> = text
                .lines()
                .map(|l| {
                    let v: Value = serde_json::from_str(l).unwrap();
                    assert_eq!(l, crate::canonical::text(&v), "the line is canonical");
                    v
                })
                .collect();
            lines
        })
        .collect();
    all.sort_by_key(|r| r["lmseq"].as_u64());
    assert_eq!(
        (&all[0]["event"], &all[0]["what"]),
        (&json!("chain"), &json!("start"))
    );
    let mut prev = ZERO.to_owned();
    for (i, record) in all.iter().enumerate() {
        assert_eq!(record["lmseq"], i as u64 + 1);
        assert_eq!(record["lmprev"], prev.as_str());
        // The rule of the format, written out again: everything but the hash.
        let mut rest = record.clone();
        rest.as_object_mut().unwrap().remove("lmhash");
        let text = format!("aeon-ledger/1\n{}", crate::canonical::text(&rest));
        assert_eq!(
            record["lmhash"],
            crate::ledger::archive::sha256(text.as_bytes())
        );
        prev = record["lmhash"].as_str().unwrap().to_owned();
    }
    assert_eq!(status.head, Some((8, prev)));
    // A CloudEvents attribute is a text, a number or a boolean.
    for key in MEMBERS.iter().take(4) {
        let one = &all[1][*key];
        assert!(one.is_string() || one.is_u64(), "{key}: {one}");
    }
}

/// Hashed by another program from the rule in docs/PROTOCOL.md.
#[test]
fn a_record_written_elsewhere_has_the_hash_that_the_format_says() {
    let line = r#"{"agent":"Codex","event":"verdict","lmchain":"aeon-ledger/1 sha256","lmhash":"HASH","lmprev":"0000000000000000000000000000000000000000000000000000000000000000","lmseq":1,"note":"ä\n\"x\"","run_id":"r1","verdict":"pass"}"#;
    let known = "1e3a361cb17c906673960febfec02c77e75ed040e015ef75f0d83db7e9555870";
    let line = line.replace("HASH", known);
    assert_eq!(hash_of(&line, known).as_deref(), Some(known));
}

#[test]
fn a_name_a_reviewer_and_a_time_cannot_be_changed_unseen() {
    use crate::protocol::{bus::EventLog, dispatch};
    let root = crate::scratch::test_dir("chain-names");
    let mut landed = dispatch::EventRequest {
        kind: "change.merged".into(),
        task: "T1".into(),
        run: Some("r".into()),
        ..Default::default()
    };
    landed.title("tide tables").unwrap();
    landed.reviewer("Marlin").unwrap();
    landed.at("2026-12-19T00:00:00Z").unwrap();
    let log = EventLog(root.clone());
    let clock = Box::new(|| "2026-12-20T00:00:00.000Z".into());
    dispatch::event(&landed, vec![Box::new(log)], clock).unwrap();
    add(&root, "last");
    let good = read(&root, Log::Events);
    for (was, new) in [("tide", "tidy"), ("Marlin", "Martin"), ("12-19", "12-18")] {
        assert_eq!(good.matches(was).count(), 1, "{was}");
        put(&root, Log::Events, &good.replace(was, new));
        assert_eq!(kinds(&check(&root)), [("changed", Some(2))], "{was}");
    }
    put(&root, Log::Events, &good);
    assert!(kinds(&check(&root)).is_empty());
}

#[test]
fn a_record_that_is_changed_anywhere_is_the_first_place_that_is_wrong() {
    let root = made("changed");
    for log in [Log::Records, Log::Events] {
        let whole = read(&root, log);
        for (i, line) in whole.lines().enumerate() {
            let record: Value = serde_json::from_str(line).unwrap();
            let n = record["lmseq"].as_u64().unwrap();
            for (from, to) in [("2026-12-20T00", "2026-12-20T01"), ("\"ts\":", "\"tz\":")] {
                if !line.contains(from) {
                    continue;
                }
                put(
                    &root,
                    log,
                    &whole.replacen(line, &line.replace(from, to), 1),
                );
                let status = alone(&root);
                assert_eq!(kinds(&status), [("changed", Some(n))], "{line}");
                let first = status.first().unwrap();
                assert_eq!(
                    (first.file.as_str(), first.line),
                    (log.name(), Some(i as u64 + 1))
                );
            }
        }
        put(&root, log, &whole);
        assert_eq!(alone(&root).word(), "whole");
    }
}

/// `line` with other words, and with the hash that belongs to them.
pub(super) fn forged(line: &str, from: &str, to: &str, prev: Option<&str>) -> String {
    let mut record: Value = serde_json::from_str(&line.replace(from, to)).unwrap();
    let old = record["lmhash"].as_str().unwrap().to_owned();
    if let Some(prev) = prev {
        record["lmprev"] = prev.into();
    }
    let text = crate::canonical::text(&record);
    text.replace(&old, &hash_of(&text, &old).unwrap())
}

#[test]
fn a_record_with_a_new_hash_is_shown_by_the_next_one() {
    let root = made("forged");
    let whole = read(&root, Log::Records);
    let line = whole.lines().nth(2).unwrap();
    assert!(line.contains("r2"));
    let new = forged(line, "pass", "fail", None);
    assert_ne!(new, line);
    put(&root, Log::Records, &whole.replacen(line, &new, 1));
    let status = alone(&root);
    assert_eq!(kinds(&status), [("changed", Some(4))], "{status:?}");
}

#[test]
fn a_chain_that_was_made_anew_shows_only_to_who_knows_its_head() {
    let root = crate::scratch::test_dir("chain-anew");
    for run in ["a", "b", "c"] {
        add(&root, run);
    }
    let (number, hash) = check(&root).head.unwrap();
    let mut prev: Option<String> = None;
    let mut text = String::new();
    for line in read(&root, Log::Records).lines() {
        let new = forged(line, "pass", "fail", prev.as_deref());
        prev = serde_json::from_str::<Value>(&new).unwrap()["lmhash"]
            .as_str()
            .map(Into::into);
        text += &(new + "\n");
    }
    put(&root, Log::Records, &text);
    // The note of the last writer knows it.
    assert_eq!(kinds(&check(&root)), [("changed", Some(4))]);
    // The chain alone does not: that is what the head is kept elsewhere for.
    assert_eq!(alone(&root).word(), "whole");
    let known = Witness {
        who: "me".into(),
        number,
        hash,
    };
    assert_eq!(
        kinds(&cli::check(&root, Some(known), &mut Default::default())),
        [("changed", Some(4))]
    );
}

#[test]
fn a_record_that_is_gone_put_in_or_moved_is_told_as_that() {
    let root = made("moved");
    for log in [Log::Records, Log::Events] {
        let whole = read(&root, log);
        let lines: Vec<&str> = whole.lines().collect();
        let number = |i: usize| {
            let record: Value = serde_json::from_str(lines[i]).unwrap();
            record["lmseq"].as_u64().unwrap()
        };
        let try_with = |lines: &[&str], want: (&str, u64)| {
            put(&root, log, &(lines.join("\n") + "\n"));
            let status = alone(&root);
            assert_eq!(kinds(&status)[0], (want.0, Some(want.1)), "{status:?}");
            assert_eq!(
                cli::verify(&["--root".into(), root.as_os_str().into()])
                    .unwrap()
                    .1,
                3
            );
        };
        for i in 0..lines.len() {
            // The very last record is not missed by the chain itself.
            if number(i) < 8 {
                let mut gone = lines.clone();
                gone.remove(i);
                try_with(&gone, ("missing", number(i)));
            }
            let mut twice = lines.clone();
            twice.push(lines[i]);
            try_with(&twice, ("inserted", number(i)));
            if i > 0 {
                let mut moved = lines.clone();
                moved.swap(i, i - 1);
                try_with(&moved, ("out of order", number(i - 1)));
                // A line that never was in the chain, before one that is.
                let mut put_in = lines.clone();
                put_in.insert(i, r#"{"event":"verdict","run_id":"x","verdict":"pass"}"#);
                try_with(&put_in, ("inserted", number(i - 1) + 1));
            }
        }
        put(&root, log, &whole);
    }
    assert_eq!(alone(&root).word(), "whole");
}

#[test]
fn an_end_that_was_cut_off_is_told_by_every_one_who_knew_it() {
    let root = made("cut");
    let (number, hash) = check(&root).head.unwrap();
    let whole = read(&root, Log::Records);
    let short = &whole[..whole.trim_end().rfind('\n').unwrap() + 1];
    put(&root, Log::Records, short);
    let status = check(&root);
    assert_eq!(kinds(&status), [("cut at the end", Some(8))], "{status:?}");
    assert!(status.faults[0].text.contains("chain.json knows number 8"));
    assert_eq!(
        alone(&root).word(),
        "whole",
        "the chain alone cannot show it"
    );
    let args = |head: &str| {
        let words = [
            "--head".into(),
            head.into(),
            "--root".into(),
            root.as_os_str().into(),
        ];
        cli::verify(&words)
    };
    let (text, code) = args(&format!("{number}:{hash}")).unwrap();
    assert_eq!(code, 3);
    assert!(
        text.contains("cut at the end") && text.contains("the head you gave"),
        "{text}"
    );
    // records.db knows it too.
    put(&root, Log::Records, &whole);
    add(&root, "r5");
    crate::ledger::db::build(&root).unwrap();
    put(&root, Log::Records, &whole);
    let status = alone(&root);
    assert!(
        status.faults[0].text.contains("records.db knows number 9"),
        "{status:?}"
    );
    for bad in ["8", "0:x", "8:abc", "x:y"] {
        assert!(args(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_head_is_one_line_that_verify_takes_again() {
    let root = made("head");
    let words = |json: bool| {
        let mut words = vec!["--root".into(), root.as_os_str().to_owned()];
        words.extend(json.then(|| "--json".into()));
        words
    };
    let (line, warning, code) = head(&words(false)).unwrap();
    assert_eq!((warning, code, line.lines().count()), (None, 0, 1));
    let (number, hash) = line.trim_end().split_once(':').unwrap();
    assert_eq!((number, hash.len()), ("8", 64));
    let doc: Value = serde_json::from_str(&head(&words(true)).unwrap().0).unwrap();
    assert_eq!((&doc["number"], &doc["hash"]), (&json!(8), &json!(hash)));
    // It stays right when more was written since.
    add(&root, "later");
    let mut args = words(false);
    args.extend(["--head".into(), line.trim_end().into()]);
    assert_eq!(verify(&args).unwrap().1, 0);
    let empty = crate::scratch::test_dir("chain-head-empty");
    let (line, why, code) = head(&["--root".into(), empty.as_os_str().into()]).unwrap();
    assert!(line.is_empty() && code == 1 && why.unwrap().contains("next record"));
}

#[test]
fn an_event_may_be_the_first_record_of_a_new_folder() {
    let root = crate::scratch::test_dir("chain-new");
    let state = root.join("state");
    append(&state, Log::Events, event("e")).unwrap();
    let status = check(&state);
    assert_eq!((status.word(), status.records), ("whole", 2), "{status:?}");
}

/// A file beside the records that some part of Aeon writes by itself would
/// show as lines of an older Aeon.
#[test]
fn every_file_of_records_has_the_one_writer() {
    let sources = |dir: &Path| {
        let mut out = Vec::new();
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => dirs.push(path),
                    false => out.push(path),
                }
            }
        }
        out
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // Logs of runs, benchmarks and helpers, none of them below records/.
    let others = [
        "bench/grade.rs",
        "bench/rate.rs",
        "discover/dispatch.rs",
        // The load of the computer.
        "machine/stretch.rs",
        "run.rs",
        "run/condition.rs",
        "run/log.rs",
        "run/policy.rs",
        "run/supervise.rs",
        // For the chain alone: tests/ledger_door.rs looks who asks it to.
        "ledger/source.rs",
        // To places outside of the state dir.
        "chain/anchor.rs",
        "chain/anchor/cli.rs",
    ];
    for path in sources(&root) {
        let name = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        let code = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
        if name.ends_with("tests.rs") || others.contains(&name.as_str()) {
            continue;
        }
        assert!(
            !code.contains(&[".append(", "true)"].concat()),
            "{name} appends to a file"
        );
    }
}

#[test]
fn many_writers_at_once_make_one_chain() {
    let root = crate::scratch::test_dir("chain-many");
    std::thread::scope(|s| {
        for t in 0..8 {
            let root = &root;
            s.spawn(move || {
                for i in 0..12 {
                    let name = format!("t{t}-{i}");
                    match (t + i) % 2 {
                        0 => append(root, Log::Records, verdict(&name)),
                        _ => append(root, Log::Events, event(&name)),
                    }
                    .unwrap();
                }
            });
        }
    });
    let status = alone(&root);
    assert_eq!(
        (status.word(), status.records),
        ("whole", 8 * 12 + 1),
        "{status:?}"
    );
    let all = read(&root, Log::Records) + &read(&root, Log::Events);
    for t in 0..8 {
        for i in 0..12 {
            assert!(all.contains(&format!("\"t{t}-{i}\"")));
        }
    }
}

#[test]
fn a_write_that_was_cut_off_anywhere_leaves_a_whole_chain() {
    let root = made("half");
    let whole = read(&root, Log::Records);
    let last = whole.trim_end().rfind('\n').unwrap() + 1;
    let line = &whole[last..];
    let note = {
        // The state before the last record was written.
        put(&root, Log::Records, &whole[..last]);
        fs::remove_file(note_file(&root)).unwrap();
        check(&root);
        whole[..last].to_owned()
    };
    for cut in (1..line.len())
        .step_by(41)
        .chain([line.len() - 2, line.len() - 1])
    {
        put(&root, Log::Records, &format!("{note}{}", &line[..cut]));
        let status = alone(&root);
        assert!(
            !status.broken() && status.outside.count == 0,
            "{cut}: {status:?}"
        );
        let complete = cut == line.len() - 1;
        assert_eq!(status.halves.len(), usize::from(!complete), "{cut}");
        // The next one stands on a line of its own, and nothing is lost.
        add(&root, "next");
        let status = check(&root);
        assert_eq!(status.word(), "whole", "{cut}: {status:?}");
        assert_eq!(status.halves.len(), usize::from(!complete));
        // The number of the half line is given to the one that is whole.
        assert_eq!(status.records, 9);
        let text = read(&root, Log::Records);
        assert!(text.contains(&line[..cut]), "the half line is kept");
        let next: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(next["run_id"], "next");
    }
}

#[test]
fn an_old_folder_is_sealed_as_it_is() {
    let root = crate::scratch::test_dir("chain-old");
    let dir = crate::store::ledger_dir(&root);
    fs::create_dir_all(&dir).unwrap();
    let old = "{\"event\":\"verdict\",\"run_id\":\"o\",\"verdict\":\"pass\"}\n";
    fs::write(dir.join("2026-11-01.jsonl"), old.repeat(3)).unwrap();
    fs::write(dir.join("records.jsonl"), old).unwrap();
    // Without a line end, as a program may have left it.
    fs::write(root.join("events.jsonl"), "{\"type\":\"x\"}").unwrap();
    assert_eq!(check(&root).word(), "none");
    append(&root, Log::Events, event("e")).unwrap();
    // Not one old byte was touched.
    assert!(read(&root, Log::Records).starts_with(old));
    assert!(read(&root, Log::Events).starts_with("{\"type\":\"x\"}\n{"));
    assert_eq!(
        fs::read_to_string(dir.join("2026-11-01.jsonl")).unwrap(),
        old.repeat(3)
    );
    let status = check(&root);
    assert_eq!(
        (status.word(), status.sealed_files, status.records),
        ("whole", 3, 2),
        "{status:?}"
    );
    // What was sealed shows when it is changed, made shorter or taken away.
    let path = dir.join("2026-11-01.jsonl");
    let other = old.repeat(3).replacen("pass", "fail", 1);
    for (text, kind, how) in [
        (Some(other), "changed", "it was changed since number 1"),
        (Some(old.repeat(2)), "changed", "it was cut since number 1"),
        (None, "missing", "the file went since number 1"),
    ] {
        match text {
            Some(text) => fs::write(&path, text).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }
        let status = alone(&root);
        assert_eq!(kinds(&status), [(kind, None)], "{status:?}");
        assert_eq!(status.faults[0].file, "records/2026-11-01.jsonl");
        assert!(status.faults[0].text.starts_with(how), "{status:?}");
    }
}

#[test]
fn an_archive_keeps_the_chain_checkable() {
    let root = crate::scratch::test_dir("chain-archive");
    let dir = crate::store::ledger_dir(&root);
    fs::create_dir_all(&dir).unwrap();
    for day in ["2026-10-30", "2026-11-01", "2026-12-01"] {
        let line = format!("{{\"event\":\"verdict\",\"run_id\":\"{day}\",\"verdict\":\"pass\"}}\n");
        fs::write(dir.join(format!("{day}.jsonl")), line).unwrap();
    }
    add(&root, "one");
    crate::ledger::db::build(&root).unwrap();
    let packed = crate::ledger::archive::run(
        &root,
        &crate::ledger::archive::Options {
            older_than: 14,
            dry_run: false,
            today: "2026-12-18".parse().unwrap(),
            archived_at: "2026-12-18".into(),
        },
    );
    assert_eq!(packed.unwrap().ledger_files.len(), 2);
    let status = check(&root);
    assert_eq!(
        (status.word(), status.sealed_files),
        ("whole", 3),
        "{status:?}"
    );
    // The next writer finds the files gone, and nothing wrong with that.
    add(&root, "two");
    let status = check(&root);
    assert_eq!((status.word(), status.records), ("whole", 3), "{status:?}");
    // A damaged archive is told as not read, not as a changed record.
    fs::write(dir.join("archive/2026-11.jsonl.gz"), "x").unwrap();
    let status = check(&root);
    assert_eq!(status.word(), "unchecked", "{status:?}");
    add(&root, "three");
    assert!(!check(&root).broken());
}

#[test]
fn a_line_of_an_older_aeon_is_kept_told_and_sealed() {
    let root = made("older");
    for (log, line) in [
        (
            Log::Records,
            r#"{"event":"verdict","run_id":"old","verdict":"pass"}"#,
        ),
        (Log::Events, r#"{"type":"x","id":"old"}"#),
    ] {
        put(&root, log, &format!("{}{line}\n", read(&root, log)));
        aged(&root, log);
    }
    let status = check(&root);
    assert_eq!(
        (status.word(), status.outside.count, status.unsealed()),
        ("outside", 2, 2),
        "{status:?}"
    );
    assert!(
        status
            .warning()
            .unwrap()
            .contains("an older Aeon or another program")
    );
    assert_eq!(
        cli::verify(&["--root".into(), root.as_os_str().into()])
            .unwrap()
            .1,
        4
    );
    add(&root, "new");
    let status = check(&root);
    assert_eq!(
        (status.word(), status.outside.count, status.unsealed()),
        ("whole", 2, 0),
        "{status:?}"
    );
    // Sealed lines are no alarm; `verify` still tells of them.
    assert_eq!(status.warning(), None);
    let args = ["--root".into(), root.as_os_str().into()];
    let (text, code) = cli::verify(&args).unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("2 older lines in 2 files were written without the chain"));
    // A new one is, and is told alone.
    let new = r#"{"event":"note","run_id":"late"}"#;
    put(
        &root,
        Log::Records,
        &format!("{}{new}\n", read(&root, Log::Records)),
    );
    aged(&root, Log::Records);
    let status = check(&root);
    assert_eq!(
        (status.word(), status.outside.count, status.unsealed()),
        ("outside", 3, 1)
    );
    assert!(
        status
            .warning()
            .unwrap()
            .starts_with("1 line was not written")
    );
    add(&root, "newer");
    assert_eq!(check(&root).warning(), None);
    // It still counts as what it says.
    let runs = crate::history::storage::read_ledger(&root).unwrap().0.runs;
    assert!(runs.contains_key("old") && runs.contains_key("new"));
    assert!(!format!("{runs:?}").contains("lmseq"), "{runs:?}");
    // Sealed: from now on a change shows.
    let text = read(&root, Log::Events).replace("\"id\":\"old\"", "\"id\":\"odd\"");
    put(&root, Log::Events, &text);
    assert_eq!(kinds(&alone(&root)), [("changed", None)]);
}

/// The note says which lines came while the last record was written. Until
/// they are sealed, only that tells them from a line that was put in.
#[test]
fn a_line_that_waits_in_the_note_was_not_put_in() {
    let root = made("waits");
    let text = read(&root, Log::Records);
    let end = text.trim_end().rfind('\n').unwrap() + 1;
    let line = r#"{"event":"note","run_id":"old"}"#;
    let (before, last) = text.split_at(end);
    put(&root, Log::Records, &format!("{before}{line}\n{last}"));
    assert_eq!(kinds(&check(&root)), [("inserted", Some(7))]);
    let path = note_file(&root);
    let mut note: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    note["waits"] = json!([{"file": Log::Records.name(), "from": end, "bytes": line.len(),
        "line": before.lines().count() + 1}]);
    fs::write(&path, note.to_string()).unwrap();
    aged(&root, Log::Records);
    let status = check(&root);
    assert_eq!(
        (status.word(), status.outside.count, status.unsealed()),
        ("outside", 1, 1),
        "{status:?}"
    );
}

/// Two systems that write one folder without seeing each other's lock: each
/// takes the same number behind the same record. `more`: how many records the
/// first writes until the other's line shows. Returns that line.
pub(super) fn forked(root: &Path, log: Log, more: usize) -> String {
    let other = crate::scratch::test_dir("chain-other");
    for file in [Log::Records.name(), Log::Events.name(), "chain.json"] {
        fs::create_dir_all(other.join(file).parent().unwrap()).unwrap();
        fs::copy(root.join(file), other.join(file)).unwrap();
    }
    let before = read(&other, log);
    append(&other, log, verdict("theirs")).unwrap();
    let line = read(&other, log)[before.len()..].to_owned();
    for i in 0..more {
        add(root, &format!("ours{i}"));
    }
    put(root, log, &format!("{}{line}", read(root, log)));
    line
}

#[test]
fn two_systems_that_write_at_once_make_a_fork_that_the_next_record_joins() {
    for (log, more) in [
        (Log::Records, 1),
        (Log::Records, 3),
        // This file is read first: the row goes on behind the second record.
        (Log::Events, 1),
        (Log::Events, 3),
    ] {
        let root = made("fork");
        let line = forked(&root, log, more);
        let status = check(&root);
        assert_eq!(status.word(), "forked", "{log:?} {more} {status:?}");
        assert_eq!(status.open_fork().unwrap().number, 9);
        assert_eq!(super::status(&root).word(), "forked");
        add(&root, "next");
        let status = check(&root);
        assert!(status.faults.is_empty() && status.breaks.is_empty());
        let head = status.head.clone().unwrap();
        assert_eq!(
            (status.word(), status.forks[0].joined, head.0),
            ("whole", Some(9 + more as u64), 10 + more as u64),
            "{log:?} {more} {status:?}"
        );
        assert_eq!(status.records, head.0 + 1);
        // One like it that another system writes in that moment is a second.
        let own: Vec<_> = read(&root, Log::Records)
            .lines()
            .filter_map(|l| {
                let e: Value = serde_json::from_str(l).unwrap();
                e["what"].is_string().then(|| e["nonce"].to_string())
            })
            .collect();
        assert!(own.len() == 2 && own[0].len() > 30 && own[0] != own[1]);
        let text = cli::verify(&["--root".into(), root.as_os_str().into()]).unwrap();
        let says = format!("whole, forked at 9 and joined at {}: ", 9 + more);
        assert!(text.0.starts_with(&says) && text.1 == 0, "{text:?}");
        assert!(text.0.contains("neither saw the other's lock"));
        // It is said once, and the chain goes on.
        add(&root, "later");
        let status = alone(&root);
        assert_eq!((status.word(), status.forks.len()), ("whole", 1));
        // Both records count.
        let runs = crate::history::storage::read_ledger(&root).unwrap().0.runs;
        assert!(runs.contains_key("ours0"));
        assert!(log == Log::Events || runs.contains_key("theirs"));
        // Joined, the other record can no longer go or change.
        let text = read(&root, log);
        put(&root, log, &text.replace(&line, ""));
        assert_eq!(check(&root).word(), "broken");
        put(&root, log, &text.replace("theirs", "thairs"));
        assert_eq!(check(&root).word(), "broken");
    }
}

/// Only a whole record behind the same one is a fork.
#[test]
fn a_second_record_with_a_number_is_else_no_fork() {
    let root = made("no-fork");
    let line = forked(&root, Log::Records, 1);
    let text = read(&root, Log::Records);
    for (wrong, first) in [
        // What it says was changed.
        (text.replace("theirs", "thairs"), Some(9)),
        // It stands there twice.
        (format!("{text}{line}"), Some(9)),
        // It names another record before it.
        (
            text.replace(
                &line,
                &forged(line.trim_end(), "theirs", "theirs", Some(super::ZERO)),
            ),
            Some(9),
        ),
    ] {
        put(&root, Log::Records, &wrong);
        let status = check(&root);
        assert_eq!(kinds(&status), [("inserted", first)], "{status:?}");
    }
}

/// An older Aeon knows no lock: its line may come between two of ours, at
/// any moment. That is no sign of a change.
#[test]
fn an_older_aeon_that_writes_at_the_same_time_breaks_nothing() {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = made("race");
    let (done, begun) = (AtomicBool::new(false), AtomicBool::new(false));
    let lines = std::thread::scope(|s| {
        let old = s.spawn(|| {
            let mut lines = 0;
            while !done.load(Ordering::Relaxed) || lines == 0 {
                let path = root.join(Log::Records.name());
                let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
                file.write_all(b"{\"event\":\"note\",\"run_id\":\"old\"}\n")
                    .unwrap();
                lines += 1;
                begun.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(5));
            }
            lines
        });
        while !begun.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        for i in 0..15 {
            add(&root, &format!("new{i}"));
        }
        done.store(true, Ordering::Relaxed);
        old.join().unwrap()
    });
    add(&root, "last");
    let status = alone(&root);
    assert_eq!(
        (status.word(), status.outside.count),
        ("whole", lines),
        "{status:?}"
    );
    let text = read(&root, Log::Records);
    assert!((0..15).all(|i| text.contains(&format!("\"new{i}\""))));
}

#[test]
fn what_is_wrong_never_keeps_a_record_out_and_is_named_once() {
    let root = made("break");
    let whole = read(&root, Log::Events);
    let bad = whole.replacen("TASK_STATE_SUBMITTED", "TASK_STATE_COMPLETED", 1);
    put(&root, Log::Events, &bad);
    add(&root, "after");
    let status = check(&root);
    assert_eq!(
        (status.word(), status.breaks.len()),
        ("broken", 1),
        "{status:?}"
    );
    let named = &status.breaks[0];
    assert_eq!(named.number, 9);
    assert_eq!(
        (named.faults[0].kind.as_str(), named.faults[0].number),
        ("changed", Some(3))
    );
    assert_eq!(status.head.as_ref().unwrap().0, 10);
    // Named once, not before every record.
    add(&root, "more");
    fs::remove_file(note_file(&root)).unwrap();
    add(&root, "and more");
    assert_eq!(check(&root).breaks.len(), 1);
    // Putting it right again does not take the break back.
    put(&root, Log::Events, &whole);
    let status = check(&root);
    assert!(status.faults.is_empty() && status.broken(), "{status:?}");
    assert!(
        status
            .warning()
            .unwrap()
            .contains("broken: changed: number 3")
    );
    // The figures say it, and leave nothing out.
    let mut doc = json!({"runs": 1});
    note(&root, &mut doc);
    assert_eq!(doc["chain"]["state"], "broken");
    assert!(
        crate::report::with_chain("text".into(), &doc).contains("\nthe ledger's chain is broken")
    );
    let page = crate::report::render("hourly", &root, None, crate::report::Format::Json).unwrap();
    assert!(page.contains("\"state\":\"broken\""), "{page}");
    let built = crate::report::build::build("hourly", &root, None).unwrap();
    let html = fs::read_to_string(built.html.unwrap()).unwrap();
    assert!(html.contains("<p role=\"alert\"><strong>the ledger's chain is broken"));
    let runs = crate::history::storage::read_ledger(&root).unwrap().0.runs;
    assert!(
        ["r1", "after", "more", "and more"]
            .iter()
            .all(|r| runs.contains_key(*r))
    );
}

#[test]
fn numbers_that_were_cut_off_are_not_given_again() {
    let root = made("again");
    let whole = read(&root, Log::Records);
    put(&root, Log::Records, whole.lines().next().unwrap());
    add(&root, "after");
    let status = check(&root);
    assert_eq!(status.head.as_ref().unwrap().0, 10, "{status:?}");
    assert_eq!(status.breaks.len(), 1);
    // All of it gone, and still no new beginning.
    fs::remove_file(root.join(Log::Records.name())).unwrap();
    fs::remove_file(root.join(Log::Events.name())).unwrap();
    add(&root, "last");
    let status = check(&root);
    assert_eq!((status.word(), status.head.unwrap().0), ("broken", 12));
}

#[test]
fn a_chain_that_cannot_be_locked_takes_the_record_without_a_number() {
    let root = made("locked");
    let held = lock::take(&root, Duration::ZERO).unwrap();
    append_within(
        &root,
        Log::Records,
        verdict("waits"),
        Duration::from_millis(5),
        None,
    )
    .unwrap();
    assert!(said().is_some());
    drop(held);
    aged(&root, Log::Records);
    let status = check(&root);
    assert_eq!((status.word(), status.outside.count), ("outside", 1));
    assert!(
        status.outside.why[0].contains("held the chain's lock"),
        "{status:?}"
    );
    add(&root, "next");
    let status = check(&root);
    assert_eq!(
        (status.outside.count, status.unsealed()),
        (1, 0),
        "{status:?}"
    );
    assert!(!status.outside.why.is_empty());
}

#[test]
fn a_place_that_cannot_be_written_is_an_error_that_names_the_file() {
    let root = crate::scratch::test_dir("chain-refused");
    fs::create_dir_all(root.join("records/records.jsonl")).unwrap();
    let err = append(&root, Log::Records, verdict("r")).unwrap_err();
    assert!(err.to_string().contains("records.jsonl"), "{err}");
    // An event has a file of its own: it is kept, and says what it lacks,
    // without the name of the folder.
    append(&root, Log::Events, event("e")).unwrap();
    let text = read(&root, Log::Events);
    let line: Value = serde_json::from_str(&text).unwrap();
    let why = line["lmchain"].as_str().unwrap();
    assert!(
        why.starts_with("none: records") && !why.contains("chain-refused"),
        "{why}"
    );
    let file = root.join("file");
    fs::write(&file, "x").unwrap();
    let err = append(&file, Log::Records, verdict("r")).unwrap_err();
    assert!(err.to_string().contains("file"), "{err}");
}

/// The numbers in a file that cannot be read are not known.
#[test]
fn no_number_is_given_twice_while_a_file_cannot_be_read() {
    let root = made("unread");
    let events = root.join(Log::Events.name());
    let kept = root.join("kept");
    fs::rename(&events, &kept).unwrap();
    // A folder in its place cannot be read as a file on any system.
    fs::create_dir(&events).unwrap();
    let _ = fs::remove_file(note_file(&root));
    assert_eq!(check(&root).word(), "unchecked");
    add(&root, "meanwhile");
    fs::remove_dir(&events).unwrap();
    fs::rename(&kept, &events).unwrap();
    aged(&root, Log::Records);
    let status = check(&root);
    assert_eq!(
        (status.word(), status.outside.count),
        ("outside", 1),
        "{status:?}"
    );
    add(&root, "after");
    let status = check(&root);
    assert!(!status.broken() && status.head.unwrap().0 == 10);
}

/// A file that is there and that this program may not read may hold the last
/// numbers.
#[test]
fn a_file_that_may_not_be_read_keeps_its_numbers() {
    let root = made("locked");
    append(&root, Log::Prompt, event("p")).unwrap();
    let path = root.join(Log::Prompt.name());
    #[cfg(windows)]
    let kept = {
        use std::os::windows::fs::OpenOptionsExt;
        let mut open = fs::OpenOptions::new();
        open.read(true).share_mode(0).open(&path).unwrap()
    };
    #[cfg(unix)]
    let mode = |mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    };
    #[cfg(unix)]
    mode(0o000);
    // The superuser of a Unix reads everything.
    let hidden = fs::read(&path).is_err();
    let _ = fs::remove_file(note_file(&root));
    add(&root, "meanwhile");
    #[cfg(windows)]
    drop(kept);
    #[cfg(unix)]
    mode(0o600);
    let status = check(&root);
    assert!(!status.broken(), "{status:?}");
    assert_eq!(status.outside.count, u64::from(hidden), "{status:?}");
}

/// The next writer looks at the last record itself, not only at its file's
/// length and time.
#[test]
fn a_last_record_that_was_changed_is_named_by_the_next() {
    let root = made("last");
    let path = root.join(Log::Records.name());
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    let text = read(&root, Log::Records);
    let end = text.trim_end().rfind('\n').unwrap() + 1;
    let (before, last) = text.split_at(end);
    let last = last.replace("pass", "fail");
    put(&root, Log::Records, &format!("{before}{last}"));
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    add(&root, "after");
    let status = check(&root);
    assert_eq!(kinds(&status), [("changed", Some(8))], "{status:?}");
    assert_eq!(status.breaks.len(), 1);
}

/// The live view asks again and again, and never waits.
#[test]
fn the_live_view_gets_the_state_from_a_thread() {
    let root = made("seen");
    let wait = |word: &str| {
        for _ in 0..500 {
            if seen(&root).is_some_and(|s| s.word() == word) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };
    assert!(wait("whole"));
    let text = read(&root, Log::Events).replacen("SUBMITTED", "COMPLETED", 1);
    put(&root, Log::Events, &text);
    assert!(wait("broken"));
}

#[test]
fn a_note_that_is_gone_damaged_or_old_costs_only_a_reading() {
    let root = made("note");
    let old = fs::read_to_string(note_file(&root)).unwrap();
    add(&root, "a");
    for text in [
        Some(""),
        Some("{\"v\":1"),
        Some("[]"),
        Some(old.as_str()),
        None,
    ] {
        match text {
            Some(text) => fs::write(note_file(&root), text).unwrap(),
            None => fs::remove_file(note_file(&root)).unwrap(),
        }
        let before = check(&root).records;
        add(&root, "b");
        let status = check(&root);
        assert_eq!(
            (status.word(), status.records),
            ("whole", before + 1),
            "{status:?}"
        );
    }
}

#[test]
fn a_record_cannot_bring_its_own_place() {
    let root = made("claims");
    let mut claims = verdict("claims");
    for key in MEMBERS {
        claims.insert(key.into(), json!("7"));
    }
    append(&root, Log::Records, claims).unwrap();
    let last: Value =
        serde_json::from_str(read(&root, Log::Records).lines().last().unwrap()).unwrap();
    assert_eq!(last["lmseq"], 9);
    assert!(last["lmorigin"].is_null() && last["lmsig"].is_null());
    assert_eq!(check(&root).word(), "whole");
}

#[test]
fn members_and_methods_of_later_versions_are_covered_or_said() {
    let root = crate::scratch::test_dir("chain-later");
    add(&root, "a");
    let text = read(&root, Log::Records);
    let line = text.lines().last().unwrap();
    // A signature or an origin in the record is part of what is hashed.
    let signed = forged(
        line,
        "\"lmprev\"",
        "\"lmorigin\":\"o\",\"lmsig\":\"s\",\"lmprev\"",
        None,
    );
    put(&root, Log::Records, &text.replace(line, &signed));
    assert_eq!(alone(&root).word(), "whole");
    put(
        &root,
        Log::Records,
        &text.replace(line, &signed.replace("\"s\"", "\"t\"")),
    );
    assert_eq!(kinds(&alone(&root)), [("changed", Some(2))]);
    // A method this version does not know is neither right nor wrong.
    let other = line.replace("sha256", "sha3");
    put(&root, Log::Records, &text.replace(line, &other));
    let status = alone(&root);
    assert_eq!(
        (status.word(), status.unknown),
        ("unchecked", 1),
        "{status:?}"
    );
    add(&root, "b");
    let status = check(&root);
    assert!(!status.broken() && status.records == 3, "{status:?}");
}

#[test]
fn the_follower_sees_what_is_added_and_what_is_changed() {
    let root = made("follow");
    assert_eq!(status(&root).records, 8);
    append(&root, Log::Events, event("e9")).unwrap();
    add(&root, "r9");
    let now = status(&root);
    assert_eq!((now.word(), now.records), ("whole", 10), "{now:?}");
    // Half a line may still be on its way.
    let text = read(&root, Log::Records);
    put(&root, Log::Records, &format!("{text}{{\"event\":"));
    assert_eq!(status(&root).word(), "whole");
    put(
        &root,
        Log::Records,
        &format!("{text}{{\"event\":\"note\",\"run_id\":\"x\"}}\n"),
    );
    aged(&root, Log::Records);
    assert_eq!(status(&root).word(), "outside");
    // An old record, with the file as long as before.
    put(&root, Log::Records, &text.replacen("r2", "rx", 1));
    let now = status(&root);
    assert_eq!(
        (now.word(), kinds(&now)[0].0),
        ("broken", "changed"),
        "{now:?}"
    );
}

#[test]
fn a_new_record_that_is_wrong_is_told_when_it_is_read() {
    let root = made("follow-new");
    assert_eq!(status(&root).word(), "whole");
    let whole = read(&root, Log::Records);
    add(&root, "r9");
    let text = read(&root, Log::Records);
    let line = text.strip_prefix(&whole).unwrap();
    put(
        &root,
        Log::Records,
        &format!("{whole}{}", line.replace("pass", "fail")),
    );
    let now = status(&root);
    assert_eq!(kinds(&now), [("changed", Some(9))], "{now:?}");
}

#[test]
fn records_db_is_compared_with_the_records() {
    let root = crate::scratch::test_dir("chain-index");
    let end = json!({"event": "end", "run_id": "a", "exit": 0, "ts": "2026-12-20T00:00:00Z",
        "tokens": {"in": 5, "out": 6}});
    append(&root, Log::Records, map(end)).unwrap();
    append(&root, Log::Events, event("e")).unwrap();
    crate::ledger::db::build(&root).unwrap();
    assert_eq!(check(&root).index, None);
    // Records after the build are not in it yet: nothing wrong with that.
    add(&root, "later");
    assert_eq!(check(&root).index, None);
    let db = rusqlite::Connection::open(crate::store::ledger_db(&root)).unwrap();
    db.execute("UPDATE run SET tokens_out = 1 WHERE run_id = 'a'", [])
        .unwrap();
    drop(db);
    let status = check(&root);
    assert!(status.index.unwrap().contains("the first is run of run a"));
    let (text, code) = verify(&["--root".into(), root.as_os_str().into()]).unwrap();
    assert!(code == 4 && text.contains("aeon ledger build"), "{text}");
    crate::ledger::db::build(&root).unwrap();
    assert_eq!(
        verify(&["--root".into(), root.as_os_str().into()])
            .unwrap()
            .1,
        0
    );
}

#[test]
fn checking_writes_nothing() {
    let root = made("reads");
    crate::ledger::db::build(&root).unwrap();
    let all = || {
        let mut out = Vec::new();
        for dir in [root.to_path_buf(), crate::store::ledger_dir(&root)] {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    };
    let before = all();
    check(&root);
    status(&root);
    assert!(before == all());
    let empty = crate::scratch::test_dir("chain-reads-empty");
    assert_eq!(check(&empty).word(), "none");
    assert_eq!(fs::read_dir(&*empty).unwrap().count(), 0);
}

#[test]
fn what_a_run_used_of_its_plan_is_made_again_from_the_records() {
    let root = crate::scratch::test_dir("chain-quota");
    let reading = crate::sessions::Quota {
        agent: "Codex".into(),
        window: "primary".into(),
        used_pct: 12.5,
        resets_at: Some("2026-12-26T00:00:00Z".into()),
        observed_at: "2026-12-22T03:00:00Z".into(),
        source: "rollout".into(),
        unavailable_since: None,
        probe_failed_at: None,
    };
    crate::ledger::quota::Dispatch {
        agent: "Codex",
        run_id: "r",
        phase: "start",
        observed_at: "2026-12-22T03:00:01Z",
        source: "rollout",
    }
    .record(
        &root,
        [("primary", Ok(reading)), ("secondary", Err("no reading"))].into(),
    )
    .unwrap();
    let error = crate::agents::QuotaError {
        agent: "Codex".into(),
        run_id: "r".into(),
        window: Some("primary"),
        resets_at: None,
        matched_text: "usage limit".into(),
    };
    let id = crate::ledger::quota::record_error(&root, &error).unwrap();
    let db = crate::store::ledger_db(&root);
    let rows = || {
        let conn = rusqlite::Connection::open(&db).unwrap();
        [
            "quota WHERE source = 'rollout'",
            "quota_dispatch",
            "quota_error",
        ]
        .map(|table| {
            let mut query = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let n = query.column_count();
            let mut rows: Vec<String> = query
                .query_map([], |r| {
                    let cell = |i| r.get_ref(i).map(|v| format!("{v:?}"));
                    (0..n)
                        .map(cell)
                        .collect::<Result<Vec<_>, _>>()
                        .map(|c| c.join("|"))
                })
                .unwrap()
                .map(Result::unwrap)
                .filter(|row| table != "quota WHERE source = 'rollout'" || row.contains("12.5"))
                .collect();
            rows.sort();
            rows
        })
    };
    let before = rows();
    assert_eq!(before.each_ref().map(Vec::len), [1, 2, 1], "{before:?}");
    assert!(before[2][0].contains(&format!(
        "{:?}",
        rusqlite::types::ValueRef::Text(id.as_bytes())
    )));
    fs::remove_file(&db).unwrap();
    crate::ledger::db::build(&root).unwrap();
    assert_eq!(rows(), before);
    // They are no events that a reader does not know.
    let ledger = crate::history::storage::read_ledger(&root).unwrap().0;
    assert_eq!((ledger.unknown, ledger.malformed), (0, 0));
}

#[test]
fn runs_that_name_no_agent_are_counted_and_no_fault() {
    let root = made("nameless");
    let args = |more: &[&str]| {
        let mut all: Vec<std::ffi::OsString> = vec!["--root".into(), root.as_os_str().into()];
        all.extend(more.iter().map(Into::into));
        verify(&all).unwrap()
    };
    let before: Value = serde_json::from_str(&args(&["--json"]).0).unwrap();
    let named = before["no_agent"].as_u64().unwrap();
    let mut known = verdict("somebody");
    known.insert("agent".into(), "Codex".into());
    append(&root, Log::Records, known).unwrap();
    add(&root, "nobody");
    let (text, code) = args(&[]);
    let line = format!("no agent: {}", named + 1);
    assert!(code == 0 && text.contains(&line), "{text}");
    let doc: Value = serde_json::from_str(&args(&["--json"]).0).unwrap();
    assert_eq!(doc["no_agent"], named + 1);
}
