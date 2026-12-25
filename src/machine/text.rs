// SPDX-License-Identifier: BSD-3-Clause
//! `aeon machine`: the grades, their reasons, what would help and the load
//! of this moment; and the setting that turns it all off.
use super::Resource;
use super::collect::{Recording, now, recording};
use super::grade::{Report, percent, report};
use super::load::{Disk, Load, Missing, Use};
use super::rules::{self, Key, RULES};
use super::stretch::{self, Share};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::{fmt::Write, io, path::Path};

const SETTING: &str = "machine.json";
const READ: &str = "read";
pub(super) const OFF: &str =
    "reading the load is off; `aeon machine on` turns it on, for a running view too";

fn settings(state: &Path) -> Map<String, Value> {
    let text = std::fs::read(state.join(SETTING)).ok();
    let all = text.and_then(|t| serde_json::from_slice(&t).ok());
    all.unwrap_or_default()
}

/// Whether the load is read in the background; it is until switched off.
pub(super) fn on(state: &Path) -> bool {
    settings(state).get(READ).and_then(Value::as_bool) != Some(false)
}

/// `aeon machine on` and `off`; what the command says.
pub fn turn(state: &Path, on: bool) -> io::Result<&'static str> {
    let mut all = settings(state);
    all.insert(READ.into(), on.into());
    let text = crate::canonical::text(&all.into()) + "\n";
    crate::files::replace(&state.join(SETTING), text.as_bytes())?;
    Ok(match on {
        true => "Aeon reads the load of this computer while a view runs.",
        false => "Aeon no longer reads the load of this computer. The records so far stay.",
    })
}

/// `aeon machine`, or the document of `--json`.
pub fn show(state: &Path, as_json: bool) -> io::Result<String> {
    let at: DateTime<Utc> = crate::clock::now();
    let report = report(&stretch::read(state, at)?);
    let by = recording(state);
    let (load, missing) = now();
    Ok(match as_json {
        true => crate::canonical::text(&document(at, &report, load.as_ref(), &missing, by)),
        false => text(&report, load.as_ref(), &missing, by),
    })
}

pub(super) fn document(
    at: DateTime<Utc>,
    report: &Report,
    load: Option<&Load>,
    missing: &Missing,
    by: Recording,
) -> Value {
    let disks = load.map(|l| {
        let disk = |d: &Disk| json!({"name": d.name, "solid": d.solid});
        l.disks.iter().map(disk).collect::<Vec<_>>()
    });
    let rules: Map<_, _> = RULES
        .iter()
        .map(|r| (r.name.to_owned(), r.limit.into()))
        .collect();
    json!({
        "schema": 1,
        "at": crate::clock::seconds(at),
        "computer": {
            "system": std::env::consts::OS,
            "cores": load.map(|l| l.cores),
            "memory": load.and_then(|l| l.memory.total),
            "disks": disks,
        },
        "days": rules::limit(Key::Days),
        "grade": report.computer,
        "resources": report.resources,
        "work": report.work,
        "builds": report.builds,
        "programs": {"agents": report.agents, "others": report.others},
        "helps": report.helps,
        "recording": by,
        "now": load,
        "missing": missing,
        "rules": rules,
    })
}

/// A figure, or "-" where it can't be read.
fn or_dash<T>(value: Option<T>, show: impl FnOnce(T) -> String) -> String {
    value.map_or("-".into(), show)
}

fn bytes(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.1} GB", n / 1e9),
        n if n >= 1e6 => format!("{:.1} MB", n / 1e6),
        n => format!("{:.0} kB", n / 1e3),
    }
}

fn each_second(n: Option<f64>) -> String {
    or_dash(n, |n| format!("{}/s", bytes(n)))
}

pub(super) fn text(
    report: &Report,
    load: Option<&Load>,
    missing: &Missing,
    by: Recording,
) -> String {
    let mut out = String::new();
    // Writing to a string does not fail.
    let _ = write(&mut out, report, load, missing, by);
    out.trim_end().to_owned()
}

fn write(
    out: &mut String,
    report: &Report,
    load: Option<&Load>,
    missing: &Missing,
    by: Recording,
) -> std::fmt::Result {
    match &report.computer.grade {
        Some(g) => {
            writeln!(out, "Computer {}", report.computer.line())?;
            if let Some(cause) = g.cause() {
                writeln!(out, "  {cause}")?;
            }
            writeln!(
                out,
                "  between {} and {}, by {} stretches of working time in {} days",
                percent(g.from),
                percent(g.to),
                report.computer.stretches,
                rules::limit(Key::Days),
            )?;
        }
        None => writeln!(out, "Computer: {}", report.computer.line())?,
    }
    if report.computer.stretches > 0 {
        writeln!(out)?;
        for (r, v) in &report.resources {
            writeln!(out, "  {:<11}{}", r.name(), v.line())?;
        }
        writeln!(out, "\nBy the work")?;
        for (kind, v) in &report.work {
            writeln!(out, "  {:<11}{}", kind.name(), v.line())?;
        }
        writeln!(out, "\nTaken while agents worked")?;
        let row = |out: &mut String, name: &str, s: &Share| {
            writeln!(
                out,
                "  {name:<16}processor {:>4}  memory {:>4}  files {}/s",
                percent(s.processor),
                percent(s.memory),
                bytes(s.disk),
            )
        };
        row(out, "agents", &report.agents)?;
        row(out, "other programs", &report.others)?;
    }
    if !report.helps.is_empty() {
        writeln!(out, "\nWhat would help")?;
        for help in &report.helps {
            writeln!(out, "  {help}")?;
        }
    }
    writeln!(out, "\nNow")?;
    if let Some(load) = load {
        now_text(out, load)?;
    }
    if !missing.is_empty() {
        writeln!(out, "\nNot read")?;
        for (what, why) in missing {
            writeln!(out, "  {what}: {why}")?;
        }
    }
    let said = match by {
        Recording::Off => Some(OFF),
        Recording::No => {
            Some("nobody records now: `aeon top` does while it runs, and `aeon machine record`")
        }
        Recording::Here | Recording::Elsewhere => None,
    };
    said.map_or(Ok(()), |said| writeln!(out, "\n{said}"))
}

fn now_text(out: &mut String, load: &Load) -> std::fmt::Result {
    let short = |held: Option<bool>| if held == Some(true) { "  short" } else { "" };
    let share = |s: Option<f64>| or_dash(s, percent);
    let size = |n: Option<u64>| or_dash(n, |n| bytes(n as f64));
    writeln!(
        out,
        "  processor  {} of {} cores, {} threads wait{}",
        share(load.processor),
        load.cores,
        or_dash(load.waiting, |n| n.to_string()),
        short(load.short.processor),
    )?;
    let m = &load.memory;
    writeln!(
        out,
        "  memory     {} of {} in use, {} of {} promised, to disk {}, back {}{}",
        size(m.used),
        size(m.total),
        size(m.promised),
        size(m.limit),
        each_second(m.paged_out),
        each_second(m.paged_in),
        short(load.short.memory),
    )?;
    if load.disks.is_empty() {
        writeln!(out, "  disk       -")?;
    }
    for d in &load.disks {
        let kind = match d.solid {
            Some(true) => " (solid state)",
            Some(false) => " (spinning)",
            None => "",
        };
        writeln!(
            out,
            "  {:<10} busy {}, queue {}, waits {}, reads {}, writes {}{}",
            format!("{}{kind}", d.name),
            share(d.busy),
            or_dash(d.queue, |q| format!("{q:.1}")),
            or_dash(d.wait_ms, |w| format!("{w:.1} ms")),
            each_second(d.read),
            each_second(d.written),
            short(load.short.disk.filter(|_| rules::slow(d) == Some(true))),
        )?;
    }
    if load.adapters.is_empty() {
        writeln!(out, "  network    -")?;
    }
    for a in load.adapters.iter().filter(|a| a.up) {
        writeln!(
            out,
            "  {:<10} in {}, out {}, of {}{}",
            a.name,
            each_second(a.received),
            each_second(a.sent),
            or_dash(a.speed, |s| format!("{:.0} Mbit/s", s / 1e6)),
            short(load.short.network),
        )?;
    }
    let used = |u: &Use| {
        format!(
            "{} cores, {}, reads {}, writes {}",
            or_dash(u.cores, |c| format!("{c:.2}")),
            size(u.promised.or(u.memory)),
            each_second(u.read),
            each_second(u.written),
        )
    };
    for t in load.trees.iter().filter(|t| t.working) {
        let kind = t.kind.map_or("", |k| k.name());
        writeln!(out, "  {} {}  {kind}  {}", t.agent, t.pid, used(&t.used))?;
    }
    let idle = load.trees.iter().filter(|t| !t.working).count();
    if idle > 0 {
        writeln!(out, "  {idle} more agents or windows that do nothing now")?;
    }
    writeln!(out, "  all agents      {}", used(&load.agents))?;
    writeln!(out, "  other programs  {}", used(&load.others))
}

impl Resource {
    /// What the panel of the view shows as "-" when this can't be read.
    pub fn missing(self, all: &Missing) -> Option<&str> {
        let names: &[&str] = match self {
            Self::Processor => &["processor"],
            Self::Memory => &["memory", "memory promised", "memory in use"],
            Self::Disk => &["disks"],
            Self::Network => &["network"],
        };
        names.iter().find_map(|n| all.get(n)).map(String::as_str)
    }
}
