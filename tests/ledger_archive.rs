// SPDX-License-Identifier: BSD-3-Clause
//! A1-ARCHIVE (T576): ledger files and task logs packed, verified, rebuilt
//! and restored, in temporary directories only.
use aeon::ledger::{archive, cost, db};
use chrono::NaiveDate;
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        let dest = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy(&p, &dest)
        } else {
            fs::copy(&p, &dest).unwrap();
        }
    }
}

/// Three dated ledger files (the newest still open) and three log days.
fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-archive-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    copy(Path::new("tests/fixtures/ledger-cost"), &dir);
    let l = aeon::store::ledger_dir(&dir);
    fs::rename(l.join("a.jsonl"), l.join("2026-11-02.jsonl")).unwrap();
    fs::copy(
        "tests/fixtures/ledger-db/a.jsonl",
        l.join("2026-11-23.jsonl"),
    )
    .unwrap();
    fs::copy(
        "tests/fixtures/ledger-db/b.jsonl",
        l.join("2026-12-07.jsonl"),
    )
    .unwrap();
    let logs = dir.join("logs");
    fs::create_dir_all(logs.join("2026-11-01/O2-T9/run")).unwrap();
    fs::write(
        logs.join("2026-11-01/O2-T9/run/out.log"),
        [0u8, 159, 146, 150, 10, 255],
    )
    .unwrap();
    fs::write(logs.join("2026-11-01/note.md"), "first day\n").unwrap();
    fs::create_dir_all(logs.join("2026-11-20")).unwrap();
    fs::write(logs.join("2026-11-20/a.log"), "x".repeat(5000)).unwrap();
    fs::create_dir_all(logs.join("2026-12-10")).unwrap();
    fs::write(logs.join("2026-12-10/recent.log"), "recent\n").unwrap();
    dir
}

fn opts(dry_run: bool) -> archive::Options {
    archive::Options {
        older_than: 14,
        dry_run,
        today: NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        archived_at: "2026-12-17T12:00:00Z".into(),
    }
}

/// Every table, `src` included, as text.
fn rows(root: &Path) -> Vec<String> {
    let c = Connection::open(aeon::store::ledger_db(root)).unwrap();
    let mut v = db::dump(&c).unwrap();
    let mut st = c
        .prepare("SELECT file, line FROM src ORDER BY 1, 2")
        .unwrap();
    let src = st
        .query_map([], |r| {
            Ok(format!(
                "src|{}|{}",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?
            ))
        })
        .unwrap();
    v.extend(src.map(Result::unwrap));
    v
}

fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    fn go(d: &Path, base: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                go(&p, base, out)
            } else {
                out.push((
                    p.strip_prefix(base).unwrap().display().to_string(),
                    fs::read(&p).unwrap(),
                ));
            }
        }
    }
    go(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        archive::sha256(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        archive::sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let long = vec![b'a'; 1000];
    assert_eq!(
        archive::sha256(&long),
        "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
    );
}

#[test]
fn archive_then_rebuild_gives_identical_rows() {
    let r = root("rebuild");
    let (_, c1) = cost::build(&r).unwrap();
    let before = rows(&r);
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert_eq!(rep.ledger_files, ["2026-11-02.jsonl", "2026-11-23.jsonl"]);
    assert!(
        rep.kept
            .iter()
            .any(|k| k.starts_with("records/2026-12-07.jsonl: still open"))
    );
    let l = aeon::store::ledger_dir(&r);
    assert!(!l.join("2026-11-02.jsonl").exists() && !l.join("2026-11-23.jsonl").exists());
    assert!(l.join("2026-12-07.jsonl").exists());
    let m: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(l.join("archive/MANIFEST.json")).unwrap())
            .unwrap();
    let files = m["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let a = &files[0];
    let orig = fs::read("tests/fixtures/ledger-cost/records/a.jsonl").unwrap();
    assert_eq!(a["file"], "2026-11-02.jsonl");
    assert_eq!(a["archive"], "2026-11.jsonl.gz");
    assert_eq!(a["sha256"], archive::sha256(&orig));
    assert_eq!(a["records"], 21);
    assert_eq!(a["archived_at"], "2026-12-17T12:00:00Z");
    assert!(a["db_rows"].as_i64().unwrap() > 0);
    // Both files are members of the month's archive, byte for byte.
    let mem = archive::members(&l.join("archive/2026-11.jsonl.gz")).unwrap();
    assert_eq!(mem.len(), 2);
    assert_eq!(mem[0], ("2026-11-02.jsonl".to_string(), orig));
    // From scratch: the database is the same without the live files.
    fs::remove_file(aeon::store::ledger_db(&r)).unwrap();
    let (_, c2) = cost::build(&r).unwrap();
    assert_eq!(rows(&r), before);
    assert_eq!(c2.to_json(), c1.to_json());
    // A second run moves nothing more.
    let again = archive::run(&r, &opts(false)).unwrap();
    assert!(again.ledger_files.is_empty());
}

#[test]
fn a_record_missing_from_the_db_blocks_its_file() {
    let r = root("missing");
    cost::build(&r).unwrap();
    let f = aeon::store::ledger_dir(&r).join("2026-11-02.jsonl");
    let mut text = fs::read_to_string(&f).unwrap();
    text.push_str("{\"event\":\"start\",\"run_id\":\"late\",\"task\":\"T9\"}\n");
    fs::write(&f, &text).unwrap();
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert_eq!(rep.ledger_files, ["2026-11-23.jsonl"]);
    assert!(
        rep.kept
            .iter()
            .any(|k| k == "records/2026-11-02.jsonl: line 22 is not in records.db")
    );
    assert_eq!(fs::read_to_string(&f).unwrap(), text);
    // No database, nothing archived.
    let r2 = root("nodb");
    let rep = archive::run(&r2, &opts(false)).unwrap();
    assert!(rep.ledger_files.is_empty());
    assert!(
        aeon::store::ledger_dir(&r2)
            .join("2026-11-02.jsonl")
            .exists()
    );
}

#[test]
fn a_corrupted_archive_blocks_removal() {
    let r = root("corrupt");
    cost::build(&r).unwrap();
    let arch = aeon::store::ledger_dir(&r).join("archive");
    fs::create_dir_all(&arch).unwrap();
    fs::write(arch.join("2026-11.jsonl.gz"), b"\x1f\x8b\x08\x00 truncated").unwrap();
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert!(rep.ledger_files.is_empty(), "{rep:?}");
    assert!(
        aeon::store::ledger_dir(&r)
            .join("2026-11-02.jsonl")
            .exists()
    );
    assert!(
        aeon::store::ledger_dir(&r)
            .join("2026-11-23.jsonl")
            .exists()
    );
    assert!(rep.kept.iter().any(|k| k.contains("archive check failed")));
    // A different copy already archived under the same name also blocks.
    let r = root("other");
    cost::build(&r).unwrap();
    let arch = aeon::store::ledger_dir(&r).join("archive");
    fs::create_dir_all(&arch).unwrap();
    let mut enc = flate2::GzBuilder::new()
        .filename("2026-11-02.jsonl")
        .write(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut enc, b"{\"other\":1}\n").unwrap();
    fs::write(arch.join("2026-11.jsonl.gz"), enc.finish().unwrap()).unwrap();
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert!(
        aeon::store::ledger_dir(&r)
            .join("2026-11-02.jsonl")
            .exists()
    );
    assert!(rep.kept.iter().any(|k| k.contains("different copy")));
}

#[test]
fn logs_are_packed_with_an_index_and_extract_round_trips() {
    let r = root("logs");
    let orig = fs::read(r.join("logs/2026-11-01/O2-T9/run/out.log")).unwrap();
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert_eq!(rep.log_days, ["2026-11-01", "2026-11-20"]);
    assert!(!r.join("logs/2026-11-01").exists());
    assert!(r.join("logs/2026-12-10/recent.log").exists());
    let idx: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(r.join("logs/archive/2026-11-01.index.json")).unwrap(),
    )
    .unwrap();
    let files = idx["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["path"], "logs/2026-11-01/O2-T9/run/out.log");
    assert_eq!(files[0]["size"], 6);
    assert_eq!(files[0]["sha256"], archive::sha256(&orig));
    let dest = archive::extract(&r, "logs/2026-11-01/O2-T9/run/out.log").unwrap();
    assert_eq!(fs::read(&dest).unwrap(), orig);
    // Never overwrites, and refuses paths outside logs/.
    assert!(archive::extract(&r, "logs/2026-11-01/O2-T9/run/out.log").is_err());
    assert!(archive::extract(&r, "logs/2026-11-01/../../records.db").is_err());
    assert!(archive::extract(&r, "logs/2026-11-01/nope.log").is_err());
    // A copy that no longer matches its index is not restored.
    let ip = r.join("logs/archive/2026-11-01.index.json");
    let tampered = fs::read_to_string(&ip)
        .unwrap()
        .replace(files[1]["sha256"].as_str().unwrap(), &"0".repeat(64));
    fs::write(&ip, tampered).unwrap();
    assert!(archive::extract(&r, "logs/2026-11-01/note.md").is_err());
    assert!(!r.join("logs/2026-11-01/note.md").exists());
}

#[test]
fn dry_run_moves_nothing_and_counts_savings() {
    let r = root("dry");
    cost::build(&r).unwrap();
    let before = tree(&r);
    let rep = archive::run(&r, &opts(true)).unwrap();
    assert_eq!(tree(&r), before);
    assert_eq!(rep.ledger_files.len(), 2);
    assert_eq!(rep.log_days, ["2026-11-01", "2026-11-20"]);
    assert!(rep.bytes_after > 0 && rep.bytes_after < rep.bytes_before);
    let text = rep.text(true);
    assert!(text.contains("would archive records/2026-11-02.jsonl"));
    assert!(text.contains("would archive logs/2026-11-20/"));
    assert!(text.contains("bytes saved"));
}

#[test]
fn extract_never_writes_outside_logs() {
    let r = root("escape");
    let arch = r.join("logs/archive");
    fs::create_dir_all(&arch).unwrap();
    let name = "2026-10-01/../../escape.txt";
    let body = b"planted\n";
    // A hand-made tar whose entry climbs out of logs/ (tar::Builder refuses).
    let mut h = tar::Header::new_old();
    h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
    h.set_size(body.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    let mut raw = h.as_bytes().to_vec();
    raw.extend_from_slice(body);
    raw.resize(512 * 2, 0);
    raw.extend_from_slice(&[0u8; 1024]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &raw).unwrap();
    fs::write(arch.join("2026-10-01.tar.gz"), gz.finish().unwrap()).unwrap();
    let idx = serde_json::json!({"files": [{"path": format!("logs/{name}"), "size": body.len(),
        "sha256": archive::sha256(body)}]});
    fs::write(arch.join("2026-10-01.index.json"), idx.to_string()).unwrap();
    assert!(archive::extract(&r, &format!("logs/{name}")).is_err());
    assert!(!r.join("escape.txt").exists());
}

#[test]
fn an_archived_day_is_removed_only_where_it_matches() {
    // Pack a day, then put the live files back as if the removal never ran.
    let r = root("resume");
    let day = r.join("logs/2026-11-01");
    let saved = tree(&day);
    archive::run(&r, &opts(false)).unwrap();
    for (p, b) in &saved {
        let f = day.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, b).unwrap();
    }
    // One file changed since it was packed, one is new: both stay.
    fs::write(day.join("note.md"), "edited\n").unwrap();
    fs::write(day.join("new.log"), "new\n").unwrap();
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert!(rep.log_days.contains(&"2026-11-01".to_string()));
    assert!(!day.join("O2-T9/run/out.log").exists());
    assert_eq!(fs::read_to_string(day.join("note.md")).unwrap(), "edited\n");
    assert!(day.join("new.log").exists());
    // An archive that no longer matches its index removes nothing, even a
    // live file the altered archive happens to hold.
    let gz = r.join("logs/archive/2026-11-01.tar.gz");
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut tb = tar::Builder::new(&mut enc);
        for (p, b) in [("2026-11-01/note.md", "edited\n"), ("2026-11-01/x", "y")] {
            let mut h = tar::Header::new_gnu();
            h.set_size(b.len() as u64);
            h.set_mode(0o644);
            tb.append_data(&mut h, p, b.as_bytes()).unwrap();
        }
        tb.finish().unwrap();
    }
    fs::write(&gz, enc.finish().unwrap()).unwrap();
    let before = tree(&day);
    let rep = archive::run(&r, &opts(false)).unwrap();
    assert_eq!(tree(&day), before);
    assert!(
        rep.kept
            .iter()
            .any(|k| k.contains("logs/2026-11-01: archive"))
    );
}
