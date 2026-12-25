// SPDX-License-Identifier: BSD-3-Clause
//! `aeon ledger`.

use super::{CliError, Mode, Told, Words, line, said, usage, wrong};
use aeon::ledger::{archive, cost, survival};
use aeon::report::{Format, Invocation};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug)]
pub enum Command {
    /// The figures of one file.
    File(PathBuf),
    Build(PathBuf),
    Cost(PathBuf),
    Survival(PathBuf, Vec<PathBuf>, u64),
    Archive(PathBuf, i64, bool),
    Extract(PathBuf, String),
}

pub fn parse(words: Words, args: Vec<OsString>) -> Result<Mode, CliError> {
    let action = args.first().and_then(|a| a.to_str()).unwrap_or_default();
    match action {
        "verify" => return Ok(Mode::Words(verify, args)),
        "head" => return Ok(Mode::Words(head, args)),
        "anchor" => return Ok(Mode::Words(anchor, args)),
        "audit" | "nightly" => return Ok(Mode::Words(audit, args)),
        _ => words.bare()?,
    }
    let root = words.root();
    Ok(Mode::Ledger(match action {
        "build" => Command::Build(root),
        "cost" if words.on("--json") => Command::Cost(root),
        "report" => {
            let as_json = words.on("--json");
            return Ok(Mode::Report(Invocation::Show {
                name: "ledger".into(),
                format: if as_json { Format::Json } else { Format::Text },
                root,
                day: None,
                of: Default::default(),
            }));
        }
        "survival" => {
            let budget = words.parsed("--budget", "a number of seconds", |_| true)?;
            let repos = words.all("--repo").map(PathBuf::from).collect();
            let budget = budget.unwrap_or(survival::DEFAULT_BUDGET_SECS);
            Command::Survival(root, repos, budget)
        }
        "archive" => match words.text("--extract")? {
            Some(path) if !words.on("--dry-run") => Command::Extract(root, path),
            Some(_) => return Err(wrong()),
            None => {
                let days = words.parsed("--older-than", "a number of days", |n: &i64| *n >= 0)?;
                Command::Archive(root, days.unwrap_or(14), words.on("--dry-run"))
            }
        },
        _ => Command::File(words.path("--json").ok_or_else(wrong)?),
    }))
}

fn verify(args: Vec<OsString>) -> Result<Told, CliError> {
    let (text, code) = aeon::chain::verify(&args[1..]).map_err(usage)?;
    Ok((text, None, code))
}

fn head(args: Vec<OsString>) -> Result<Told, CliError> {
    aeon::chain::head(&args[1..]).map_err(usage)
}

fn anchor(args: Vec<OsString>) -> Result<Told, CliError> {
    aeon::chain::anchor(&args[1..]).map_err(usage)
}

fn audit(args: Vec<OsString>) -> Result<Told, CliError> {
    let (text, code) = aeon::ledger::audit::cli(&args)?;
    Ok((text, None, code))
}

/// Make the state dir when nothing was recorded yet; no folder a user names.
fn made(root: &Path) -> std::io::Result<()> {
    match root == aeon::store::default_root() {
        true => std::fs::create_dir_all(root),
        false => Ok(()),
    }
}

impl Command {
    pub fn carry_out(self) -> Result<Told, CliError> {
        Ok(line(match self {
            Self::File(path) => {
                let file = std::io::BufReader::new(aeon::ledger::source::file(&path)?);
                aeon::ledger::read(file)?.to_json().to_string()
            }
            Self::Build(root) => {
                made(&root)?;
                let (s, c) = cost::build(&root)?;
                let total = c.total_usd();
                format!(
                    "records.db: {} records, {} rows, {} skips, ${total:.2} total",
                    s.records, s.rows, s.skips
                )
            }
            Self::Cost(root) => {
                made(&root)?;
                aeon::canonical::text(&cost::report(&root)?)
            }
            Self::Survival(root, repos, budget) => {
                let opts = survival::Options {
                    budget: Some(Duration::from_secs(budget)),
                    progress: true,
                };
                let s = survival::run(&root, &repos, opts)?;
                format!(
                    "survival: {} landings, {} unresolved, {} checks added, {} pending, {} repos indexed, {} left for the next run",
                    s.landings, s.unresolved, s.checks, s.pending, s.indexed, s.left
                )
            }
            Self::Archive(root, older_than, dry_run) => {
                let now = aeon::clock::now();
                let options = archive::Options {
                    older_than,
                    dry_run,
                    today: now.date_naive(),
                    archived_at: aeon::clock::seconds(now),
                };
                return Ok(said(archive::run(&root, &options)?.text(dry_run)));
            }
            Self::Extract(root, path) => {
                format!("restored {}", archive::extract(&root, &path)?.display())
            }
        }))
    }
}
