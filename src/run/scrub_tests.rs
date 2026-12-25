// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use std::time::UNIX_EPOCH;

const HOUR: Duration = Duration::from_secs(3600);

/// A state dir with one run, whose logs were last written an hour ago.
fn state(name: &str, files: &[(&str, &str)]) -> (crate::scratch::Scratch, PathBuf) {
    let root = crate::scratch::test_dir(name);
    let dir = root.join("logs/day/run");
    fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
        age(&dir.join(name));
    }
    (root, dir)
}

fn age(path: &Path) {
    let old = SystemTime::now() - HOUR;
    let times = fs::FileTimes::new().set_modified(old).set_accessed(old);
    let file = File::options().write(true).open(path).unwrap();
    file.set_times(times).unwrap();
}

const START: &str = "{\"type\":\"start\",\"run_id\":\"r1\"}\n";
const OUTPUT: &str = "one\nTOKEN=made-up\n\u{1b}[1mPASSWORD: up-made\u{1b}[0m\r\nend";
const BLANKED: &str = "one\nTOKEN=[redacted]\n\u{1b}[1mPASSWORD: [redacted]\u{1b}[0m\r\nend";

fn names(dir: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(dir).unwrap();
    entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn a_dry_run_counts_and_a_yes_blanks() {
    let (root, dir) = state(
        "scrub",
        &[
            ("actions.jsonl", START),
            ("stdout.log", OUTPUT),
            ("stdout.log.1", "SECRET=old"),
            ("stderr.log", "nothing\n"),
            ("other.txt", OUTPUT),
        ],
    );
    let path = dir.join("stdout.log");
    let before = fs::metadata(&path).unwrap();
    let files = names(&dir);
    let dirs = folders(&root, Some("r1")).unwrap();
    assert_eq!(dirs, BTreeSet::from([dir.clone()]));
    assert_eq!(folders(&root, None).unwrap(), dirs);
    assert!(folders(&root, Some("r2")).is_err());

    let dry = scrub(&dirs, false, SystemTime::now()).unwrap();
    assert_eq!((&dry["places"], &dry["files_read"]), (&json!(3), &json!(4)));
    assert_eq!(fs::read_to_string(&path).unwrap(), OUTPUT);
    let done = scrub(&dirs, true, SystemTime::now()).unwrap();
    assert_eq!(done["files"], dry["files"]);
    for doc in [&dry, &done] {
        let shown = format!("{doc}{}", text(doc));
        assert!(
            !shown.contains("made") && shown.contains("stdout.log.1"),
            "{shown}"
        );
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), BLANKED);
    assert_eq!(fs::read_to_string(dir.join("other.txt")).unwrap(), OUTPUT);
    let after = fs::metadata(&path).unwrap();
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
    #[cfg(windows)]
    assert_eq!(after.created().unwrap(), before.created().unwrap());
    assert_eq!(names(&dir), files);
    let again = scrub(&dirs, true, SystemTime::now()).unwrap();
    assert_eq!(again["places"], 0);
}

#[test]
fn a_run_that_may_go_on_is_left_alone() {
    let (root, dir) = state(
        "scrub-live",
        &[("actions.jsonl", START), ("stdout.log", OUTPUT)],
    );
    let dirs = folders(&root, None).unwrap();
    let out = dir.join("stdout.log");
    fs::write(&out, OUTPUT).unwrap();
    let live = scrub(&dirs, true, SystemTime::now()).unwrap();
    assert_eq!(
        (
            live["places"].as_u64(),
            live["left"].as_array().unwrap().len()
        ),
        (Some(0), 1)
    );
    assert_eq!(fs::read_to_string(&out).unwrap(), OUTPUT);
    // Its end was written: nothing more comes.
    fs::write(
        dir.join("actions.jsonl"),
        format!("{START}{{\"type\":\"end\"}}\n"),
    )
    .unwrap();
    assert_eq!(scrub(&dirs, true, SystemTime::now()).unwrap()["places"], 2);
    assert_eq!(fs::read_to_string(&out).unwrap(), BLANKED);
}

#[test]
fn what_cannot_be_replaced_is_named_and_kept() {
    let (_root, dir) = state("scrub-fail", &[("stdout.log", OUTPUT)]);
    let out = dir.join("stdout.log");
    // Windows replaces no file that is read-only, Linux none in a folder that
    // is.
    let locked = if cfg!(windows) { &out } else { &dir };
    let open = fs::metadata(locked).unwrap().permissions();
    let mut shut = open.clone();
    shut.set_readonly(true);
    fs::set_permissions(locked, shut).unwrap();
    let doc = scrub(&BTreeSet::from([dir.clone()]), true, UNIX_EPOCH + HOUR);
    fs::set_permissions(locked, open).unwrap();
    assert_eq!(doc.unwrap()["left"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read_to_string(&out).unwrap(), OUTPUT);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn the_command_wants_a_run_or_all() {
    let run = |args: &[&str]| execute(args.iter().map(OsString::from).collect());
    for args in [
        &["--scrub"][..],
        &["r1"],
        &["--scrub", "r1", "--all"],
        &["--scrub", "--all", "--now"],
        &["--scrub", "a", "b"],
    ] {
        assert_eq!(run(args).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}
