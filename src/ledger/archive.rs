// SPDX-License-Identifier: BSD-3-Clause
//! Keep live logs small without losing anything.
//!
//! `ledger archive` packs closed records/*.jsonl files whose every record is
//! confirmed in records.db (a `src` or `skip` row by file and line) into
//! records/archive/<YYYY-MM>.jsonl.gz, one gzip member per file with the file
//! name in the member header ([`super::source`]), so that `ledger build` gets the
//! same (name, text) pairs as before archiving. Task log days older than
//! `--older-than` go into logs/archive/<day>.tar.gz with an index of every
//! file. Nothing is removed until the archive on disk has been re-read and
//! its count and sha256 match the original.

pub use super::source::Unread;
use super::source::pack;
use crate::bounded::{STATE_MAX, read_text};
pub use crate::chain::sha256;
use chrono::NaiveDate;
use flate2::{Compression, GzBuilder, bufread::GzDecoder};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufReader, Read};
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

pub(super) fn read_manifest(path: &Path) -> Result<Value, String> {
    match read_text(path, STATE_MAX) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({"files": []})),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(e.to_string()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::files::replace(path, bytes).map_err(|e| e.to_string())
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
        true => pack::run(root, o, &mut rep)?,
        false => match crate::chain::seal(root) {
            Ok(()) => pack::run(root, o, &mut rep)?,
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
    use crate::bounded::JSONL_MAX;
    use crate::ledger::{
        db,
        source::{all, pack::member},
    };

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
            let before = all(root).unwrap();
            assert_eq!(run(root, opts).unwrap().ledger_files, [OLD]);
            let gz = fs::read(root.join(GZ)).unwrap();
            assert!(run(root, opts).unwrap().ledger_files.is_empty());
            assert_eq!(fs::read(root.join(GZ)).unwrap(), gz);
            assert_eq!(all(root).unwrap(), before);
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
                assert!(all(root).is_err());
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
        pack::run(&root, &options, &mut done).unwrap();
        assert_eq!(done.kept[0], "records/2026-01-01.jsonl: too large to pack");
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
