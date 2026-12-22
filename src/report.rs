// SPDX-License-Identifier: BSD-3-Clause
//! A1-REPORTS (D92, T596): reports built into Aeon, not plugins. A report is
//! a module under src/report/ implementing [`Report`]; [`registry`] names them.
//!
//! `aeon report list` and `aeon report NAME [json|--json|text] [--root DIR]
//! [--day YYYY-MM-DD]`. `aeon ledger report [--json]` is an alias of
//! `aeon report ledger [text|json]` and prints the same document.

pub mod agent;
pub mod build;
pub mod gitlines;
pub mod hourly;
pub mod ledger;
pub mod pace;
pub mod value;
pub mod weekly;

use chrono::NaiveDate;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// One built-in report.
pub trait Report {
    fn name(&self) -> &'static str;
    /// One line for `aeon report list`.
    fn about(&self) -> &'static str;
    /// The data document for ROOT and DAY (None: now).
    fn data(&self, root: &Path, day: Option<NaiveDate>) -> Result<Value, String>;
    /// The HTML page of a data document; None until the report has one.
    fn html(&self, _data: &Value) -> Option<String> {
        None
    }
    /// True when the report needs arguments beyond ROOT and DAY (such as
    /// `agent`'s --agent): it then has no parameterless MCP resources.
    fn needs_args(&self) -> bool {
        false
    }
    /// A plain-text rendering, when the report has one (the default format then).
    fn text(&self, _data: &Value) -> Option<String> {
        None
    }
}

/// Every built-in report, in listing order.
pub fn registry() -> Vec<Box<dyn Report>> {
    vec![
        Box::new(hourly::Hourly),
        Box::new(ledger::LedgerReport),
        Box::new(weekly::Weekly),
        Box::new(agent::AgentReport(None)),
    ]
}

pub fn find(name: &str) -> Option<Box<dyn Report>> {
    if let Some(who) = name.strip_prefix(agent::PREFIX).filter(|w| !w.is_empty()) {
        return Some(Box::new(agent::AgentReport(Some(who.to_string()))));
    }
    registry().into_iter().find(|r| r.name() == name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The report's text when it has one, else JSON.
    Default,
    Text,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    List,
    Show {
        name: String,
        format: Format,
        root: PathBuf,
        day: Option<NaiveDate>,
    },
    Build {
        name: String,
        root: PathBuf,
        day: Option<NaiveDate>,
    },
}

pub const USAGE: &str = "expected report list or report NAME [json|--json|text|build] [--root DIR] [--day YYYY-MM-DD] [--agent NAME (report agent)]";

/// Parses the words after `aeon report`.
pub fn parse(args: &[OsString]) -> Result<Invocation, String> {
    let words: Vec<&str> = args
        .iter()
        .map(|a| a.to_str().ok_or_else(|| USAGE.to_string()))
        .collect::<Result<_, _>>()?;
    match words.as_slice() {
        ["list"] => return Ok(Invocation::List),
        [] | ["list", ..] => return Err(USAGE.into()),
        _ => {}
    }
    let name = words[0].to_string();
    let (mut format, mut root, mut day) = (None, crate::store::default_root(), None);
    let mut build = false;
    let mut who: Option<String> = None;
    let mut it = words[1..].iter();
    while let Some(w) = it.next() {
        match *w {
            "json" | "--json" if format.is_none() && !build => format = Some(Format::Json),
            "text" if format.is_none() && !build => format = Some(Format::Text),
            "build" if format.is_none() && !build => build = true,
            "--agent" if name == "agent" && who.is_none() => {
                who = Some(it.next().ok_or_else(|| USAGE.to_string())?.to_string())
            }
            "--root" => root = it.next().ok_or_else(|| USAGE.to_string())?.into(),
            "--day" => {
                let d = it.next().ok_or_else(|| USAGE.to_string())?;
                day = Some(
                    NaiveDate::parse_from_str(d, "%Y-%m-%d")
                        .map_err(|_| format!("--day {d}: expected YYYY-MM-DD"))?,
                );
            }
            _ => return Err(USAGE.into()),
        }
    }
    let name = match who {
        Some(w) => format!("{}{}", agent::PREFIX, agent::resolve(&root, &w)?),
        None if name == "agent" => return Err("report agent needs --agent NAME".into()),
        None => name,
    };
    if build {
        return Ok(Invocation::Build { name, root, day });
    }
    Ok(Invocation::Show {
        name,
        format: format.unwrap_or(Format::Default),
        root,
        day,
    })
}

/// `aeon report list`: one line per report.
pub fn list() -> String {
    registry()
        .iter()
        .map(|r| format!("{}\t{}\n", r.name(), r.about()))
        .collect()
}

/// The error for a report name that is not in the registry.
pub fn unknown(name: &str) -> String {
    let names: Vec<_> = registry().iter().map(|r| r.name()).collect();
    format!("no report {name} (reports: {})", names.join(", "))
}

/// The printed output of one report (without the final newline for JSON).
pub fn render(
    name: &str,
    root: &Path,
    day: Option<NaiveDate>,
    format: Format,
) -> Result<String, String> {
    let report = find(name).ok_or_else(|| unknown(name))?;
    let data = report.data(root, day)?;
    match format {
        Format::Json => Ok(crate::canonical::text(&data)),
        Format::Text => report
            .text(&data)
            .ok_or_else(|| format!("report {name} has no text form; use json")),
        Format::Default => Ok(report
            .text(&data)
            .unwrap_or_else(|| crate::canonical::text(&data))),
    }
}

/// Runs an invocation and returns what to print.
pub fn execute(inv: &Invocation) -> Result<String, String> {
    match inv {
        Invocation::List => Ok(list()),
        Invocation::Show {
            name,
            format,
            root,
            day,
        } => {
            render(name, root, *day, *format).map(|s| if s.ends_with('\n') { s } else { s + "\n" })
        }
        Invocation::Build { name, root, day } => build::build(name, root, *day).map(|b| {
            let mut out = format!("{}\n", b.json.display());
            if let Some(h) = b.html {
                out += &format!("{}\n", h.display());
            }
            out
        }),
    }
}

#[cfg(test)]
mod tests;
