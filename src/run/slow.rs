// SPDX-License-Identifier: BSD-3-Clause
//! A slow task: idle priority and a cap on the processor time of its whole
//! tree, taken back as one. What was there before is kept in a file of the
//! state dir, so that any later Aeon can give it back.
use super::acts::{Hands, Level, Target, carried};
use super::host;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// The cap when none is named, and what may be named.
pub const PERCENT: u8 = 25;
pub const PERCENTS: std::ops::RangeInclusive<u8> = 5..=90;

/// A process by its number and start.
pub(crate) type Id = (u32, u64);

/// What is known of a slowed task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Slowed {
    /// The first process of the tree: the cap is named after it.
    pub key: Id,
    /// Its priority before.
    pub before: Level,
    pub cpu: u8,
    pub processes: Vec<Id>,
}

impl Slowed {
    fn json(&self, boot: &str) -> Value {
        json!({"boot": boot, "key": self.key, "before": self.before.name(),
            "cpu": self.cpu, "processes": self.processes})
    }

    fn read(v: &Value, boot: &str) -> Option<Self> {
        if v["boot"] != boot {
            return None;
        }
        Some(Self {
            key: serde_json::from_value(v["key"].clone()).ok()?,
            before: Level::from_name(v["before"].as_str()?)?,
            cpu: v["cpu"].as_u64()?.try_into().ok()?,
            processes: serde_json::from_value(v["processes"].clone()).ok()?,
        })
    }
}

fn folder(state: &Path) -> PathBuf {
    state.join("slow")
}

fn file(state: &Path, (pid, start): Id) -> PathBuf {
    folder(state).join(format!("{pid}-{start}.json"))
}

pub(super) fn keep(state: &Path, is: &Slowed) -> io::Result<()> {
    let text = is.json(&host::boot_id()).to_string();
    crate::files::replace(&file(state, is.key), text.as_bytes())
}

pub(super) fn forget(state: &Path, key: Id) -> io::Result<()> {
    match std::fs::remove_file(file(state, key)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The slowed tasks of which something lives. The file of one that ended
/// goes.
pub(super) fn all(state: &Path, lives: impl Fn(Id) -> bool) -> Vec<Slowed> {
    let Ok(files) = std::fs::read_dir(folder(state)) else {
        return Vec::new();
    };
    let boot = host::boot_id();
    let mut out = Vec::new();
    for path in files.flatten().map(|f| f.path()) {
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match Slowed::read(&v, &boot) {
            Some(is) if is.processes.iter().any(|p| lives(*p)) => out.push(is),
            _ => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    out
}

pub(super) fn lives((pid, start): Id) -> bool {
    host::started(pid) == Some(start)
}

/// The slowed processes that live.
pub(crate) fn processes(state: &Path) -> BTreeSet<Id> {
    let all = all(state, lives);
    let all = all.into_iter().flat_map(|s| s.processes);
    all.filter(|p| lives(*p)).collect()
}

fn of(all: Vec<Slowed>, procs: &[Id]) -> Option<Slowed> {
    let mine = |s: &Slowed| s.processes.iter().any(|p| procs.contains(p));
    all.into_iter().find(mine)
}

fn add(notes: &mut Vec<String>, note: String) {
    if !notes.contains(&note) {
        notes.push(note);
    }
}

pub(super) fn slow(target: &Target, percent: u8, hands: &mut impl Hands) -> io::Result<String> {
    let (mut m, mut procs) = carried(target, hands)?;
    let mut is = match of(hands.slowed()?, &procs) {
        // Slowed before: only the cap may change.
        Some(is) => Slowed { cpu: percent, ..is },
        None => Slowed {
            key: procs[0],
            before: hands.level(procs[0].0),
            cpu: percent,
            processes: Vec::new(),
        },
    };
    let again = !is.processes.is_empty();
    let mut done = Vec::new();
    let mut notes = Vec::new();
    let (mut ranked, mut capped) = (false, false);
    // What it starts meanwhile is caught by another look.
    for _ in 0..8 {
        is.processes
            .extend(procs.iter().filter(|p| !done.contains(*p)));
        is.processes.sort();
        is.processes.dedup();
        // Kept first: what is set must never be without a way back.
        hands.keep(&is)?;
        match hands.rank(&procs, Level::Idle) {
            Ok(more) => {
                ranked = true;
                more.into_iter().for_each(|n| add(&mut notes, n));
            }
            Err(e) => add(&mut notes, format!("priority not set: {e}")),
        }
        match hands.cap(is.key, &procs, Some(percent)) {
            Ok(more) => {
                capped = true;
                more.into_iter().for_each(|n| add(&mut notes, n));
            }
            Err(e) => add(&mut notes, format!("no processor cap: {e}")),
        }
        if procs.iter().any(|p| {
            let name = m.procs.get(&p.0).map(|p| p.name.as_str());
            name.is_some_and(|n| n.eq_ignore_ascii_case("wsl.exe"))
        }) {
            // Nothing says for certain which Linux processes are this run's.
            add(&mut notes, "what it runs in WSL keeps its speed".into());
        }
        done.append(&mut procs);
        let Ok(now) = carried(target, hands) else {
            break;
        };
        (m, procs) = now;
        if procs.iter().all(|p| done.contains(p)) {
            break;
        }
    }
    if !ranked && !capped {
        if !again {
            hands.forget(is.key)?;
        }
        return Err(io::Error::other(notes.join("; ")));
    }
    let mut text = match capped {
        true => format!("slow, at most {percent}% of the processor"),
        false => "slow by priority alone".into(),
    };
    for note in notes {
        text.push_str(&format!("; {note}"));
    }
    Ok(text)
}

pub(super) fn full(target: &Target, hands: &mut impl Hands) -> io::Result<String> {
    let (_, procs) = carried(target, hands)?;
    let is = of(hands.slowed()?, &procs).ok_or_else(|| io::Error::other("it is not slow"))?;
    // While the cap stands so does its file: the way back stays open.
    let mut notes = hands.cap(is.key, &procs, None)?;
    match hands.rank(&procs, is.before) {
        Ok(more) => notes.extend(more),
        Err(e) => notes.push(format!("priority not set: {e}")),
    }
    hands.forget(is.key)?;
    let mut text = "full speed again".to_owned();
    if is.before != Level::Normal {
        text.push_str(&format!(", priority {}", is.before.name()));
    }
    for note in notes {
        text.push_str(&format!("; {note}"));
    }
    Ok(text)
}

#[cfg(test)]
#[path = "slow_tests.rs"]
mod tests;
