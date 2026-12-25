// SPDX-License-Identifier: BSD-3-Clause
use super::pack::member;
use super::*;
use crate::scratch::{Scratch, test_dir};
use crate::store::records_file;

/// A state dir with these files of records.
fn state(name: &str, files: &[(&str, &[u8])]) -> Scratch {
    let root = test_dir(&format!("source-{name}"));
    fs::create_dir_all(ledger_dir(&root).join("archive")).unwrap();
    for (file, bytes) in files {
        fs::write(ledger_dir(&root).join(file), bytes).unwrap();
    }
    root
}

fn gz(members: &[(&str, &[u8])]) -> Vec<u8> {
    members
        .iter()
        .flat_map(|(n, b)| member(n, b).unwrap())
        .collect()
}

fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let pair = |(name, text): &(&str, &str)| ((*name).to_owned(), (*text).to_owned());
    files.iter().map(pair).collect()
}

// --------------------------------------------------------------- records

#[test]
fn packed_files_are_read_like_live_ones() {
    let packed = gz(&[("2026-11-01.jsonl", b"1\n"), ("2026-11-02.jsonl", b"2\n")]);
    let root = state(
        "packed",
        &[
            ("archive/2026-11.jsonl.gz", &packed),
            // Its packing was interrupted, and it grew since.
            ("2026-11-02.jsonl", b"2\n3\n"),
            ("records.jsonl", b"4\n"),
            ("notes.txt", b"none"),
        ],
    );
    let all = pairs(&[
        ("2026-11-01.jsonl", "1\n"),
        ("2026-11-02.jsonl", "2\n3\n"),
        ("records.jsonl", "4\n"),
    ]);
    assert_eq!(records(&root).unwrap(), all);
    assert_eq!(readable(&root), all);
    assert_eq!(folder(&ledger_dir(&root)).unwrap(), all);
    fs::write(ledger_dir(&root).join("2026-11-02.jsonl"), "3\n").unwrap();
    let why = records(&root).unwrap_err().0;
    assert!(why.contains("conflicting copies of 2026-11-02.jsonl"));
}

#[test]
fn only_a_missing_folder_is_empty() {
    let root = test_dir("source-missing");
    assert_eq!(records(&root).unwrap(), []);
    assert_eq!(readable(&root), []);
    assert_eq!(live(&root).unwrap(), []);
    assert!(!has_records(&root) && all(&root).is_err());
    assert!(place(&root).to_string().ends_with("records"));
    make_records(&root).unwrap();
    assert!(has_records(&root) && all(&root).unwrap().is_empty());
    let dir = ledger_dir(&root);
    fs::create_dir(dir.join("archive")).unwrap();
    fs::write(dir.join("a.jsonl"), "{}\n").unwrap();
    fs::write(dir.join("archive/2026-11.jsonl.gz"), "broken").unwrap();
    assert!(records(&root).is_err());
    assert_eq!(readable(&root), pairs(&[("a.jsonl", "{}\n")]));
}

#[test]
fn a_line_that_is_not_utf8_is_no_record_and_moves_no_other() {
    let raw = b"{\"a\":\"\xff\xc3\"}\n{\"a\":\"\xc3\xbc\"}\n";
    let root = state("bytes", &[("records.jsonl", raw)]);
    let text = records(&root).unwrap().remove(0).1;
    assert_eq!(text.len(), raw.len());
    let lines: Vec<_> = text.lines().map(serde_json::from_str::<Value>).collect();
    assert!(lines[0].is_err());
    assert_eq!(lines[1].as_ref().unwrap()["a"], "ü");
}

/// The live log is never packed, so it must stay readable at any size.
#[test]
fn a_live_log_over_the_limit_of_other_files_is_read() {
    let root = state("large", &[("records.jsonl", b"{\"a\":1}\n")]);
    // A hole: it takes no room on the disk.
    let file = File::options().write(true).open(records_file(&root));
    file.unwrap().set_len(JSONL_MAX + 1).unwrap();
    let files = records(&root).unwrap();
    assert_eq!(files[0].1.len() as u64, JSONL_MAX + 1);
    assert!(files[0].1.starts_with("{\"a\":1}\n"));
}

#[test]
fn a_member_expanding_past_its_limit_is_refused() {
    let dir = test_dir("source-member-large");
    let path = dir.join("2026-11.jsonl.gz");
    let big = vec![b'x'; 4096];
    fs::write(&path, gz(&[("2026-11-01.jsonl", &big)])).unwrap();
    assert!(fs::metadata(&path).unwrap().len() < 100);
    assert_eq!(members_within(&path, 4096, 4096).unwrap()[0].1, big);
    let err = members_within(&path, 4095, 1 << 20).unwrap_err();
    assert!(
        err.contains("member 2026-11-01.jsonl expands past 4095"),
        "{err}"
    );
}

#[test]
fn members_together_past_the_archive_limit_are_refused() {
    let day = vec![b'y'; 100];
    let packed = gz(&[("2026-11-01.jsonl", &day), ("2026-11-02.jsonl", &day)]);
    let root = state("members-large", &[("archive/2026-11.jsonl.gz", &packed)]);
    let dir = ledger_dir(&root);
    let path = dir.join("archive/2026-11.jsonl.gz");
    assert_eq!(members_within(&path, 100, 200).unwrap().len(), 2);
    let err = members_within(&path, 100, 199).unwrap_err();
    assert!(err.contains("past 199 bytes at 2026-11-02.jsonl"), "{err}");
    // The records apply the same limits.
    assert!(gather(&dir, 100, 199, Err).is_err());
    let all = gather(&dir, 100, 200, Err).unwrap();
    assert_eq!(all[1], ("2026-11-02.jsonl".into(), "y".repeat(100)));
}

#[test]
fn live_files_are_those_that_are_not_packed() {
    let root = state(
        "live",
        &[
            ("b.jsonl", b"{}\n"),
            ("a.jsonl", b""),
            ("archive/2026-11.jsonl.gz", b"never read"),
            ("a.json", b"{}"),
        ],
    );
    fs::create_dir(ledger_dir(&root).join("c.jsonl")).unwrap();
    let files = live(&root).unwrap();
    let said: Vec<_> = files
        .iter()
        .map(|f| (f.name.as_str(), f.len, f.linked))
        .collect();
    assert_eq!(
        said,
        [("records/a.jsonl", 0, false), ("records/b.jsonl", 3, false)]
    );
    let mut text = String::new();
    let mut file = files[1].open().unwrap();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "{}\n");
    assert_eq!(live(&root).unwrap(), files);
    fs::write(ledger_dir(&root).join("a.jsonl"), "{}\n").unwrap();
    assert_ne!(live(&root).unwrap(), files);
}

#[cfg(unix)]
#[test]
fn what_a_link_leads_to_is_marked() {
    use std::os::unix::fs::symlink;
    let root = state("linked", &[("a.jsonl", b"{}\n")]);
    let other = test_dir("source-linked-other");
    symlink(
        ledger_dir(&root).join("a.jsonl"),
        ledger_dir(&root).join("b.jsonl"),
    )
    .unwrap();
    symlink(ledger_dir(&root), ledger_dir(&other)).unwrap();
    let linked = |root: &Path| -> Vec<bool> {
        let files = live(root).unwrap();
        files.iter().map(|f| f.linked).collect()
    };
    assert_eq!(linked(&root), [false, true]);
    assert_eq!(linked(&other), [true, true]);
    // One that leads nowhere is no file, whatever the reason.
    symlink("none.jsonl", ledger_dir(&root).join("c.jsonl")).unwrap();
    symlink("d.jsonl", ledger_dir(&root).join("d.jsonl")).unwrap();
    assert_eq!(linked(&root), [false, true]);
}

// ------------------------------------------------------------- the event log

#[test]
fn the_event_log_is_read_past_what_is_no_event() {
    let root = test_dir("source-events");
    assert_eq!(events(&root).unwrap(), Vec::<Value>::new());
    assert_eq!(log_text(&root, Log::Events).unwrap(), None);
    let missing = events_len(&root).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let text = "{\"id\":\"1\"}\nno event\n[1]\n{\"id\":\"2\"}\n{\"id\":";
    fs::write(root.join("events.jsonl"), text).unwrap();
    let ids: Vec<_> = events(&root)
        .unwrap()
        .iter()
        .map(|e| e["id"].clone())
        .collect();
    assert_eq!(ids, ["1", "2"]);
    assert_eq!(events_len(&root).unwrap(), text.len() as u64);
    assert_eq!(log_text(&root, Log::Events).unwrap().unwrap(), text);
    let mut again = String::new();
    let mut file = log(&root, Log::Events).unwrap();
    file.read_to_string(&mut again).unwrap();
    assert_eq!(again, text);
}

#[test]
fn a_log_that_cannot_be_read_is_named() {
    let root = test_dir("source-unread");
    fs::create_dir(root.join("events.jsonl")).unwrap();
    let why = log_text(&root, Log::Events).unwrap_err().0;
    assert!(
        why.starts_with(&log_name(&root, Log::Events).to_string())
            && why.contains("events.jsonl: "),
        "{why}"
    );
}

// -------------------------------------------------------------- records.db

fn put(root: &Path, value: i64) {
    let made: Result<(), String> = rebuild_db(root, |conn| {
        let sql = format!("CREATE TABLE t (a); INSERT INTO t VALUES ({value})");
        conn.execute_batch(&sql).map_err(|e| e.to_string())
    });
    made.unwrap();
}

fn value(conn: &Connection) -> i64 {
    conn.query_row("SELECT a FROM t", [], |r| r.get(0)).unwrap()
}

#[test]
fn reading_makes_and_changes_no_database() {
    let root = test_dir("source-read");
    assert!(db(&root).is_err() && !has_db(&root));
    let missing = format!("{}: missing; run aeon ledger build first", db_name(&root));
    assert_eq!(built_db(&root).unwrap_err(), missing);
    assert_eq!(db_copy(&root).unwrap_err(), missing);
    assert!(!ledger_db(&root).exists());
    put(&root, 1);
    let before = fs::read(ledger_db(&root)).unwrap();
    let conn = db(&root).unwrap();
    assert_eq!(value(&conn), 1);
    assert!(conn.execute("UPDATE t SET a = 2", []).is_err());
    let copy = db_copy(&root).unwrap();
    copy.execute("UPDATE t SET a = 2", []).unwrap();
    assert_eq!(value(&copy), 2);
    assert_eq!(fs::read(ledger_db(&root)).unwrap(), before);
}

#[test]
fn a_change_of_the_tables_shows() {
    let root = test_dir("source-change");
    let none = db_stamp(&root);
    let made = db_to_change(&root).unwrap();
    made.execute_batch("CREATE TABLE t (a); INSERT INTO t VALUES (1)")
        .unwrap();
    let one = db_stamp(&root);
    assert_ne!(one, none);
    assert_eq!(db_stamp(&root), one);
    let built = built_db(&root).unwrap();
    built.execute_batch("CREATE TABLE u (a)").unwrap();
    assert_ne!(db_stamp(&root), one);
    assert_eq!(value(&db(&root).unwrap()), 1);
}

#[test]
fn a_build_that_fails_leaves_the_old_tables_alone() {
    let root = test_dir("source-rebuild");
    put(&root, 1);
    fs::write(ledger_db_building(&root), "of a build that was ended").unwrap();
    let failed: Result<(), String> = rebuild_db(&root, |conn| {
        conn.execute_batch("CREATE TABLE t (a)").unwrap();
        attach(conn, &root, "old").unwrap();
        let old: i64 = conn
            .query_row("SELECT a FROM old.t", [], |r| r.get(0))
            .unwrap();
        Err(format!("after {old}"))
    });
    assert_eq!(failed.unwrap_err(), "after 1");
    assert_eq!(value(&db(&root).unwrap()), 1);
    assert!(!ledger_db_building(&root).exists());
    put(&root, 2);
    assert_eq!(value(&db(&root).unwrap()), 2);
    assert!(!ledger_db_building(&root).exists());
}

/// The live view holds the file open for a moment, every two seconds.
#[test]
fn a_build_waits_for_who_reads_the_old_tables() {
    let root = test_dir("source-reader");
    put(&root, 1);
    let reader = db(&root).unwrap();
    let hold = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        value(&reader)
    });
    put(&root, 2);
    assert_eq!(hold.join().unwrap(), 1);
    assert_eq!(value(&db(&root).unwrap()), 2);
}

/// Another program, one that looks for viruses say, lets nobody have it.
#[cfg(windows)]
#[test]
fn a_build_waits_for_who_holds_the_old_tables() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = test_dir("source-held");
    put(&root, 1);
    let mut alone = File::options();
    let held = alone.read(true).share_mode(0).open(ledger_db(&root));
    let held = held.unwrap();
    let hold = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(held);
    });
    put(&root, 2);
    hold.join().unwrap();
    assert_eq!(value(&db(&root).unwrap()), 2);
}

#[test]
fn a_kept_copy_stays_as_it_was() {
    let root = test_dir("source-kept");
    let copy = root.join("prev.db");
    assert!(keep_db(&root, &copy).is_err() && kept_db(&copy).is_none());
    put(&root, 1);
    keep_db(&root, &copy).unwrap();
    put(&root, 2);
    assert_eq!(value(&kept_db(&copy).unwrap()), 1);
    fs::write(&copy, "").unwrap();
    assert!(kept_db(&copy).is_some_and(|conn| !conn.table_exists(None, "t").unwrap()));
    drop_kept_db(&copy);
    assert!(!copy.exists() && has_db(&root));
    drop_kept_db(&copy);
}

// ---------------------------------------------------- the files as they are

fn text(mut file: File) -> String {
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    text
}

#[test]
fn the_chain_gets_every_file_by_its_name_and_no_other() {
    let packed = gz(&[("2026-10-01.jsonl", b"{}\n")]);
    let root = state(
        "raw",
        &[
            ("a.jsonl", b"1\n"),
            ("notes.txt", b"none"),
            ("archive/2026-10.jsonl.gz", &packed),
            ("archive/x.jsonl", b"no file of the chain"),
        ],
    );
    fs::create_dir(ledger_dir(&root).join("folder.jsonl")).unwrap();
    fs::write(root.join("events.jsonl"), "22\n").unwrap();
    fs::write(root.join("chain.json"), "{}").unwrap();
    let raw = raw(&root).unwrap();
    let names: Vec<_> = raw.keys().map(String::as_str).collect();
    assert_eq!(names, ["events.jsonl", "records/a.jsonl"]);
    let a = &raw["records/a.jsonl"];
    assert_eq!(text(a.open().unwrap()), "1\n");
    assert_eq!(a.meta().unwrap().len(), 2);
    assert!(a.really().unwrap().ends_with("records/a.jsonl"));
    let all = [
        ("events.jsonl".to_owned(), 3),
        ("records/a.jsonl".into(), 2),
    ];
    assert_eq!(sizes(&root), all.into());

    assert_eq!(text(raw_named(&root, "events.jsonl").unwrap()), "22\n");
    assert_eq!(text(raw_named(&root, "records/a.jsonl").unwrap()), "1\n");
    let outside = ledger_dir(&root).join("a.jsonl");
    for name in [
        "chain.json",
        "records/notes.txt",
        "records/archive/x.jsonl",
        "records/../events.jsonl",
        "records/",
        "records/none.jsonl",
        "../events.jsonl",
        &outside.to_string_lossy(),
        &format!("records/{}", outside.display()),
        #[cfg(windows)]
        "records/a.jsonl:b.jsonl",
    ] {
        let e = raw_named(&root, name).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound, "{name}");
        assert!(flush(&root, name).is_err(), "{name}");
    }
    flush(&root, "records/a.jsonl").unwrap();
    // On Windows it would be there: a file inside of the file.
    let inside = ledger_dir(&root).join("a.jsonl:b.jsonl");
    if cfg!(windows) && fs::write(&inside, "x").is_ok() {
        assert!(raw_named(&root, "records/a.jsonl:b.jsonl").is_err());
    }
}

#[test]
fn a_pack_is_the_same_until_it_changes() {
    let packed = gz(&[("2026-10-01.jsonl", b"{}\n")]);
    let root = state(
        "packs",
        &[
            ("archive/2026-11.jsonl.gz", b"broken"),
            ("archive/2026-10.jsonl.gz", &packed),
            ("archive/MANIFEST.json", b"{}"),
        ],
    );
    let was = packs(&root);
    let files: Vec<_> = was.iter().map(|pack| pack.file.as_str()).collect();
    assert_eq!(files, ["2026-10.jsonl.gz", "2026-11.jsonl.gz"]);
    let day = ("2026-10-01.jsonl".to_owned(), b"{}\n".to_vec());
    assert_eq!(was[0].members().unwrap(), [day]);
    assert!(was[1].members().is_err());
    assert_eq!(packs(&root), was);
    let path = ledger_dir(&root).join("archive/2026-11.jsonl.gz");
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    assert_ne!(packs(&root), was);
    fs::write(path, "longer than it was").unwrap();
    assert_ne!(packs(&root)[1].len, was[1].len);
    assert_eq!(packs(&root.join("none")), []);
}

#[test]
fn a_line_that_is_added_stands_by_itself() {
    let root = test_dir("source-add");
    // Made to be locked: empty, and nothing is lost when it is there.
    made(&root, Log::Records).unwrap();
    assert!(has_log(&root, Log::Records) && !has_log(&root, Log::Events));
    add(&root, Log::Records, "1").unwrap();
    made(&root, Log::Records).unwrap();
    add(&root, Log::Records, "2").unwrap();
    assert_eq!(fs::read_to_string(records_file(&root)).unwrap(), "1\n2\n");
    let mut half = File::options()
        .append(true)
        .open(records_file(&root))
        .unwrap();
    half.write_all(b"{\"half").unwrap();
    add(&root, Log::Records, "3").unwrap();
    let all = fs::read_to_string(records_file(&root)).unwrap();
    assert_eq!(all, "1\n2\n{\"half\n3\n");
    // Who cannot write is told where.
    fs::create_dir(root.join("events.jsonl")).unwrap();
    let e = add(&root, Log::Events, "4").unwrap_err().to_string();
    assert!(e.contains("events.jsonl"), "{e}");
}

/// What makes a reader read again, and what does not.
#[test]
fn a_stamp_changes_with_its_own_files_alone() {
    let root = state("stamp", &[("a.jsonl", b"1\n")]);
    let now = |root: &Path| [stamp(root), events_stamp(root), db_stamp(root)];
    let changed = |was: &[Stamp; 3], is: &[Stamp; 3]| [0, 1, 2].map(|i| was[i] != is[i]);
    let mut was = now(&root);
    assert!(was[1] == Stamp::default() && was[2] == Stamp::default());
    let pack = "records/archive/2026-10.jsonl.gz";
    let mut text = String::from("longer than it was");
    for (file, expected) in [
        ("records/a.jsonl", [true, false, false]),
        ("records/b.jsonl", [true, false, false]),
        (pack, [true, false, false]),
        // The folder does not show that it was written again.
        (pack, [true, false, false]),
        ("events.jsonl", [false, true, false]),
        ("records.db", [false, false, true]),
        ("records.db-wal", [false, false, true]),
        ("history.jsonl", [false, false, false]),
    ] {
        text += ".";
        fs::write(root.join(file), &text).unwrap();
        let is = now(&root);
        assert_eq!(changed(&was, &is), expected, "{file}");
        was = is;
    }
    let both = events_stamp(&root).and(db_stamp(&root));
    assert!(both != events_stamp(&root) && both != db_stamp(&root));
    assert_eq!(both, events_stamp(&root).and(db_stamp(&root)));
}

#[test]
fn a_ledger_has_begun_with_the_first_of_its_files() {
    for file in ["events.jsonl", "records.db", "records"] {
        let root = test_dir(&format!("source-begun-{file}"));
        fs::write(root.join("history.jsonl"), "").unwrap();
        assert!(!begun(&root) && !crate::store::holds_records(&root));
        fs::write(root.join(file), "").unwrap();
        assert!(begun(&root) && crate::store::holds_records(&root), "{file}");
    }
}

// ------------------------------------------------- results of benchmark passes

#[test]
fn results_of_a_pass_are_kept_and_found_by_its_name() {
    let root = test_dir("source-ratings");
    assert!(ratings(&root).unwrap().is_empty());
    assert!(!has_rating(&root, "bench-1").unwrap());
    keep_rating(&root, "bench-1", b"1\n").unwrap();
    keep_rating(&root, "bench-1", b"2\n").unwrap();
    let dir = ledger_dir(&root).join("ratings");
    fs::write(dir.join("notes.txt"), "none").unwrap();
    fs::create_dir(dir.join("folder.jsonl")).unwrap();
    assert!(has_rating(&root, "bench-1").unwrap());
    let all = ratings(&root).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, "bench-1");
    assert_eq!(all[0].text().unwrap(), "2\n");
    let wrong = all[0].wrong(io::Error::other("odd")).to_string();
    assert!(wrong.contains("bench-1.jsonl") && wrong.contains("odd"));
    // They are no records of the chain.
    assert!(raw(&root).unwrap().is_empty() && sizes(&root).is_empty());
}
