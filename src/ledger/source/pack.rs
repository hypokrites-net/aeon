// SPDX-License-Identifier: BSD-3-Clause
//! Packs records/*.jsonl files that are closed ([`super::super::archive`]).

use super::super::archive::{Options, Report, read_manifest, write_atomic};
use super::{list, members};
use crate::bounded::JSONL_MAX;
use crate::chain::sha256;
use chrono::{Datelike, NaiveDate};
use flate2::{Compression, GzBuilder};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

/// Records in a file the way `db::import` counts them: non-empty lines.
fn record_lines(text: &str) -> Vec<i64> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, _)| (i + 1) as i64)
        .collect()
}

fn dated(name: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(name.strip_suffix(".jsonl")?, "%Y-%m-%d").ok()
}

/// Gzip one member named `name` holding `bytes`.
pub(in crate::ledger) fn member(name: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut enc = GzBuilder::new()
        .filename(name)
        .write(Vec::new(), Compression::best());
    enc.write_all(bytes)?;
    enc.finish()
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

/// Pack what qualifies, with what stays and why in `rep`.
pub(in crate::ledger) fn run(root: &Path, o: &Options, rep: &mut Report) -> Result<(), String> {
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
