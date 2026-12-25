// SPDX-License-Identifier: BSD-3-Clause
//! Keep live logs small without losing anything.
//!
//! `ledger archive` packs closed records/*.jsonl files whose every record is
//! confirmed in records.db (a `src` or `skip` row by file and line) into
//! records/archive/<YYYY-MM>.jsonl.gz, one gzip member per file with the file
//! name in the member header, so [`sources`] can give `ledger build` the same
//! (name, text) pairs it read before archiving. Task log days older than
//! `--older-than` go into logs/archive/<day>.tar.gz with an index of every
//! file. Nothing is removed until the archive on disk has been re-read and
//! its count and sha256 match the original.

use crate::bounded::{JSONL_MAX, STATE_MAX, read_text};
pub use crate::chain::sha256;
use chrono::{Datelike, NaiveDate};
use flate2::{Compression, GzBuilder, bufread::GzDecoder};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

/// One archive run's settings; `today` is a parameter so tests fix it.
#[derive(Debug, Clone)]
pub struct Options {
    pub older_than: i64,
    pub dry_run: bool,
    pub today: NaiveDate,
    pub archived_at: String,
}

/// What moved (or would move, on a dry run) and what stayed and why.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub ledger_files: Vec<String>,
    pub log_days: Vec<String>,
    pub kept: Vec<String>,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl Report {
    pub fn text(&self, dry_run: bool) -> String {
        let verb = if dry_run { "would archive" } else { "archived" };
        let mut out = String::new();
        for f in &self.ledger_files {
            out.push_str(&format!("{verb} records/{f}\n"));
        }
        for d in &self.log_days {
            out.push_str(&format!("{verb} logs/{d}/\n"));
        }
        for k in &self.kept {
            out.push_str(&format!("kept {k}\n"));
        }
        out.push_str(&format!(
            "{} ledger files, {} log days, {} bytes -> {} bytes, {} bytes saved\n",
            self.ledger_files.len(),
            self.log_days.len(),
            self.bytes_before,
            self.bytes_after,
            self.bytes_before.saturating_sub(self.bytes_after)
        ));
        out
    }
}

// ---------------------------------------------------------------- ledger

/// Records in a file the way `db::import` counts them: non-empty lines.
fn record_lines(text: &str) -> Vec<i64> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, _)| (i + 1) as i64)
        .collect()
}

/// Largest decompressed size of all members of one archive together.
pub const ARCHIVE_MAX: u64 = 4 * JSONL_MAX;

/// Every gzip member of an archive as (file name from the header, bytes).
/// A member that expands past [`JSONL_MAX`], or members past
/// [`ARCHIVE_MAX`] together, are refused, never truncated.
pub fn members(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    members_within(path, JSONL_MAX, ARCHIVE_MAX)
}

fn members_within(
    path: &Path,
    member_max: u64,
    total_max: u64,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let err = |e: io::Error| format!("{}: {e}", path.display());
    let mut reader = BufReader::new(fs::File::open(path).map_err(err)?);
    let mut out = Vec::new();
    let mut total = 0u64;
    while !reader.fill_buf().map_err(err)?.is_empty() {
        let mut dec = GzDecoder::new(reader);
        let mut bytes = Vec::new();
        // Read one byte past the limit so an oversize member is seen.
        (&mut dec)
            .take(member_max + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        let name = dec
            .header()
            .and_then(|h| h.filename())
            .and_then(|n| std::str::from_utf8(n).ok())
            .map(str::to_owned)
            .ok_or_else(|| format!("{}: a member has no file name", path.display()))?;
        if bytes.len() as u64 > member_max {
            return Err(format!(
                "{}: member {name} expands past {member_max} bytes",
                path.display()
            ));
        }
        total += bytes.len() as u64;
        if total > total_max {
            return Err(format!(
                "{}: members expand past {total_max} bytes at {name}",
                path.display()
            ));
        }
        if out.iter().any(|(n, _)| n == &name) {
            return Err(format!("{}: duplicate member {name}", path.display()));
        }
        out.push((name, bytes));
        reader = dec.into_inner();
    }
    if out.is_empty() {
        return Err(format!("{}: empty archive", path.display()));
    }
    Ok(out)
}

/// The ledger as `ledger build` reads it: every member of
/// DIR/archive/*.jsonl.gz and every DIR/*.jsonl, by file name. A live file
/// may extend an archived copy after an interruption. Refuse divergent
/// copies instead of silently discarding records from either one.
pub fn sources(dir: &Path) -> Result<Vec<(String, String)>, String> {
    gather(dir, JSONL_MAX, ARCHIVE_MAX, Err)
}

/// Why the ledger cannot be read. Without all of it nobody can say which runs
/// count, so this stops a command; it is never taken for an empty ledger.
#[derive(Debug, Clone, PartialEq)]
pub struct Unread(pub String);

impl From<Unread> for String {
    fn from(why: Unread) -> Self {
        why.0
    }
}

impl From<Unread> for io::Error {
    fn from(why: Unread) -> Self {
        Self::other(why.0)
    }
}

/// The records in DIR, a state dir's `records` folder: file names and texts,
/// packed files like live ones. None while there is no such folder; a file
/// that cannot be read is an error, never a gap.
pub fn records(dir: &Path) -> Result<Vec<(String, String)>, Unread> {
    match dir.try_exists() {
        Ok(false) => Ok(Vec::new()),
        _ => sources(dir).map_err(Unread),
    }
}

/// [`records`] without the files that cannot be read, for a view of the
/// newest readings: one bad file must not hide the others.
pub(crate) fn readable(dir: &Path) -> Vec<(String, String)> {
    gather(dir, JSONL_MAX, ARCHIVE_MAX, |_| Ok(())).unwrap_or_default()
}

/// A log of the ledger, whatever its size: it only grows, and what was
/// written must stay readable.
pub(crate) fn read_log(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(decode(bytes))
}

/// Bytes that are not UTF-8 become as many that JSON does not allow: their
/// line is no record, and every other line stays one and keeps its place.
fn decode(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| {
        let mut text = String::new();
        for part in e.as_bytes().utf8_chunks() {
            text += part.valid();
            text.extend(part.invalid().iter().map(|_| '\u{1}'));
        }
        text
    })
}

/// `failed` says whether to go on without a file that cannot be read.
fn gather(
    dir: &Path,
    member_max: u64,
    archive_max: u64,
    failed: impl Fn(String) -> Result<(), String>,
) -> Result<Vec<(String, String)>, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    // Read live first: a concurrent rollover publishes before unlinking.
    for path in list(dir, ".jsonl")? {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        match read_log(&path) {
            Ok(text) => drop(out.insert(name, text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {} // just packed
            Err(e) => failed(format!("{}: {e}", path.display()))?,
        }
    }
    let arch = dir.join("archive");
    if !arch.try_exists().map_err(|e| e.to_string())? {
        return Ok(out.into_iter().collect());
    }
    for path in list(&arch, ".jsonl.gz")? {
        let members = match members_within(&path, member_max, archive_max) {
            Ok(members) => members,
            Err(why) => {
                failed(why)?;
                continue;
            }
        };
        for (name, bytes) in members {
            let text = decode(bytes);
            match out.get(&name) {
                Some(live) if live.starts_with(&text) => {}
                Some(_) => failed(format!("{}: conflicting copies of {name}", path.display()))?,
                None => drop(out.insert(name, text)),
            }
        }
    }
    Ok(out.into_iter().collect())
}

fn list(dir: &Path, suffix: &str) -> Result<Vec<PathBuf>, String> {
    let err = |e: io::Error| format!("{}: {e}", dir.display());
    let mut v = Vec::new();
    for entry in fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        if entry.file_name().to_string_lossy().ends_with(suffix) {
            v.push(entry.path());
        }
    }
    v.sort();
    Ok(v)
}

fn dated(name: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(name.strip_suffix(".jsonl")?, "%Y-%m-%d").ok()
}

/// Gzip one member named `name` holding `bytes`.
fn member(name: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut enc = GzBuilder::new()
        .filename(name)
        .write(Vec::new(), Compression::best());
    enc.write_all(bytes)?;
    enc.finish()
}

fn read_manifest(path: &Path) -> Result<Value, String> {
    match read_text(path, STATE_MAX) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({"files": []})),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(e.to_string()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::files::replace(path, bytes).map_err(|e| e.to_string())
}

/// Is every record of `name` (lines `lines`) a `src` or `skip` row? Returns
/// the number of database rows, or why the file must stay.
fn confirmed(conn: &Connection, name: &str, lines: &[i64]) -> Result<Result<i64, String>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut st = conn
        .prepare(
            "SELECT (SELECT COUNT(*) FROM src WHERE file = ?1 AND line = ?2)
                  + (SELECT COUNT(*) FROM skip WHERE file = ?1 AND line = ?2)",
        )
        .map_err(e)?;
    for &n in lines {
        let c: i64 = st.query_row(params![name, n], |r| r.get(0)).map_err(e)?;
        if c == 0 {
            return Ok(Err(format!("line {n} is not in records.db")));
        }
    }
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM src WHERE file = ?1",
            params![name],
            |r| r.get(0),
        )
        .map_err(e)?;
    Ok(Ok(rows))
}

fn ledger(root: &Path, o: &Options, rep: &mut Report) -> Result<(), String> {
    let dir = crate::store::ledger_dir(root);
    if !dir.is_dir() {
        return Ok(());
    }
    let mut files: Vec<(String, NaiveDate)> = list(&dir, ".jsonl")?
        .iter()
        .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()))
        .filter_map(|p| {
            let n = p.file_name()?.to_string_lossy().into_owned();
            dated(&n).map(|d| (n, d))
        })
        .collect();
    files.sort();
    let newest = files.last().map(|(_, d)| *d);
    let db = crate::store::ledger_db(root);
    let conn = if db.is_file() {
        Some(Connection::open(&db).map_err(|e| format!("{}: {e}", db.display()))?)
    } else {
        None
    };
    let has_src = match &conn {
        Some(c) => c
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'src'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| format!("{}: {e}", db.display()))?
            .is_some(),
        None => false,
    };
    let arch = dir.join("archive");
    let manifest_path = arch.join("MANIFEST.json");
    let mut lock = None;
    let mut manifest = Value::Null;
    for (name, date) in files {
        // The newest file can still be active across a month boundary.
        if Some(date) == newest || date >= o.today.with_day(1).unwrap() {
            rep.kept.push(format!("records/{name}: still open"));
            continue;
        }
        let Some(conn) = conn.as_ref().filter(|_| has_src) else {
            rep.kept
                .push(format!("records/{name}: run aeon ledger build first"));
            continue;
        };
        let path = dir.join(&name);
        // Keep the guard through unlink. On Windows deny write sharing even
        // to writers that don't participate in advisory locking.
        let mut open = fs::OpenOptions::new();
        open.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            open.share_mode(1 | 4); // FILE_SHARE_READ | FILE_SHARE_DELETE
        }
        let mut source = match open.open(&path) {
            Ok(f) if f.try_lock_shared().is_ok() => f,
            _ => {
                rep.kept.push(format!("records/{name}: busy or unreadable"));
                continue;
            }
        };
        let err = |e: io::Error| format!("{}: {e}", path.display());
        if source.metadata().map_err(err)?.len() > JSONL_MAX {
            rep.kept.push(format!("records/{name}: too large to pack"));
            continue;
        }
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes).map_err(err)?;
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            rep.kept.push(format!("records/{name}: unfinished line"));
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            rep.kept.push(format!("records/{name}: not UTF-8"));
            continue;
        };
        let lines = record_lines(text);
        let rows = match confirmed(conn, &name, &lines)? {
            Ok(r) => r,
            Err(why) => {
                rep.kept.push(format!("records/{name}: {why}"));
                continue;
            }
        };
        let sha = sha256(&bytes);
        let gz = member(&name, &bytes).map_err(|e| e.to_string())?;
        rep.bytes_before += bytes.len() as u64;
        rep.bytes_after += gz.len() as u64;
        if o.dry_run {
            rep.ledger_files.push(name);
            continue;
        }
        let target = arch.join(format!("{}.jsonl.gz", date.format("%Y-%m")));
        if lock.is_none() {
            fs::create_dir_all(&arch).map_err(|e| format!("{}: {e}", arch.display()))?;
            let guard = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(arch.join(".lock"))
                .map_err(|e| e.to_string())?;
            guard
                .try_lock()
                .map_err(|e| format!("ledger archive lock: {e}"))?;
            lock = Some(guard);
            manifest = read_manifest(&manifest_path)?;
        }
        let mut before = Vec::new();
        if target.try_exists().map_err(|e| e.to_string())? {
            match members(&target) {
                Ok(v) => before = v,
                Err(e) => {
                    rep.kept
                        .push(format!("records/{name}: archive check failed: {e}"));
                    continue;
                }
            }
        }
        match before.iter().find(|(n, _)| *n == name) {
            Some((_, b)) if *b == bytes => {} // removal was interrupted
            Some(_) => {
                rep.kept.push(format!(
                    "records/{name}: a different copy is already archived"
                ));
                continue;
            }
            None => {
                // Verify every member, including line endings and blank lines,
                // before atomically replacing the previous month.
                let tmp = target.with_extension("tmp");
                let mut staged = fs::File::create(&tmp).map_err(|e| e.to_string())?;
                if !before.is_empty() {
                    let mut old = fs::File::open(&target).map_err(|e| e.to_string())?;
                    io::copy(&mut old, &mut staged).map_err(|e| e.to_string())?;
                }
                staged
                    .write_all(&gz)
                    .and_then(|_| staged.sync_all())
                    .map_err(|e| e.to_string())?;
                drop(staged);
                before.push((name.clone(), bytes.clone()));
                if members(&tmp)? != before {
                    return Err(format!("{}: archive check failed", tmp.display()));
                }
                crate::files::while_held(|| fs::rename(&tmp, &target))
                    .map_err(|e| format!("{}: {e}", target.display()))?;
            }
        }
        let entry = json!({
            "file": name, "archive": target.file_name().unwrap().to_string_lossy(),
            "records": lines.len(), "bytes": bytes.len(), "sha256": sha,
            "archived_at": o.archived_at, "db_rows": rows,
        });
        let list = manifest["files"]
            .as_array_mut()
            .ok_or("MANIFEST.json: no files list")?;
        list.retain(|e| e["file"] != entry["file"]);
        list.push(entry);
        write_atomic(
            &manifest_path,
            crate::canonical::to_string_pretty(&manifest)
                .unwrap()
                .as_bytes(),
        )?;
        if fs::read(&path).map_err(|e| e.to_string())? != bytes {
            rep.kept
                .push(format!("records/{name}: changed during archive"));
            continue;
        }
        fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        rep.ledger_files.push(name);
    }
    Ok(())
}

// ---------------------------------------------------------------- logs

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let t = e.file_type()?;
        if t.is_dir() {
            walk(&e.path(), out)?;
        } else if t.is_file() {
            out.push(e.path());
        }
    }
    Ok(())
}

/// Path relative to logs/, always with `/`.
fn rel(logs: &Path, p: &Path) -> String {
    p.strip_prefix(logs)
        .unwrap()
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Every file of a tar.gz as (path, bytes).
pub fn tar_entries(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let err = |e: io::Error| format!("{}: {e}", path.display());
    let file = BufReader::new(fs::File::open(path).map_err(err)?);
    let mut ar = tar::Archive::new(GzDecoder::new(file));
    let mut out = Vec::new();
    for entry in ar.entries().map_err(err)? {
        let mut entry = entry.map_err(err)?;
        let p = entry
            .path()
            .map_err(err)?
            .to_string_lossy()
            .replace('\\', "/");
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(err)?;
        out.push((p, bytes));
    }
    Ok(out)
}

fn logs(root: &Path, o: &Options, rep: &mut Report) -> Result<(), String> {
    let logs = root.join("logs");
    if !logs.is_dir() {
        return Ok(());
    }
    let arch = logs.join("archive");
    let mut days: Vec<(String, NaiveDate)> = fs::read_dir(&logs)
        .map_err(|e| format!("{}: {e}", logs.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            NaiveDate::parse_from_str(&n, "%Y-%m-%d")
                .ok()
                .map(|d| (n, d))
        })
        .collect();
    days.sort();
    for (day, date) in days {
        if (o.today - date).num_days() <= o.older_than {
            continue;
        }
        let target = arch.join(format!("{day}.tar.gz"));
        if target.exists() {
            // An earlier run packed this day but stopped before removing it.
            if !o.dry_run {
                remove_held(root, &day, rep)?;
            }
            continue;
        }
        let mut files = Vec::new();
        walk(&logs.join(&day), &mut files).map_err(|e| e.to_string())?;
        let mut index = Vec::new();
        let mut gz = GzBuilder::new().write(Vec::new(), Compression::best());
        {
            let mut tb = tar::Builder::new(&mut gz);
            tb.mode(tar::HeaderMode::Deterministic);
            for f in &files {
                let bytes = fs::read(f).map_err(|e| format!("{}: {e}", f.display()))?;
                let r = rel(&logs, f);
                let mut h = tar::Header::new_gnu();
                h.set_size(bytes.len() as u64);
                h.set_mode(0o644);
                tb.append_data(&mut h, &r, bytes.as_slice())
                    .map_err(|e| format!("{r}: {e}"))?;
                rep.bytes_before += bytes.len() as u64;
                index.push(json!({"path": format!("logs/{r}"), "size": bytes.len(), "sha256": sha256(&bytes)}));
            }
            tb.finish().map_err(|e| e.to_string())?;
        }
        let packed = gz.finish().map_err(|e| e.to_string())?;
        rep.bytes_after += packed.len() as u64;
        if o.dry_run {
            rep.log_days.push(day);
            continue;
        }
        fs::create_dir_all(&arch).map_err(|e| format!("{}: {e}", arch.display()))?;
        let idx = json!({"day": day, "archive": format!("logs/archive/{day}.tar.gz"),
                         "archived_at": o.archived_at, "files": index});
        write_atomic(
            &arch.join(format!("{day}.index.json")),
            crate::canonical::to_string_pretty(&idx).unwrap().as_bytes(),
        )?;
        write_atomic(&target, &packed)?;
        remove_held(root, &day, rep)?;
    }
    Ok(())
}

/// Re-read logs/archive/<day>.tar.gz and its index from disk and remove
/// each live file under logs/<day> that both hold with the same sha256.
/// Anything else stays: a file not in the index, one changed since it was
/// packed, or every file when the archive does not match its index.
fn remove_held(root: &Path, day: &str, rep: &mut Report) -> Result<(), String> {
    let arch = root.join("logs/archive");
    let index = match read_manifest(&arch.join(format!("{day}.index.json"))) {
        Ok(v) => v["files"].as_array().cloned().unwrap_or_default(),
        Err(e) => {
            rep.kept.push(format!("logs/{day}: index unreadable: {e}"));
            return Ok(());
        }
    };
    let held: BTreeMap<String, String> = match tar_entries(&arch.join(format!("{day}.tar.gz"))) {
        Ok(v) => v
            .into_iter()
            .map(|(p, b)| (format!("logs/{p}"), sha256(&b)))
            .collect(),
        Err(e) => {
            rep.kept
                .push(format!("logs/{day}: archive unreadable: {e}"));
            return Ok(());
        }
    };
    let all_held = !index.is_empty()
        && index.len() == held.len()
        && index.iter().all(|e| {
            e["path"]
                .as_str()
                .and_then(|p| held.get(p))
                .map(String::as_str)
                == e["sha256"].as_str()
        });
    if !all_held {
        rep.kept.push(format!("logs/{day}: archive check failed"));
        return Ok(());
    }
    let logs = root.join("logs");
    let mut files = Vec::new();
    walk(&logs.join(day), &mut files).ok();
    for f in files {
        let p = format!("logs/{}", rel(&logs, &f));
        if fs::read(&f).map(|b| sha256(&b)).ok().as_ref() == held.get(&p) {
            fs::remove_file(&f).map_err(|err| format!("{}: {err}", f.display()))?;
        } else {
            rep.kept
                .push(format!("{p}: not in the archive as it is now"));
        }
    }
    prune(&logs.join(day));
    rep.log_days.push(day.to_string());
    Ok(())
}

/// Remove empty directories under (and including) `dir`.
fn prune(dir: &Path) {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.filter_map(|e| e.ok()) {
            if e.path().is_dir() {
                prune(&e.path());
            }
        }
    }
    let _ = fs::remove_dir(dir);
}

/// `ledger archive`: pack the ledger files and the log days that qualify.
pub fn run(root: &Path, o: &Options) -> Result<Report, String> {
    let mut rep = Report::default();
    // A line that waits for its seal gets it here: no writer looks for new
    // ones in an archive.
    match o.dry_run {
        true => ledger(root, o, &mut rep)?,
        false => match crate::chain::seal(root) {
            Ok(()) => ledger(root, o, &mut rep)?,
            Err(why) => rep
                .kept
                .push(format!("records: lines are not sealed: {why}")),
        },
    }
    logs(root, o, &mut rep)?;
    Ok(rep)
}

/// `ledger archive --extract PATH`: restore one archived log file to its
/// place under ROOT/logs, checked against the day's index. Never overwrites.
pub fn extract(root: &Path, log_path: &str) -> Result<PathBuf, String> {
    let p = log_path.replace('\\', "/");
    let p = p.trim_start_matches("./");
    let p = p.strip_prefix("logs/").unwrap_or(p);
    if Path::new(p)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("{log_path}: expected logs/<day>/..."));
    }
    let day = p.split('/').next().unwrap_or_default();
    let arch = root.join("logs/archive");
    let idx_path = arch.join(format!("{day}.index.json"));
    let idx = read_manifest(&idx_path)?;
    let want = idx["files"]
        .as_array()
        .and_then(|v| v.iter().find(|e| e["path"] == format!("logs/{p}")))
        .ok_or_else(|| format!("{log_path}: not in {}", idx_path.display()))?;
    let dest = root.join("logs").join(p);
    if dest.exists() {
        return Err(format!("{}: already exists", dest.display()));
    }
    let bytes = tar_entries(&arch.join(format!("{day}.tar.gz")))?
        .into_iter()
        .find(|(n, _)| n == p)
        .map(|(_, b)| b)
        .ok_or_else(|| format!("{log_path}: missing from the archive"))?;
    if Some(sha256(&bytes).as_str()) != want["sha256"].as_str() {
        return Err(format!(
            "{log_path}: archived copy does not match the index"
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::write(&dest, &bytes).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::db;

    const OLD: &str = "2026-11-01.jsonl";
    const BODY: &str = "{\"a\":1}\r\n\n{\"a\":2}\n";
    const GZ: &str = "records/archive/2026-11.jsonl.gz";

    fn fixture(label: &str, test: impl FnOnce(&Path, &Options)) {
        let root = crate::scratch::test_dir(&format!("t816-{label}"));
        let dir = crate::store::ledger_dir(&root);
        fs::create_dir_all(dir.join("archive")).unwrap();
        fs::write(dir.join(OLD), BODY).unwrap();
        fs::write(dir.join("2026-12-01.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("2026-12-08.jsonl"), "{}\n").unwrap();
        assert_eq!(db::build(&root).unwrap().records, 4);
        test(
            &root,
            &Options {
                today: NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
                archived_at: "2026-12-18".into(),
                dry_run: false,
                older_than: 14,
            },
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rerun_preserves_stream_and_current_month() {
        fixture("rerun", |root, opts| {
            let dir = crate::store::ledger_dir(root);
            let before = sources(&dir).unwrap();
            assert_eq!(run(root, opts).unwrap().ledger_files, [OLD]);
            let gz = fs::read(root.join(GZ)).unwrap();
            assert!(run(root, opts).unwrap().ledger_files.is_empty());
            assert_eq!(fs::read(root.join(GZ)).unwrap(), gz);
            assert_eq!(sources(&dir).unwrap(), before);
            assert_eq!(db::build(root).unwrap().records, 4);
        });
    }

    #[test]
    fn interrupted_archive_resumes_once() {
        fixture("resume", |root, opts| {
            let gz = member(OLD, BODY.as_bytes()).unwrap();
            fs::write(root.join(GZ), &gz).unwrap();
            assert_eq!(db::build(root).unwrap().records, 4);
            assert_eq!(run(root, opts).unwrap().ledger_files, [OLD]);
            assert!(!crate::store::ledger_dir(root).join(OLD).exists());
            assert_eq!(fs::read(root.join(GZ)).unwrap(), gz);
            assert_eq!(db::build(root).unwrap().records, 4);
        });
    }

    #[test]
    fn corrupt_month_is_untouched() {
        fixture("corrupt", |root, opts| {
            for bad in [b"broken".as_slice(), b""] {
                fs::write(root.join(GZ), bad).unwrap();
                run(root, opts).unwrap();
                assert_eq!(fs::read(root.join(GZ)).unwrap(), bad);
                assert_eq!(
                    fs::read_to_string(crate::store::ledger_dir(root).join(OLD)).unwrap(),
                    BODY
                );
                assert!(sources(&crate::store::ledger_dir(root)).is_err());
            }
        });
    }

    #[test]
    fn duplicate_members_are_refused() {
        fixture("duplicate", |root, opts| {
            let gz = member(OLD, BODY.as_bytes()).unwrap().repeat(2);
            fs::write(root.join(GZ), &gz).unwrap();
            assert!(db::build(root).is_err());
            assert!(run(root, opts).unwrap().ledger_files.is_empty());
            assert_eq!(fs::read(root.join(GZ)).unwrap(), gz);
            assert!(crate::store::ledger_dir(root).join(OLD).exists());
        });
    }

    #[test]
    fn incomplete_last_line_stays_live_even_if_imported() {
        fixture("partial", |root, opts| {
            let path = crate::store::ledger_dir(root).join(OLD);
            fs::write(&path, "{\"a\":").unwrap();
            db::build(root).unwrap();
            run(root, opts).unwrap();
            assert!(path.exists() && !root.join(GZ).exists());
        });
    }

    #[test]
    fn overlap_must_preserve_the_archived_lines() {
        fixture("overlap", |root, _| {
            let dir = crate::store::ledger_dir(root);
            fs::write(root.join(GZ), member(OLD, BODY.as_bytes()).unwrap()).unwrap();
            fs::write(dir.join(OLD), format!("{BODY}{{}}\n")).unwrap();
            assert_eq!(db::build(root).unwrap().records, 5);
            fs::write(dir.join(OLD), "{}\n").unwrap();
            assert!(db::build(root).is_err());
        });
    }

    #[test]
    fn locked_source_stays_live() {
        fixture("writer", |root, opts| {
            let path = crate::store::ledger_dir(root).join(OLD);
            let writer = fs::OpenOptions::new().write(true).open(&path).unwrap();
            writer.try_lock().unwrap();
            run(root, opts).unwrap();
            assert!(path.exists() && !root.join(GZ).exists());
        });
    }

    // Bounded reads and capped decompression.
    fn gz(members: &[(&str, &[u8])]) -> Vec<u8> {
        members
            .iter()
            .flat_map(|(n, b)| member(n, b).unwrap())
            .collect()
    }

    #[test]
    fn a_line_that_is_not_utf8_is_no_record_and_moves_no_other() {
        let dir = crate::bounded::scratch("records-bytes");
        let raw = b"{\"a\":\"\xff\xc3\"}\n{\"a\":\"\xc3\xbc\"}\n";
        fs::write(dir.join("records.jsonl"), raw).unwrap();
        let text = records(&dir).unwrap().remove(0).1;
        assert_eq!(text.len(), raw.len());
        let lines: Vec<_> = text.lines().map(serde_json::from_str::<Value>).collect();
        assert!(lines[0].is_err());
        assert_eq!(lines[1].as_ref().unwrap()["a"], "ü");
    }

    /// The live log is never packed, so it must stay readable at any size.
    #[test]
    fn a_live_log_over_the_limit_of_other_files_is_read() {
        let dir = crate::bounded::scratch("records-large");
        let path = dir.join("records.jsonl");
        fs::write(&path, "{\"a\":1}\n").unwrap();
        // A hole: it takes no room on the disk.
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(JSONL_MAX + 1).unwrap();
        let files = records(&dir).unwrap();
        assert_eq!(files[0].1.len() as u64, JSONL_MAX + 1);
        assert!(files[0].1.starts_with("{\"a\":1}\n"));
    }

    /// Packed, it could never be read again.
    #[test]
    fn a_file_past_the_limit_of_a_member_is_not_packed() {
        let root = crate::bounded::scratch("records-too-large");
        let dir = crate::store::ledger_dir(&root);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("2026-03-01.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("2026-01-01.jsonl"), "{}\n").unwrap();
        super::super::db::build(&root).unwrap();
        let old = dir.join("2026-01-01.jsonl");
        let old = fs::OpenOptions::new().write(true).open(old).unwrap();
        old.set_len(JSONL_MAX + 1).unwrap();
        drop(old);
        let options = Options {
            older_than: 14,
            dry_run: false,
            today: "2026-03-02".parse().unwrap(),
            archived_at: "now".into(),
        };
        let mut done = Report::default();
        ledger(&root, &options, &mut done).unwrap();
        assert_eq!(done.kept[0], "records/2026-01-01.jsonl: too large to pack");
    }

    #[test]
    fn only_a_missing_folder_is_empty() {
        let dir = crate::bounded::scratch("records-missing");
        assert_eq!(records(&dir.join("records")).unwrap(), []);
        fs::create_dir(dir.join("archive")).unwrap();
        fs::write(dir.join("a.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("archive/2026-11.jsonl.gz"), "broken").unwrap();
        assert!(records(&dir).is_err());
        assert_eq!(readable(&dir), [("a.jsonl".into(), "{}\n".into())]);
    }

    #[test]
    fn a_member_expanding_past_its_limit_is_refused() {
        let dir = crate::bounded::scratch("member-large");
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
        let dir = crate::bounded::scratch("members-large");
        let path = dir.join("2026-11.jsonl.gz");
        let day = vec![b'y'; 100];
        fs::write(
            &path,
            gz(&[("2026-11-01.jsonl", &day), ("2026-11-02.jsonl", &day)]),
        )
        .unwrap();
        assert_eq!(members_within(&path, 100, 200).unwrap().len(), 2);
        let err = members_within(&path, 100, 199).unwrap_err();
        assert!(err.contains("past 199 bytes at 2026-11-02.jsonl"), "{err}");
        // The archive half of sources applies the same limits.
        fs::create_dir_all(dir.join("archive")).unwrap();
        fs::rename(&path, dir.join("archive/2026-11.jsonl.gz")).unwrap();
        assert!(gather(&dir, 100, 199, Err).is_err());
        let all = gather(&dir, 100, 200, Err).unwrap();
        assert_eq!(all[1], ("2026-11-02.jsonl".into(), "y".repeat(100)));
    }

    #[test]
    fn a_manifest_must_be_a_small_regular_file() {
        let dir = crate::bounded::scratch("manifest-odd");
        let path = dir.join("index.json");
        assert_eq!(read_manifest(&path).unwrap(), json!({"files": []}));
        fs::create_dir(&path).unwrap();
        assert!(read_manifest(&path).is_err());
        fs::remove_dir(&path).unwrap();
        let f = fs::File::create(&path).unwrap();
        f.set_len(STATE_MAX + 1).unwrap();
        drop(f);
        let err = read_manifest(&path).unwrap_err();
        assert!(err.contains("over"), "{err}");
        fs::write(&path, b"{\"files\":[\"\xff\"]}").unwrap();
        assert!(read_manifest(&path).unwrap_err().contains("not UTF-8"));
    }
}
