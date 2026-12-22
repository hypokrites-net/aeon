// SPDX-License-Identifier: BSD-3-Clause
//! A1-ARCHIVE: keep live logs small without losing anything.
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

// ---------------------------------------------------------------- sha256

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 of `data` as lowercase hex (FIPS 180-4; no extra dependency).
pub fn sha256(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for t in 0..16 {
            w[t] = u32::from_be_bytes(block[t * 4..t * 4 + 4].try_into().unwrap());
        }
        for t in 16..64 {
            let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
            let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16]
                .wrapping_add(s0)
                .wrapping_add(w[t - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for t in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[t])
                .wrapping_add(w[t]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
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
/// [`ARCHIVE_MAX`] together, are refused, never truncated (T1325).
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
    sources_within(dir, JSONL_MAX, ARCHIVE_MAX)
}

/// Bounded text read; a refusal already names the path.
fn bounded(path: &Path, max: u64) -> Result<String, String> {
    read_text(path, max).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => e.to_string(),
        _ => format!("{}: {e}", path.display()),
    })
}

fn sources_within(
    dir: &Path,
    file_max: u64,
    archive_max: u64,
) -> Result<Vec<(String, String)>, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    // Read live first: a concurrent rollover publishes before unlinking.
    for path in list(dir, ".jsonl")? {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = bounded(&path, file_max)?;
        out.insert(name, text);
    }
    let arch = dir.join("archive");
    if arch.try_exists().map_err(|e| e.to_string())? {
        for path in list(&arch, ".jsonl.gz")? {
            for (name, bytes) in members_within(&path, file_max, archive_max)? {
                let text = String::from_utf8(bytes)
                    .map_err(|_| format!("{}: {name} is not UTF-8", path.display()))?;
                if let Some(live) = out.get(&name) {
                    if !live.starts_with(&text) {
                        return Err(format!("{}: conflicting copies of {name}", path.display()));
                    }
                } else {
                    out.insert(name, text);
                }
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
        if entry.file_name().to_string_lossy().ends_with(suffix)
            && entry.file_type().map_err(err)?.is_file()
        {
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
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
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
        let mut bytes = Vec::new();
        source
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{}: {e}", path.display()))?;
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
                fs::rename(&tmp, &target).map_err(|e| format!("{}: {e}", target.display()))?;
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
    ledger(root, o, &mut rep)?;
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
        let root = std::env::temp_dir().join(format!(
            "t816-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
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

    // T1325: bounded reads and capped decompression.
    fn gz(members: &[(&str, &[u8])]) -> Vec<u8> {
        members
            .iter()
            .flat_map(|(n, b)| member(n, b).unwrap())
            .collect()
    }

    #[test]
    fn oversize_or_non_utf8_live_files_are_refused() {
        let dir = crate::bounded::scratch("t1325-live");
        fs::write(dir.join("2026-12-01.jsonl"), "{\"a\":1}\n").unwrap();
        assert_eq!(sources_within(&dir, 8, 64).unwrap().len(), 1);
        let err = sources_within(&dir, 7, 64).unwrap_err();
        assert!(
            err.contains("2026-12-01.jsonl") && err.contains("over 7 bytes"),
            "{err}"
        );
        fs::write(dir.join("2026-12-01.jsonl"), b"{\"a\":\"\xff\"}\n").unwrap();
        let err = sources_within(&dir, 64, 64).unwrap_err();
        assert!(err.contains("not UTF-8"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_member_expanding_past_its_limit_is_refused() {
        let dir = crate::bounded::scratch("t1325-bomb");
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
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn members_together_past_the_archive_limit_are_refused() {
        let dir = crate::bounded::scratch("t1325-total");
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
        assert!(sources_within(&dir, 100, 199).is_err());
        let all = sources_within(&dir, 100, 200).unwrap();
        assert_eq!(all[1], ("2026-11-02.jsonl".into(), "y".repeat(100)));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_manifest_must_be_a_small_regular_file() {
        let dir = crate::bounded::scratch("t1325-manifest");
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
        let _ = fs::remove_dir_all(dir);
    }
}
