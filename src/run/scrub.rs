// SPDX-License-Identifier: BSD-3-Clause
//! `aeon log --scrub`: blank the secrets in run logs that were written before
//! Aeon did so itself. Without `--yes` it only counts. It says how many
//! places it found and in which files, never what stood there.
use super::explain;
use crate::secrets;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What a run leaves in its folder; a copy like `stdout.log.1` counts too.
const FILES: &[&str] = &[
    "stdout.log",
    "stderr.log",
    "acceptance.log",
    "REPORT.md",
    "prompt.md",
    "record.json",
    "actions.jsonl",
    "ledger.jsonl",
    "flags.jsonl",
    "grader.stderr",
    "grader.error",
];

/// A run without an end that wrote within this time may still be going on.
const QUIET: Duration = Duration::from_secs(600);
const MAX_ENTRIES: usize = 1_000_000;

fn is_log(name: &str) -> bool {
    let copy = |f: &&str| {
        let rest = name.strip_prefix(*f);
        rest.is_some_and(|r| r.is_empty() || r.starts_with('.'))
    };
    !name.ends_with(".tmp") && (FILES.iter().any(copy) || name.ends_with(".stdout"))
}

/// The folders in and below `dir` that hold a log. Links are not followed.
fn below(dir: &Path, out: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    let mut stack = vec![dir.to_owned()];
    let mut count = 0;
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            count += 1;
            if count > MAX_ENTRIES {
                return Err(io::Error::other("too many log entries"));
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() && entry.file_name().to_str().is_some_and(is_log) {
                out.insert(dir.clone());
            }
        }
    }
    Ok(())
}

/// The run that the action log in `dir` is about.
fn run_of(dir: &Path) -> Option<String> {
    let mut line = Vec::new();
    let file = File::open(dir.join("actions.jsonl")).ok()?;
    BufReader::new(file.take(super::log::MAX_LINE as u64))
        .read_until(b'\n', &mut line)
        .ok()?;
    let row: Value = serde_json::from_slice(&line).ok()?;
    row["run_id"].as_str().map(str::to_owned)
}

/// The log folders of the run `id`, or of every run known under `root`.
pub(super) fn folders(root: &Path, id: Option<&str>) -> io::Result<BTreeSet<PathBuf>> {
    let mut all = BTreeSet::new();
    if let Some(id) = id {
        if let Some(dir) = explain::log_folder(root, id).filter(|d| d.is_dir()) {
            all.insert(dir);
            return Ok(all);
        }
        below(&root.join("logs"), &mut all)?;
        all.retain(|dir| run_of(dir).as_deref() == Some(id));
        if all.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no logs of a run {id} known in {}", root.display()),
            ));
        }
        return Ok(all);
    }
    for dir in [
        root.join("logs"),
        crate::store::bench(root),
        crate::store::calibration(root),
    ] {
        below(&dir, &mut all)?;
    }
    let known = crate::ledger::own::log_folders(root);
    all.extend(known.into_iter().filter(|d| d.is_dir()));
    Ok(all)
}

/// Whether the run that wrote `files` may still write to them.
fn going_on(dir: &Path, files: &[PathBuf], now: SystemTime) -> bool {
    let ended = || {
        let file = File::open(dir.join("actions.jsonl")).ok()?;
        let end =
            |l: Vec<u8>| serde_json::from_slice::<Value>(&l).is_ok_and(|row| row["type"] == "end");
        Some(
            BufReader::new(file)
                .split(b'\n')
                .map_while(Result::ok)
                .any(end),
        )
    };
    let fresh = |f: &PathBuf| {
        let at = f.symlink_metadata().and_then(|m| m.modified());
        at.is_ok_and(|at| now.duration_since(at).unwrap_or_default() < QUIET)
    };
    files.iter().any(fresh) && !dir.join(super::record::FILE).is_file() && ended() != Some(true)
}

/// How many secrets `path` holds; with `write` they are blanked in it.
fn file(path: &Path, write: bool) -> io::Result<u64> {
    let mut from = File::open(path)?;
    let before = from.metadata()?;
    let count = secrets::copy(&mut from, &mut io::sink())?;
    if !write || count == 0 {
        return Ok(count);
    }
    // Windows does not replace a file that somebody has open.
    drop(from);
    crate::files::replace_with(path, |to| {
        let mut all = BufWriter::new(&*to);
        secrets::copy(&mut File::open(path)?, &mut all)?;
        all.flush()?;
        drop(all);
        to.set_permissions(before.permissions())?;
        to.set_times(times(&before)?)?;
        let now = path.symlink_metadata()?;
        if now.len() != before.len() || now.modified()? != before.modified()? {
            return Err(io::Error::other(
                "it changed meanwhile, so it was left as it is",
            ));
        }
        Ok(())
    })?;
    Ok(count)
}

fn times(of: &fs::Metadata) -> io::Result<fs::FileTimes> {
    let times = fs::FileTimes::new()
        .set_accessed(of.accessed()?)
        .set_modified(of.modified()?);
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, of.created()?);
    Ok(times)
}

/// Blank, or only count, the secrets in the logs of `dirs`.
fn scrub(dirs: &BTreeSet<PathBuf>, write: bool, now: SystemTime) -> io::Result<Value> {
    let (mut changed, mut left) = (Vec::new(), Vec::new());
    let (mut places, mut read) = (0, 0);
    for dir in dirs {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && entry.file_name().to_str().is_some_and(is_log) {
                files.push(entry.path());
            }
        }
        files.sort();
        if going_on(dir, &files, now) {
            left.push(
                json!({"path": dir.to_string_lossy(), "why": "its run may still be going on"}),
            );
            continue;
        }
        for path in files {
            let shown = path.to_string_lossy();
            match file(&path, write) {
                Ok(0) => read += 1,
                Ok(n) => {
                    read += 1;
                    places += n;
                    changed.push(json!({"path": shown, "places": n}));
                }
                Err(e) => left.push(json!({"path": shown, "why": e.to_string()})),
            }
        }
    }
    Ok(
        json!({"dry_run": !write, "folders": dirs.len(), "files_read": read,
        "places": places, "files": changed, "left": left}),
    )
}

fn text(doc: &Value) -> String {
    let mut out = String::new();
    let field = |v: &Value| {
        v.as_str()
            .unwrap_or_default()
            .replace(char::is_control, " ")
    };
    for f in doc["files"].as_array().into_iter().flatten() {
        out += &format!("{}  {}\n", f["places"], field(&f["path"]));
    }
    for f in doc["left"].as_array().into_iter().flatten() {
        out += &format!(
            "left as it is: {} ({})\n",
            field(&f["path"]),
            field(&f["why"])
        );
    }
    let files = doc["files"].as_array().map_or(0, Vec::len);
    let of = &doc["files_read"];
    out += &match (doc["dry_run"] == true, files) {
        (_, 0) => format!("Nothing that looks like a secret in {of} files."),
        (true, _) => format!(
            "{} places in {files} of {of} files would be blanked. Nothing was changed; add --yes to do it.",
            doc["places"]
        ),
        (false, _) => format!("{} places blanked in {files} of {of} files.", doc["places"]),
    };
    out
}

/// Runs `aeon log ARGS`: what it prints, and whether every file was read.
pub fn execute(args: Vec<OsString>) -> io::Result<(String, bool)> {
    let (mut root, mut id) = (None, None);
    let (mut scrub_asked, mut all, mut yes, mut json) = (false, false, false, false);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--scrub") => scrub_asked = true,
            Some("--all") => all = true,
            Some("--yes") => yes = true,
            Some("--json") => json = true,
            Some("--root") => {
                root = Some(PathBuf::from(args.next().ok_or_else(crate::wrong_line)?))
            }
            Some(s) if !s.starts_with('-') && id.is_none() => id = Some(s.to_owned()),
            _ => return Err(crate::wrong_line()),
        }
    }
    if !scrub_asked || all == id.is_some() {
        return Err(crate::wrong_line());
    }
    secrets::learn_environment();
    let root = root.unwrap_or_else(crate::store::default_root);
    let doc = scrub(&folders(&root, id.as_deref())?, yes, SystemTime::now())?;
    let whole = doc["left"].as_array().is_some_and(Vec::is_empty);
    let shown = match json {
        true => crate::canonical::text(&doc),
        false => text(&doc),
    };
    Ok((shown, whole))
}

#[cfg(test)]
#[path = "scrub_tests.rs"]
mod tests;
