// SPDX-License-Identifier: BSD-3-Clause
//! Reports built into Aeon. A report is
//! a module under src/report/ implementing [`Report`]; [`registry`] names them.
//!
//! `aeon report list` and `aeon report NAME [json|--json|text] [--root DIR]
//! [--day YYYY-MM-DD]`. `aeon ledger report [--json]` is an alias of
//! `aeon report ledger [text|json]` and prints the same document.

pub mod agent;
pub mod build;
pub(crate) mod figures;
pub mod gitlines;
pub mod hourly;
pub mod ledger;
pub mod pace;
mod page;
pub(crate) mod records;
pub mod usage;
pub mod value;
pub mod weekly;

use crate::WRONG_WORDS;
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
        Box::new(usage::UsageReport),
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
    Rating {
        root: PathBuf,
        agent: Option<String>,
        role: Option<String>,
        history: bool,
        json: bool,
        of: Of,
    },
    Show {
        name: String,
        format: Format,
        root: PathBuf,
        day: Option<NaiveDate>,
        of: Of,
    },
    Build {
        name: String,
        root: PathBuf,
        day: Option<NaiveDate>,
        host: Option<String>,
    },
}

/// Whose results are looked at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Of {
    #[default]
    All,
    /// Those of one host.
    Host(String),
    /// Those of every host, each by itself.
    Each,
}

/// Print what `one` gives for the results asked for. Those of each host: with
/// `json` as `{"hosts": {ID: DOCUMENT}}`, else as texts below their IDs.
pub(crate) fn by_host(
    root: &Path,
    of: &Of,
    json: bool,
    one: impl Fn() -> Result<String, String>,
) -> Result<String, String> {
    match of {
        Of::All => return one(),
        Of::Host(host) => return crate::host::with(root, Some(host), one),
        Of::Each => {}
    }
    let mut parts = Vec::new();
    for host in crate::host::each(root)? {
        let text = crate::host::with(root, Some(&host), &one)?;
        parts.push((host, text));
    }
    if !json {
        let part = |(host, text): &(String, String)| format!("Host {host}\n{}\n", text.trim_end());
        return Ok(parts.iter().map(part).collect::<Vec<_>>().join("\n"));
    }
    let mut hosts = serde_json::Map::new();
    for (host, text) in parts {
        let doc = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        hosts.insert(host, doc);
    }
    Ok(crate::canonical::text(&serde_json::json!({"hosts": hosts})) + "\n")
}

/// Parses the words after `aeon report`.
pub fn parse(args: &[OsString]) -> Result<Invocation, String> {
    let words: Vec<&str> = args
        .iter()
        .map(|a| a.to_str().ok_or(WRONG_WORDS))
        .collect::<Result<_, _>>()?;
    match words.as_slice() {
        ["list"] => return Ok(Invocation::List),
        [] | ["list", ..] => return Err(WRONG_WORDS.into()),
        _ => {}
    }
    let name = words[0].to_string();
    let (mut format, mut root, mut day) = (None, crate::store::default_root(), None);
    let mut build = false;
    let mut who: Option<String> = None;
    let mut of = Of::All;
    let mut it = words[1..].iter();
    while let Some(w) = it.next() {
        match *w {
            "json" | "--json" if format.is_none() && !build => format = Some(Format::Json),
            "text" if format.is_none() && !build => format = Some(Format::Text),
            "build" if format.is_none() && !build => build = true,
            "--agent" if name == "agent" && who.is_none() => {
                who = Some(it.next().ok_or(WRONG_WORDS)?.to_string())
            }
            "--host" if of == Of::All => of = Of::Host(it.next().ok_or(WRONG_WORDS)?.to_string()),
            "--by-host" if of == Of::All => of = Of::Each,
            "--root" => root = it.next().ok_or(WRONG_WORDS)?.into(),
            "--day" => {
                let d = it.next().ok_or(WRONG_WORDS)?;
                day = Some(
                    NaiveDate::parse_from_str(d, "%Y-%m-%d")
                        .map_err(|_| format!("--day {d}: expected YYYY-MM-DD"))?,
                );
            }
            _ => return Err(WRONG_WORDS.into()),
        }
    }
    let name = match who {
        Some(w) => format!("{}{}", agent::PREFIX, agent::resolve(&root, &w)?),
        None if name == "agent" => return Err("report agent needs --agent NAME".into()),
        None => name,
    };
    if build {
        let host = match of {
            Of::All => None,
            Of::Host(host) => Some(host),
            Of::Each => return Err("report NAME build takes --host ID, not --by-host".into()),
        };
        return Ok(Invocation::Build {
            name,
            root,
            day,
            host,
        });
    }
    Ok(Invocation::Show {
        name,
        format: format.unwrap_or(Format::Default),
        root,
        day,
        of,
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

/// The data document of `report`, which says so when the chain of the records
/// it rests on is broken ([`crate::chain`]).
pub fn data(report: &dyn Report, root: &Path, day: Option<NaiveDate>) -> Result<Value, String> {
    let mut data = report.data(root, day)?;
    crate::chain::note(root, &mut data);
    crate::host::note(root, &mut data);
    Ok(data)
}

/// The lines of a document's `chain` and of its hosts, below the text made
/// of it.
pub(crate) fn with_chain(mut text: String, data: &Value) -> String {
    let chain = data["chain"]["text"].as_str().map(str::to_owned);
    for line in chain.into_iter().chain(crate::host::line(data)) {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&line.replace(char::is_control, " "));
        text.push('\n');
    }
    text
}

/// The printed output of one report (without the final newline for JSON).
pub fn render(
    name: &str,
    root: &Path,
    day: Option<NaiveDate>,
    format: Format,
) -> Result<String, String> {
    let report = find(name).ok_or_else(|| unknown(name))?;
    let data = data(report.as_ref(), root, day)?;
    let text = |data| Some(with_chain(report.text(data)?, data));
    match format {
        Format::Json => Ok(crate::canonical::text(&data)),
        Format::Text => {
            text(&data).ok_or_else(|| format!("report {name} has no text form; use json"))
        }
        Format::Default => Ok(text(&data).unwrap_or_else(|| crate::canonical::text(&data))),
    }
}

/// Runs an invocation and returns what to print.
pub fn execute(inv: &Invocation) -> Result<String, String> {
    match inv {
        Invocation::List => Ok(list()),
        Invocation::Rating {
            root,
            agent,
            role,
            history,
            json,
            of,
        } => by_host(root, of, *json, || {
            let now = crate::clock::now();
            let mut doc = crate::bench::rating::read(
                root,
                now.timestamp(),
                agent.as_deref(),
                role.as_deref(),
                *history,
            )
            .map_err(|e| e.to_string())?;
            crate::chain::note(root, &mut doc);
            crate::host::note(root, &mut doc);
            Ok(if *json {
                crate::canonical::text(&doc) + "\n"
            } else {
                with_chain(crate::bench::rating::text(&doc), &doc)
            })
        }),
        Invocation::Show {
            name,
            format,
            root,
            day,
            of,
        } => {
            let report = find(name).ok_or_else(|| unknown(name))?;
            let texts = *format != Format::Json && report.text(&Value::Null).is_some();
            by_host(root, of, !texts, || {
                let text = render(name, root, *day, *format)?;
                Ok(if text.ends_with('\n') {
                    text
                } else {
                    text + "\n"
                })
            })
        }
        Invocation::Build {
            name,
            root,
            day,
            host,
        } => crate::host::with(root, host.as_deref(), || build::build(name, root, *day)).map(|b| {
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
