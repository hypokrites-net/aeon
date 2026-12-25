// SPDX-License-Identifier: BSD-3-Clause
use super::anchor::*;
use super::check::Status;
use super::tests::{add as record, forged, forked, made, put as write, read};
use super::*;
use crate::scratch::{Scratch, test_dir};
use chrono::{DateTime, Utc};
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);
/// So long that no writer adds a line by itself after the first.
const YEAR: u64 = 365 * 86_400;

/// A made-up clock: so many minutes after noon.
fn at(minutes: i64) -> DateTime<Utc> {
    let noon: DateTime<Utc> = "2026-12-20T12:00:00Z".parse().unwrap();
    noon + chrono::Duration::minutes(minutes)
}

/// The head of `root` as a note.
fn head(root: &Path) -> Note {
    let status = status(root);
    let (number, hash) = status.head.unwrap();
    Note::new(&status.id.unwrap(), number, &hash, crate::clock::now())
}

/// A head that is only made up.
fn some(number: u64, now: DateTime<Utc>) -> Note {
    Note::new("a-ledger", number, &format!("{number:064x}"), now)
}

/// What a writer does after its record, at a time of its own. Returns how
/// many places it claimed.
fn pass(root: &Path, note: &Note) -> usize {
    let jobs = {
        let _held = lock::take(root, LONG).unwrap();
        due(root, note)
    };
    let count = jobs.len();
    start(jobs, put);
    assert!(wait(Some(root), LONG));
    count
}

fn note(root: &Path) -> (String, bool) {
    note_now(root, &head(root), None, LONG, put).unwrap()
}

fn place(root: &Path) -> Place {
    load(root).unwrap().remove(0)
}

fn numbers(file: &Path) -> Vec<u64> {
    let text = fs::read_to_string(file).unwrap();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok()?["number"].as_u64())
        .collect()
}

fn verify(root: &Path, more: &[&str]) -> (String, i32) {
    let mut args: Vec<OsString> = vec!["--root".into(), root.into()];
    args.extend(more.iter().map(OsString::from));
    cli::verify(&args).unwrap()
}

/// `aeon ledger anchor WORDS`: what it prints, what it says, its exit code.
fn anchors(root: &Path, words: &[&str]) -> (String, String, i32) {
    let mut args: Vec<OsString> = words.iter().map(OsString::from).collect();
    args.extend(["--root".into(), root.into()]);
    let (text, warning, code) = anchor(&args).unwrap();
    (text, warning.unwrap_or_default(), code)
}

fn check(root: &Path) -> Status {
    let mut outside = Outside::gather(root, &[]);
    cli::check(root, None, &mut outside)
}

/// The faults that the places show, once the state dir itself has forgotten
/// every earlier head.
fn faults(root: &Path) -> Vec<(String, Option<u64>)> {
    let _ = fs::remove_file(note_file(root));
    let faults = check(root).faults;
    faults.into_iter().map(|f| (f.kind, f.number)).collect()
}

fn fault(kind: &str, number: u64) -> (String, Option<u64>) {
    (kind.into(), Some(number))
}

/// A chain of `start` and r1 to r7, noted at some of its 8 numbers in a file
/// outside of the state dir.
fn noted(name: &str, at: &[u64]) -> (Scratch, Scratch, PathBuf) {
    let root = test_dir(&format!("anchor-{name}"));
    let dir = test_dir(&format!("anchor-out-{name}"));
    let file = dir.join("notes.jsonl");
    for number in 2..=8 {
        record(&root, &format!("r{}", number - 1));
        if at.contains(&number) {
            if number == at[0] {
                add(&root, "usb", &file, YEAR).unwrap();
            }
            assert!(note(&root).1);
        }
    }
    assert_eq!(numbers(&file), at);
    (root, dir, file)
}

/// Make the chain anew from number `from` on, to `to`: every hash is right.
fn rewrite(root: &Path, from: u64, to: u64) {
    let mut prev: Option<String> = None;
    let mut text = String::new();
    for (n, line) in (1..=to).zip(read(root, Log::Records).lines()) {
        let new = match n < from {
            true => line.to_owned(),
            false => forged(line, "\"pass\"", "\"fail\"", prev.as_deref()),
        };
        let record: Value = serde_json::from_str(&new).unwrap();
        prev = record["lmhash"].as_str().map(str::to_owned);
        text += &(new + "\n");
    }
    write(root, Log::Records, &text);
}

fn cut(root: &Path, to: usize) {
    let text = read(root, Log::Records);
    write(
        root,
        Log::Records,
        &text.split_inclusive('\n').take(to).collect::<String>(),
    );
}

#[test]
fn a_note_is_one_line_that_says_what_the_format_says_and_nothing_else() {
    let (root, _dir, file) = noted("line", &[8]);
    let text = fs::read_to_string(&file).unwrap();
    let status = check(&root);
    let (number, hash) = status.head.clone().unwrap();
    let note: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(text, crate::canonical::text(&note) + "\n");
    let time = note["time"].as_str().unwrap();
    assert!(DateTime::parse_from_rfc3339(time).is_ok() && time.ends_with('Z'));
    assert_eq!(
        note,
        json!({"format": "aeon-anchor/1", "ledger": status.id, "number": number, "hash": hash, "time": time})
    );
    // The same for a person who sends it on by other means.
    let (printed, _, code) = anchors(&root, &["print"]);
    let mut printed: Value = serde_json::from_str(&printed).unwrap();
    printed["time"] = time.into();
    assert_eq!((printed, code), (note, 0));
}

#[test]
fn a_whole_chain_fits_every_note_and_the_newest_ones_age_is_said() {
    let (root, _dir, _file) = noted("whole", &[3, 6]);
    assert_eq!(faults(&root), []);
    let (text, code) = verify(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("less than a minute old, number 6 in anchor usb"),
        "{text}"
    );
    assert!(
        text.contains("the 2 records since could be cut off unseen"),
        "{text}"
    );
    let doc: Value = serde_json::from_str(&verify(&root, &["--json"]).0).unwrap();
    assert_eq!(
        (&doc["state"], &doc["anchors"]["newest"]["number"]),
        (&json!("whole"), &json!(6))
    );
    // Three hours later, by a clock that is made up.
    let mut outside = Outside::gather(&root, &[]);
    cli::check(&root, None, &mut outside);
    let later = crate::clock::now() + chrono::Duration::hours(3);
    assert!(outside.say(Some(8), later)[0].contains("fits: 3 h old"));
}

#[test]
fn without_a_place_one_line_says_what_does_not_show() {
    let root = test_dir("anchor-none");
    record(&root, "r1");
    let (text, code) = verify(&root, &[]);
    assert_eq!(
        (
            text.matches("no outside note: an end that was cut off")
                .count(),
            code
        ),
        (1, 0),
        "{text}"
    );
    assert!(anchors(&root, &["list"]).0.contains("no place is set up"));
    assert_eq!(anchors(&root, &["now"]).2, 1);
}

#[test]
fn an_end_that_was_cut_off_is_broken() {
    let (root, _dir, _file) = noted("cut", &[3, 6, 8]);
    cut(&root, 5);
    assert_eq!(faults(&root), [fault("cut off", 6)]);
    let (text, code) = verify(&root, &[]);
    assert_eq!(code, 3, "{text}");
    assert!(
        text.contains("cut off: number 6, anchor usb line 2: number 6 was noted at 2")
            && text.contains("the chain ends at number 5"),
        "{text}"
    );
    // What came after the newest note does not show.
    let (root, _dir, _file) = noted("cut-after", &[3, 5]);
    cut(&root, 5);
    assert_eq!(faults(&root), []);
    // Everything went, and the name of the ledger with it.
    write(&root, Log::Records, "");
    assert_eq!(faults(&root), [fault("cut off", 1)]);
}

#[test]
fn a_number_that_may_be_in_a_file_nobody_can_read_is_not_called_cut_off() {
    let (root, _dir, _file) = noted("damaged", &[3, 6]);
    cut(&root, 5);
    let archive = root.join("records/archive");
    fs::create_dir(&archive).unwrap();
    fs::write(archive.join("2026-11.jsonl.gz"), "no archive").unwrap();
    assert_eq!(faults(&root), []);
    let (text, code) = verify(&root, &[]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("anchor usb line 2 noted number 6 at 2"),
        "{text}"
    );
}

#[test]
fn a_chain_made_anew_from_a_number_on_is_broken_since_the_last_note_that_fits() {
    let (root, _dir, _file) = noted("anew", &[3, 5, 8]);
    rewrite(&root, 6, 8);
    assert_eq!(faults(&root), [fault("rewritten", 6)]);
    let (text, code) = verify(&root, &[]);
    assert!(
        code == 3 && text.contains("rewritten: number 6, anchor usb line 3: since number 6"),
        "{text}"
    );
    // The middle and all after it, and notes of the new chain behind.
    let (root, _dir, _file) = noted("anew-middle", &[3, 5, 8]);
    rewrite(&root, 4, 8);
    record(&root, "r8");
    assert!(note(&root).1);
    assert_eq!(faults(&root), [fault("rewritten", 4)]);
    // Made anew and shorter.
    let (root, _dir, _file) = noted("anew-short", &[3, 5, 8]);
    rewrite(&root, 4, 6);
    assert_eq!(faults(&root), [fault("rewritten", 4), fault("cut off", 7)]);
}

#[test]
fn a_note_of_a_lower_number_after_the_cut_does_not_hide_where_it_began() {
    let (root, _dir, _file) = noted("lower", &[3, 6]);
    rewrite(&root, 4, 5);
    let _ = fs::remove_file(note_file(&root));
    assert!(note(&root).1);
    record(&root, "new");
    assert_eq!(faults(&root), [fault("rewritten", 4)]);
}

#[test]
fn a_note_that_fits_says_nothing_about_a_lower_one_that_does_not() {
    let (root, _dir, file) = noted("below", &[8]);
    let mut other = head(&root);
    (other.number, other.hash) = (4, "0".repeat(64));
    let line = crate::canonical::to_string(&other).unwrap();
    let text = fs::read_to_string(&file).unwrap() + &line + "\n";
    fs::write(&file, text).unwrap();
    assert_eq!(faults(&root), [fault("rewritten", 4)]);
}

#[test]
fn another_chain_in_its_place_is_broken() {
    let (root, _dir, file) = noted("replaced", &[8]);
    let id = check(&root).id.unwrap();
    fs::remove_dir_all(root.join("records")).unwrap();
    let _ = fs::remove_file(note_file(&root));
    record(&root, "other");
    assert!(note(&root).1);
    let status = check(&root);
    assert_ne!(status.id, Some(id.clone()));
    assert_eq!(faults(&root), [fault("replaced", 1)]);
    assert!(
        verify(&root, &[])
            .0
            .contains(&format!("set up for the ledger {id}"))
    );
    // With the places gone too, the file still tells that it knows others.
    fs::remove_file(root.join("anchors.json")).unwrap();
    let only = fs::read_to_string(&file).unwrap();
    fs::write(&file, only.lines().next().unwrap()).unwrap();
    let (text, code) = verify(&root, &["--anchors", file.to_str().unwrap()]);
    assert_eq!(code, 4, "{text}");
    assert!(
        text.contains("holds no note of this ledger, only 1 of others"),
        "{text}"
    );
}

#[test]
fn a_file_of_notes_is_compared_without_being_set_up() {
    let (root, dir, file) = noted("given", &[3, 8]);
    fs::remove_file(root.join("anchors.json")).unwrap();
    let words = ["--anchors", file.to_str().unwrap()];
    assert_eq!(verify(&root, &words).1, 0);
    // As the shell of Windows writes it: two bytes for each character.
    let text = fs::read_to_string(&file).unwrap().replace('\n', "\r\n");
    let wide: Vec<u8> = std::iter::once(0xfeff)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let other = dir.join("wide");
    fs::write(&other, wide).unwrap();
    cut(&root, 5);
    let _ = fs::remove_file(note_file(&root));
    for file in [&file, &other] {
        let (text, code) = verify(&root, &["--anchors", file.to_str().unwrap()]);
        assert!(code == 3 && text.contains("cut off: number 6"), "{text}");
    }
    assert_eq!(verify(&root, &[]).1, 0);
    // It was asked for and is not there: that is not "whole".
    let gone = dir.join("gone");
    let (text, code) = verify(&root, &["--anchors", gone.to_str().unwrap()]);
    assert!(code == 1 && text.contains("was not read"), "{text}");
}

#[test]
fn a_line_is_added_once_an_hour_and_only_for_something_new() {
    let root = test_dir("anchor-hour");
    let dir = test_dir("anchor-out-hour");
    let file = dir.join("notes");
    add(&root, "usb", &file, 3600).unwrap();
    assert_eq!(pass(&root, &some(1, at(0))), 1);
    assert_eq!(pass(&root, &some(2, at(1))), 0);
    assert_eq!(pass(&root, &some(3, at(59))), 0);
    assert_eq!(pass(&root, &some(4, at(60))), 1);
    // Nothing new, however long it is.
    assert_eq!(pass(&root, &some(4, at(600))), 0);
    assert_eq!(pass(&root, &some(5, at(601))), 1);
    // A clock that was put back does not stop it, and it goes on by the hour.
    assert_eq!(pass(&root, &some(6, at(10))), 1);
    assert_eq!(pass(&root, &some(7, at(30))), 0);
    assert_eq!(pass(&root, &some(8, at(70))), 1);
    assert_eq!(numbers(&file), [1, 4, 5, 6, 8]);
    // Each place has a time of its own.
    let often = dir.join("often");
    assert_eq!(
        anchors(
            &root,
            &["add", "often", often.to_str().unwrap(), "--every", "10m"]
        )
        .2,
        0
    );
    assert_eq!(pass(&root, &some(9, at(80))), 1);
    assert_eq!(pass(&root, &some(10, at(89))), 0);
    assert_eq!(pass(&root, &some(11, at(90))), 1);
    assert_eq!((numbers(&often), numbers(&file).len()), (vec![9, 11], 5));
}

#[test]
fn a_record_brings_its_note_by_itself() {
    let root = test_dir("anchor-self");
    let dir = test_dir("anchor-out-self");
    let file = dir.join("notes");
    let (text, _, code) = anchors(&root, &["add", "usb", file.to_str().unwrap()]);
    assert!(
        code == 0 && text.contains("comes with the next record"),
        "{text}"
    );
    record(&root, "r1");
    assert!(wait(Some(&root), LONG));
    record(&root, "r2");
    assert!(wait(Some(&root), LONG));
    assert_eq!(numbers(&file), [2]);
    let status = check(&root);
    assert_eq!((status.word(), status.records), ("whole", 3));
    // At once when asked, and only once.
    assert_eq!(anchors(&root, &["now"]).2, 0);
    let (text, _, code) = anchors(&root, &["now", "usb"]);
    assert!(
        code == 0 && text.contains("nothing new, number 3"),
        "{text}"
    );
    assert_eq!(numbers(&file), [2, 3]);
    // Also when the place is not remembered as it was.
    fs::remove_file(root.join("anchors.json")).unwrap();
    assert_eq!(anchors(&root, &["add", "usb", file.to_str().unwrap()]).2, 0);
    assert_eq!(numbers(&file), [2, 3]);
}

#[test]
fn a_note_far_up_in_a_shared_file_is_not_added_again() {
    let (root, _dir, file) = noted("far", &[8]);
    let mut text = fs::read_to_string(&file).unwrap();
    let other = text.replace("\"ledger\":\"", "\"ledger\":\"x");
    text += &other.repeat(400);
    fs::write(&file, &text).unwrap();
    assert!(note(&root).0.contains("nothing new, number 8"));
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn many_writers_add_one_line() {
    let root = test_dir("anchor-many");
    let dir = test_dir("anchor-out-many");
    let file = dir.join("notes");
    add(&root, "usb", &file, 3600).unwrap();
    std::thread::scope(|s| {
        for t in 0..8 {
            let root = &root;
            s.spawn(move || (0..5).for_each(|i| record(root, &format!("r{t}-{i}"))));
        }
    });
    assert!(wait(Some(&root), LONG));
    assert_eq!(numbers(&file).len(), 1);
    let status = check(&root);
    assert_eq!((status.word(), status.records), ("whole", 41));
    assert_eq!(place(&root).lines, 1);
}

#[test]
fn a_place_that_is_away_costs_no_record_and_is_tried_again() {
    let root = test_dir("anchor-away");
    let dir = test_dir("anchor-out-away");
    let disk = dir.join("disk");
    fs::create_dir(&disk).unwrap();
    let file = disk.join("notes");
    add(&root, "usb", &file, 3600).unwrap();
    assert_eq!(pass(&root, &some(1, at(0))), 1);
    fs::rename(&disk, dir.join("away")).unwrap();
    assert_eq!(pass(&root, &some(2, at(60))), 1);
    let is = place(&root);
    assert!(is.failed.is_some() && is.number == 1, "{is:?}");
    assert!(!disk.exists());
    let (text, _, _) = anchors(&root, &["list"]);
    assert!(
        text.contains("the last attempt, at 2026-12-20T13:00:00Z, failed"),
        "{text}"
    );
    // Not with every record, and not only after an hour.
    assert_eq!(pass(&root, &some(3, at(64))), 0);
    assert_eq!(pass(&root, &some(3, at(65))), 1);
    // The folder is there and empty, as where a disk is not mounted: a new
    // file would hide that.
    fs::create_dir(&disk).unwrap();
    assert_eq!(pass(&root, &some(4, at(70))), 1);
    assert!(!file.exists() && place(&root).failed.is_some());
    fs::remove_dir(&disk).unwrap();
    fs::rename(dir.join("away"), &disk).unwrap();
    assert_eq!(pass(&root, &some(5, at(75))), 1);
    assert_eq!((numbers(&file), place(&root).failed), (vec![1, 5], None));
}

#[test]
fn a_place_that_cannot_be_read_is_a_warning() {
    let (root, _dir, file) = noted("unread", &[3, 8]);
    fs::remove_file(&file).unwrap();
    // The record is written all the same.
    record(&root, "r8");
    let (text, code) = verify(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("warning: anchor usb was not read")
            && text.contains("number 8 was noted there"),
        "{text}"
    );
    let (text, _, code) = anchors(&root, &["now"]);
    assert!(code == 1 && text.contains("usb: not noted"), "{text}");
    // Settings that are damaged stop no record either.
    fs::write(root.join("anchors.json"), "{").unwrap();
    record(&root, "r9");
    let (text, code) = verify(&root, &[]);
    assert!(
        code == 4 && text.contains("anchors.json is damaged"),
        "{text}"
    );
}

#[test]
fn a_place_that_only_reads_is_remembered_as_failed() {
    let (root, _dir, file) = noted("readonly", &[3]);
    let mut may = fs::metadata(&file).unwrap().permissions();
    let before = may.clone();
    may.set_readonly(true);
    fs::set_permissions(&file, may).unwrap();
    // Not for the administrator of a Unix system.
    let refused = fs::File::options().append(true).open(&file).is_err();
    let (_, all) = note(&root);
    let is = place(&root);
    fs::set_permissions(&file, before).unwrap();
    assert_eq!((all, is.failed.is_none()), (!refused, !refused));
    if refused {
        assert_eq!((numbers(&file), is.number), (vec![3], 3));
        assert!(
            verify(&root, &[])
                .0
                .contains("anchor usb: the last attempt, at")
        );
    }
}

/// A disk that is full after some bytes.
fn full(job: &Job) -> io::Result<Added> {
    let mut to = fs::File::options().append(true).open(job.file())?;
    io::Write::write_all(&mut to, b"{\"format\":\"aeon-anc")?;
    Err(io::ErrorKind::StorageFull.into())
}

#[test]
fn a_full_place_leaves_half_a_line_that_is_named_and_the_next_one_is_whole() {
    let (root, _dir, file) = noted("full", &[3]);
    let (text, all) = note_now(&root, &head(&root), None, LONG, full).unwrap();
    assert!(!all && text.contains("usb: not noted"), "{text}");
    assert!(place(&root).failed.is_some());
    assert!(note(&root).1);
    assert_eq!(numbers(&file), [3, 8]);
    let (text, code) = verify(&root, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("anchor usb line 2 is half a line or no note (1 such lines)"),
        "{text}"
    );
    assert!(text.contains("number 8 in anchor usb"), "{text}");
}

static GATE: Mutex<()> = Mutex::new(());

/// A share that does not answer for a long time.
fn slow(job: &Job) -> io::Result<Added> {
    let until = Instant::now() + LONG;
    // Not for good: who waits for it is late then, and is seen to be.
    while GATE.try_lock().is_err() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    put(job)
}

#[test]
fn a_slow_place_holds_up_nobody_and_gets_its_line_in_the_end() {
    let (root, _dir, file) = noted("slow", &[3]);
    let gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let began = Instant::now();
    let first = head(&root);
    let (text, all) = note_now(&root, &first, None, Duration::from_millis(50), slow).unwrap();
    assert!(
        !all && text.contains("usb: not noted: it did not answer"),
        "{text}"
    );
    // It still waits, and records are written meanwhile, outside of nothing.
    record(&root, "r8");
    record(&root, "r9");
    // No second one waits beside it.
    note_now(&root, &head(&root), None, Duration::ZERO, slow).unwrap();
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(place(&root).failed.is_some());
    assert!(!wait(Some(&root), Duration::ZERO));
    drop(gate);
    assert!(wait(Some(&root), LONG));
    assert_eq!((numbers(&file), place(&root).failed), (vec![3, 8], None));
    let status = check(&root);
    assert_eq!((status.word(), status.records), ("whole", 10));
}

#[test]
fn a_place_that_does_not_answer_is_not_waited_for_by_verify() {
    let (to, from) = std::sync::mpsc::channel::<()>();
    let read = move || {
        let _ = from.recv();
        Ok(Vec::new())
    };
    let mut outside = Outside::default();
    let place = Some(Place::default());
    let began = Instant::now();
    outside.read(
        vec![("usb".into(), place, Box::new(read))],
        Duration::from_millis(50),
    );
    assert!(began.elapsed() < Duration::from_secs(10));
    drop(to);
    assert!(outside.say(None, crate::clock::now())[1].contains("did not answer"));
}

#[test]
fn a_shared_file_keeps_the_ledgers_apart() {
    let (one, _dir, file) = noted("two", &[3, 8]);
    let two = test_dir("anchor-two-b");
    record(&two, "x");
    assert_eq!(
        anchors(&two, &["add", "share", file.to_str().unwrap()]).2,
        0
    );
    for (root, others) in [(&one, 1), (&two, 2)] {
        let (text, code) = verify(root, &[]);
        assert_eq!(code, 0, "{text}");
        assert!(
            text.contains(&format!("{others} notes of other ledgers passed over")),
            "{text}"
        );
    }
    let mut text = fs::read_to_string(&file).unwrap();
    text += &text.lines().next().unwrap().replace("anchor/1", "anchor/2");
    fs::write(&file, text).unwrap();
    assert!(verify(&one, &[]).0.contains("1 notes of a newer form"));
}

#[test]
fn a_place_that_lost_what_it_had_is_named() {
    let (root, _dir, file) = noted("lost", &[3, 5, 8]);
    let whole = fs::read_to_string(&file).unwrap();
    let lines: Vec<_> = whole.split_inclusive('\n').collect();
    let says = |text: String| {
        fs::write(&file, text).unwrap();
        let (text, code) = verify(&root, &[]);
        assert_eq!(code, 4, "{text}");
        text
    };
    let text = says(lines[..2].concat());
    assert!(
        text.contains("anchor usb went backwards: number 8 was noted"),
        "{text}"
    );
    assert!(
        text.contains("its last is number 5") && text.contains("lost lines: 1 of the 3"),
        "{text}"
    );
    let text = says(lines[0].to_owned() + lines[2]);
    assert!(
        text.contains("lost lines: 1 of the 3") && !text.contains("backwards"),
        "{text}"
    );
    assert!(says(String::new()).contains("its last is gone"));
    // A new line does not make up for it.
    record(&root, "r8");
    assert!(note(&root).1);
    assert!(verify(&root, &[]).0.contains("lost lines: 3 of the 4"));
    // Something else that stood there went.
    let (root, _dir, file) = noted("shorter", &[3]);
    let line = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        line.clone() + &line.replace("\"ledger\":\"", "\"ledger\":\"x"),
    )
    .unwrap();
    assert!(note(&root).1);
    let now = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        now.lines()
            .filter(|l| !l.contains(":\"x"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let (text, code) = verify(&root, &[]);
    assert!(code == 4 && text.contains("was shortened"), "{text}");
}

#[test]
fn a_place_is_a_new_file_or_one_of_notes_outside_of_the_state_dir() {
    let (root, dir, file) = noted("add", &[8]);
    let fails = |words: &[&str]| {
        let (_, why, code) = anchors(&root, words);
        assert_eq!(code, 1, "{words:?}");
        why
    };
    let path = |p: &Path| p.to_str().unwrap().to_owned();
    let other = dir.join("other");
    assert!(fails(&["add", "usb", &path(&other)]).contains("already"));
    assert!(!other.exists());
    assert!(fails(&["add", "in", &path(&root.join("inside"))]).contains("state folder"));
    assert!(!root.join("inside").exists());
    assert!(
        fails(&["add", "two", &path(&dir.join(".").join("notes.jsonl"))])
            .contains("usb has this file")
    );
    // Another way to write the same file.
    let again = match cfg!(windows) {
        true => dir.join("NOTES.JSONL"),
        false => dir
            .join("..")
            .join(dir.file_name().unwrap())
            .join("notes.jsonl"),
    };
    assert!(fails(&["add", "two", &path(&again)]).contains("usb has this file"));
    assert!(fails(&["add", "a b", &path(&other)]).contains("NAME is"));
    fails(&["add", "gone", &path(&dir.join("no/notes"))]);
    fails(&["add", "folder", &path(&dir)]);
    let letter = dir.join("letter");
    fs::write(&letter, "Dear all,\n").unwrap();
    assert!(fails(&["add", "letter", &path(&letter)]).contains("something else"));
    assert_eq!(fs::read_to_string(&letter).unwrap(), "Dear all,\n");
    assert!(fails(&["remove", "none"]).contains("no place none"));
    assert_eq!(load(&root).unwrap().len(), 1);
    // The file stays when the place goes.
    assert_eq!(anchors(&root, &["remove", "usb"]).2, 0);
    assert_eq!((load(&root).unwrap().len(), numbers(&file)), (0, vec![8]));
    for bad in [
        &["add", "x"][..],
        &["now", "--json"],
        &["list", "--every", "1h"],
        &["add", "x", "y", "--every", "10s"],
        &["add", "x", "y", "--every", "0h"],
        &["frobnicate"],
        &[],
    ] {
        let args: Vec<OsString> = bad.iter().map(OsString::from).collect();
        assert!(anchor(&args).is_err(), "{bad:?}");
    }
}

#[test]
fn a_state_dir_that_went_is_not_made_again() {
    let (root, _dir, _file) = noted("went", &[3]);
    let gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    note_now(&root, &head(&root), None, Duration::ZERO, slow).unwrap();
    fs::remove_dir_all(&*root).unwrap();
    drop(gate);
    assert!(wait(Some(&root), LONG));
    assert!(!root.exists());
}

/// Two systems wrote at once, and a place was told of either record: both
/// notes were true, and stay so when a later record joins the two.
#[test]
fn a_note_of_either_record_of_a_fork_fits_before_and_after_the_join() {
    for (log, more) in [
        (Log::Records, 1),
        (Log::Records, 3),
        // Here the row goes on behind the record that was read second.
        (Log::Events, 1),
        (Log::Events, 3),
    ] {
        let root = made("anchor-fork");
        let out = test_dir("anchor-out-fork");
        forked(&root, log, more);
        let id = status(&root).id.unwrap();
        let mut notes = Vec::new();
        for file in [Log::Records, Log::Events] {
            for line in read(&root, file).lines() {
                let e: Value = serde_json::from_str(line).unwrap();
                let hash = e["lmhash"].as_str().unwrap();
                notes.push(Note::new(&id, e["lmseq"].as_u64().unwrap(), hash, at(0)));
            }
        }
        let nines: Vec<_> = notes.iter().filter(|n| n.number == 9).collect();
        assert!(nines.len() == 2 && nines[0].hash != nines[1].hash);
        let (one, two) = (nines[0].clone(), nines[1].clone());
        let file = out.join("notes.jsonl");
        let judge = |notes: &[Note]| {
            let lines = notes
                .iter()
                .map(|n| serde_json::to_string(n).unwrap() + "\n");
            fs::write(&file, lines.collect::<String>()).unwrap();
            verify(&root, &["--anchors", file.to_str().unwrap()])
        };
        let one_way = |code: i32| {
            for told in [
                &notes[..],
                std::slice::from_ref(&one),
                std::slice::from_ref(&two),
            ] {
                let (text, said) = judge(told);
                assert!(
                    said == code && !text.contains("rewritten"),
                    "{log:?} {more} {text}"
                );
                assert!(text.contains("newest outside note that fits"), "{text}");
            }
            // `--head` knows both too.
            for n in [&one, &two] {
                let head = format!("9:{}", n.hash);
                assert_eq!(verify(&root, &["--head", &head]).1, code);
            }
            // A hash that neither had is still an alarm.
            let mut wrong = two.clone();
            wrong.hash = format!("{:064x}", 7);
            let (text, said) = judge(&[one.clone(), wrong]);
            assert!(said == 3 && text.contains("rewritten"), "{text}");
        };
        one_way(4);
        record(&root, "next");
        one_way(0);
        record(&root, "later");
        one_way(0);
    }
}

/// The folders that the settings of an account name are noted in without a
/// command, by that account alone and only while they are named.
#[test]
fn folders_of_the_settings_are_noted_by_themselves() {
    let home = test_dir("anchor-settings");
    let (root, usb, disk) = (home.join("state"), home.join("usb"), home.join("disk"));
    for dir in [&root, &usb, &disk] {
        fs::create_dir(dir).unwrap();
    }
    let text = |notes: &str| format!("[ledger]\nfolder = ~/state\nnotes = {notes}");
    let trial = crate::settings::tests::trial(&home, &text("~/usb, ~/disk"));
    record(&root, "r1");
    let id = status(&root).id.unwrap();
    let name = format!("aeon-ledger-{}.jsonl", &id[..8]);
    let files = [usb.join(&name), disk.join(&name)];
    let now = head(&root);
    assert!(wait(Some(&root), LONG));
    pass(&root, &now);
    assert_eq!(
        files.each_ref().map(|f| numbers(f).last().copied()),
        [Some(2); 2]
    );
    let names = |root: &Path| load(root).unwrap().into_iter().map(|p| p.name);
    assert_eq!(names(&root).collect::<Vec<_>>(), ["notes", "notes-2"]);
    assert_eq!(anchors(&root, &["list"]).0.lines().count(), 4);
    let (_, why, code) = anchors(&root, &["remove", "notes"]);
    assert!(
        code == 1 && why.contains("comes from your settings"),
        "{why}"
    );
    // One that is gone after its first note is not made again.
    fs::remove_file(&files[0]).unwrap();
    record(&root, "r2");
    let (said, all) = note(&root);
    assert!(!all && said.contains("notes: not noted"), "{said}");
    assert!(!files[0].exists());
    assert_eq!(numbers(&files[1]).last(), Some(&3));
    // Another ledger is no matter of these settings.
    let other = test_dir("anchor-settings-other");
    record(&other, "r1");
    assert!(names(&other).next().is_none());
    // Taken out of the settings it is written to no more, and not forgotten.
    drop(trial);
    let trial = crate::settings::tests::trial(&home, &text("~/usb"));
    record(&root, "r3");
    note(&root);
    assert_eq!(numbers(&files[1]).last(), Some(&3));
    assert_eq!(names(&root).count(), 2);
    drop(trial);
    let _trial = crate::settings::tests::trial(&home, "[ledger]\nfolder = ~/state");
    let mut gone = anchors(&root, &["remove", "notes-2"]);
    assert_eq!(gone.2, 0, "{}", gone.1);
    // The disk of a folder that never had a note is away: nothing is made.
    let _trial = crate::settings::tests::trial(&home, &text("~/away"));
    record(&root, "r4");
    gone = anchors(&root, &["now"]);
    assert_eq!(gone.2, 1, "{}", gone.0);
    assert!(!home.join("away").exists());
}
