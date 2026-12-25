// SPDX-License-Identifier: BSD-3-Clause
//! `aeon ledger anchor`: the places a person sets up, lists and fills.

use super::judge::{age, answer, ask, whole};
use super::{
    ANSWER, Added, EVERY, Job, Line, Note, Place, SETTINGS, claim, folders, known, lines, load,
    put, regular, save, start, wait,
};
use crate::WRONG_WORDS;
use crate::chain::lock;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// `10m`, `1h` or `1d`, in seconds.
fn every(text: &str) -> Option<u64> {
    let unit = match text.chars().last()? {
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return None,
    };
    let n: u64 = text[..text.len() - 1].parse().ok()?;
    n.checked_mul(unit)
        .filter(|s| (60..=366 * 86_400).contains(s))
}

fn say_every(secs: u64) -> String {
    match secs {
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s => format!("{}m", s / 60),
    }
}

/// The head of the chain as a note, and what has to be said beside it.
fn head(root: &Path, now: DateTime<Utc>) -> Result<(Note, Option<String>), String> {
    let status = crate::chain::status(root);
    let warning = status.warning();
    match (&status.id, &status.head) {
        (Some(id), Some((number, hash))) => Ok((Note::new(id, *number, hash, now), warning)),
        (None, Some(_)) => {
            Err("the ledger's first record, which has its name, is not there".into())
        }
        _ => Err(warning.unwrap_or_else(|| "no chain yet: it begins with the next record".into())),
    }
}

/// The folder of a file and the file's name in it, without links.
fn really(file: &Path) -> io::Result<PathBuf> {
    let name = file.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let path = dir.canonicalize()?.join(name);
    Ok(path.canonicalize().unwrap_or(path))
}

/// Make the file when there is none, and see that lines can be added and
/// that it is no document of something else.
pub(super) fn prepare(file: &Path) -> io::Result<()> {
    if file.exists() {
        regular(file)?;
    }
    File::options().create(true).append(true).open(file)?;
    if let Ok(from) = File::open(file) {
        let lines = lines(whole(from)?);
        if !lines.is_empty() && lines.iter().all(|(_, l)| matches!(l, Line::Odd)) {
            return Err(io::Error::other(
                "it holds something else: name a new file, or one of such notes",
            ));
        }
    }
    Ok(())
}

pub(crate) fn add(root: &Path, name: &str, file: &Path, every: u64) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if name.is_empty() || name.len() > 64 || name.starts_with('-') || !name.chars().all(plain) {
        return Err("NAME is 1 to 64 letters, digits, `.`, `_` and `-`".into());
    }
    let at = |e: io::Error| format!("{}: {e}", file.display());
    let file = std::path::absolute(file).map_err(at)?;
    if file.to_str().is_none() {
        return Err("the path of FILE is not Unicode".into());
    }
    let taken = |places: &[Place]| match places.iter().any(|p| p.name == name) {
        true => Err(format!("there is a place {name} already")),
        false => Ok(()),
    };
    let state = {
        let _held = lock::take(root, ANSWER)?;
        // Before the file is made.
        taken(&load(root)?)?;
        root.canonicalize()
            .map_err(|e| format!("the state folder: {e}"))?
    };
    // Outside of the lock: the place may be slow.
    let to = file.clone();
    let path = answer(
        &ask(move || {
            let path = really(&to)?;
            if path.starts_with(&state) {
                return Err(io::Error::other(
                    "it lies in the state folder, and would go with it: choose another disk or \
                     machine",
                ));
            }
            prepare(&to)?;
            Ok(path)
        }),
        Instant::now() + ANSWER,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    let _held = lock::take(root, ANSWER)?;
    let mut places = load(root)?;
    taken(&places)?;
    if let Some(p) = places
        .iter()
        .find(|p| p.file == file || really(&p.file).is_ok_and(|is| is == path))
    {
        return Err(format!("the place {} has this file already", p.name));
    }
    places.push(Place {
        name: name.into(),
        file,
        every,
        ..Default::default()
    });
    save(root, places).map_err(|e| format!("{SETTINGS}: {e}"))
}

pub(crate) fn remove(root: &Path, name: &str) -> Result<PathBuf, String> {
    let gone = || format!("there is no place {name}: aeon ledger anchor list shows them");
    if !load(root)?.iter().any(|p| p.name == name) {
        return Err(gone());
    }
    let _held = lock::take(root, ANSWER)?;
    let mut places = load(root)?;
    let i = places
        .iter()
        .position(|p| p.name == name)
        .ok_or_else(gone)?;
    if places[i].settings && places[i].ours(&folders(root)) {
        return Err(format!(
            "{name} comes from your settings, and would come back: change ledger.notes there, with \
             aeon config set or unset"
        ));
    }
    let place = places.remove(i);
    save(root, places).map_err(|e| format!("{SETTINGS}: {e}"))?;
    Ok(place.file)
}

/// Add a line to every place, or to one, now. What to print, and whether
/// all have it.
pub(crate) fn note_now(
    root: &Path,
    note: &Note,
    name: Option<&str>,
    limit: Duration,
    put: fn(&Job) -> io::Result<Added>,
) -> Result<(String, bool), String> {
    let folders = folders(root);
    let wanted = |p: &Place| p.ours(&folders) && name.is_none_or(|n| p.name == n);
    if !known(root, &folders, &note.ledger)?.iter().any(wanted) {
        return Err(match name {
            Some(name) => format!("there is no place {name}: aeon ledger anchor list shows them"),
            None => "no place is set up: aeon ledger anchor add NAME FILE".into(),
        });
    }
    let jobs = {
        let _held = lock::take(root, ANSWER)?;
        claim(root, note, wanted)?
    };
    // The lines of those that were given this head before.
    let had: BTreeMap<_, _> = jobs
        .iter()
        .filter(|j| j.place.has(note))
        .map(|j| (j.place.name.clone(), j.place.lines))
        .collect();
    start(jobs, put);
    wait(Some(root), limit);
    let (mut out, mut all) = (String::new(), true);
    for place in load(root)?.iter().filter(|p| wanted(p)) {
        let name = &place.name;
        all &= place.failed.is_none();
        out += &match &place.failed {
            Some(why) => format!("{name}: not noted: {why}\n"),
            None if had.get(name) != Some(&place.lines) => {
                format!("{name}: number {} is noted\n", place.number)
            }
            None => format!(
                "{name}: nothing new, number {} was noted at {}\n",
                place.number,
                place.time.as_deref().unwrap_or("an unknown time")
            ),
        };
    }
    Ok((out, all))
}

fn list(places: &[Place], now: DateTime<Utc>) -> String {
    if places.is_empty() {
        return "no place is set up: aeon ledger anchor add NAME FILE\n".into();
    }
    let mut out = String::new();
    for p in places {
        out += &format!(
            "{}  {}  every {}\n",
            p.name,
            p.file.display(),
            say_every(p.every)
        );
        out += &match &p.time {
            Some(time) => format!(
                "  number {} noted {} ago ({time})\n",
                p.number,
                age(time, now)
            ),
            None => "  nothing noted yet\n".into(),
        };
        if let (Some(why), Some(tried)) = (&p.failed, &p.tried) {
            out += &format!("  the last attempt, at {tried}, failed: {why}; tried again later\n");
        }
    }
    out
}

/// `aeon ledger anchor ARGS`: what to print, what has to be said beside it,
/// and the exit code; or how it is used.
pub fn anchor(args: &[OsString]) -> Result<(String, Option<String>, i32), String> {
    let mut root = crate::store::default_root();
    let (mut words, mut json, mut often) = (Vec::new(), false, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--root") => root = it.next().ok_or(WRONG_WORDS)?.into(),
            Some("--json") if !json => json = true,
            Some("--every") if often.is_none() => {
                let text = it.next().and_then(|t| t.to_str()).ok_or(WRONG_WORDS)?;
                often = Some(every(text).ok_or(
                    "--every is a number of minutes, hours or days, from 1m to 366d: 10m, 1h, 1d",
                )?);
            }
            Some(flag) if flag.starts_with("--") => return Err(WRONG_WORDS.into()),
            _ => words.push(arg),
        }
    }
    let what = words.first().and_then(|w| w.to_str()).ok_or(WRONG_WORDS)?;
    if json && what != "list" || often.is_some() && what != "add" {
        return Err(WRONG_WORDS.into());
    }
    let name = |i: usize| words.get(i).and_then(|w| w.to_str()).ok_or(WRONG_WORDS);
    let now = crate::clock::now();
    let failed = |why: String| Ok((String::new(), Some(why), 1));
    match (what, words.len()) {
        ("add", 3) => {
            let (name, file) = (name(1)?, Path::new(words[2]));
            if let Err(why) = add(&root, name, file, often.unwrap_or(EVERY)) {
                return failed(why);
            }
            let said = format!("{name} is set up\n");
            // The first note at once, where there is something to note.
            let Ok((note, warning)) = head(&root, now) else {
                return Ok((
                    said + "the first note comes with the next record\n",
                    None,
                    0,
                ));
            };
            match note_now(&root, &note, Some(name), ANSWER, put) {
                Ok((text, all)) => Ok((said + &text, warning, i32::from(!all))),
                Err(why) => Ok((said, Some(why), 1)),
            }
        }
        ("remove", 2) => match remove(&root, name(1)?) {
            Ok(file) => Ok((
                format!(
                    "{} is removed; {} stays as it is\n",
                    name(1)?,
                    file.display()
                ),
                None,
                0,
            )),
            Err(why) => failed(why),
        },
        ("list", 1) => match load(&root) {
            Ok(places) if json => Ok((
                crate::canonical::to_string(&json!({ "places": places }))
                    .map_err(|e| e.to_string())?
                    + "\n",
                None,
                0,
            )),
            Ok(places) => Ok((list(&places, now), None, 0)),
            Err(why) => failed(why),
        },
        ("now", 1 | 2) => {
            let name = words.get(1).map(|_| name(1)).transpose()?;
            let done = head(&root, now).and_then(|(note, warning)| {
                let (text, all) = note_now(&root, &note, name, ANSWER, put)?;
                Ok((text, warning, i32::from(!all)))
            });
            done.or_else(failed)
        }
        ("print", 1) => match head(&root, now) {
            Ok((note, warning)) => Ok((note.line().map_err(|e| e.to_string())? + "\n", warning, 0)),
            Err(why) => failed(why),
        },
        _ => Err(WRONG_WORDS.into()),
    }
}
