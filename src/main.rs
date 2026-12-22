// SPDX-License-Identifier: BSD-3-Clause
//! Command-line entry point for the live view and reporting tools.
#![deny(unsafe_code)]

mod completions;

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process;
use std::time::Duration;

use completions::USAGE;

fn main() {
    #[cfg(windows)]
    if env::args_os()
        .skip(1)
        .eq([OsString::from("--internal-etw-helper")])
    {
        if let Err(err) = aeon::run::deep::helper() {
            eprintln!("deep disabled: {err}");
            process::exit(1);
        }
        return;
    }
    let code = match dispatch(env::args_os()) {
        Ok(code) => code,
        Err(CliError::Usage(message)) => {
            eprintln!("Aeon: {message}");
            eprintln!("{USAGE}");
            2
        }
        Err(CliError::Run(err)) => {
            eprintln!("Aeon: {err}");
            1
        }
    };
    process::exit(code);
}

#[derive(Debug)]
enum CliError {
    Usage(String),
    Run(io::Error),
}

/// What `aeon --version` prints: the name and the version from Cargo.toml.
fn version() -> String {
    format!("aeon {}", env!("AEON_VERSION"))
}

/// The arguments of a command that runs benchmark passes without `--log`,
/// whose level this thread's stderr log then has. Others get theirs back.
fn logged(
    args: Vec<OsString>,
    passes: bool,
    variable: Option<OsString>,
) -> Result<Vec<OsString>, CliError> {
    if !passes {
        return Ok(args);
    }
    let (args, level) = aeon::log::take(args, variable.as_deref()).map_err(CliError::Usage)?;
    aeon::log::start(level);
    Ok(args)
}

fn dispatch(args: impl IntoIterator<Item = OsString>) -> Result<i32, CliError> {
    match parse(args)? {
        Mode::Version => {
            println!("{}", version());
            Ok(0)
        }
        Mode::Completions => {
            print!("{}", completions::zsh());
            Ok(0)
        }
        Mode::Deep(command) => {
            println!("{}", command.execute().map_err(CliError::Run)?);
            Ok(0)
        }
        Mode::Installed(json) => {
            let root = aeon::store::default_root();
            let table = aeon::discover::installed(&root, json).map_err(CliError::Run)?;
            println!("{table}");
            Ok(0)
        }
        Mode::Help => {
            println!("{USAGE}");
            Ok(0)
        }
        Mode::Top => {
            aeon::live::run().map_err(CliError::Run)?;
            Ok(0)
        }
        Mode::Sessions(agent, since) => {
            let home = agent.home().map_err(CliError::Run)?;
            let report = agent
                .session_adapter()
                .scan(&home, since)
                .map_err(CliError::Run)?;
            println!("{}", report.to_json());
            Ok(0)
        }
        Mode::Export(root, path, day) => {
            aeon::brief::execute(&root, &path, day).map_err(CliError::Run)?;
            Ok(0)
        }
        Mode::History(root, days) => {
            println!(
                "{}",
                aeon::history::execute(&root, days).map_err(CliError::Run)?
            );
            Ok(0)
        }
        Mode::Ledger(path) => {
            let file = std::fs::File::open(path).map_err(CliError::Run)?;
            let ledger = aeon::ledger::read(io::BufReader::new(file)).map_err(CliError::Run)?;
            println!("{}", ledger.to_json());
            Ok(0)
        }
        Mode::Agents(args) => {
            println!(
                "{}",
                aeon::agents::registry::execute(args).map_err(CliError::Run)?
            );
            Ok(0)
        }
        Mode::Profile(args) => {
            println!("{}", aeon::profile::execute(args).map_err(CliError::Run)?);
            Ok(0)
        }
        Mode::Prompt(args) => {
            let (out, code) = aeon::prompt::execute_prompt(args).map_err(CliError::Run)?;
            println!("{out}");
            Ok(code)
        }
        Mode::Tune(args) => {
            let passes = args.first().is_none_or(|a| a != "show");
            let args = logged(args, passes, env::var_os(aeon::log::VARIABLE))?;
            println!(
                "{}",
                aeon::prompt::execute_tune_cmd(args).map_err(CliError::Run)?
            );
            Ok(0)
        }
        Mode::Queue(args) => {
            println!("{}", aeon::prompt::execute(args).map_err(CliError::Run)?);
            Ok(0)
        }
        Mode::Bench(args) => {
            let passes = args.first().is_some_and(|a| a == "run");
            let args = logged(args, passes, env::var_os(aeon::log::VARIABLE))?;
            match aeon::bench::execute(args).map_err(CliError::Run)? {
                serde_json::Value::String(table) => println!("{table}"),
                report => println!("{}", aeon::canonical::text(&report)),
            }
            Ok(0)
        }
        Mode::Quota(root, json) => {
            let output = aeon::ledger::quota::report(&root, json)
                .map_err(|e| CliError::Run(io::Error::other(e)))?;
            println!("{output}");
            Ok(0)
        }
        Mode::LedgerBuild(root) => {
            let (s, c) =
                aeon::ledger::cost::build(&root).map_err(|e| CliError::Run(io::Error::other(e)))?;
            println!(
                "records.db: {} records, {} rows, {} skips, ${:.2} total",
                s.records,
                s.rows,
                s.skips,
                c.total_usd()
            );
            Ok(0)
        }
        Mode::LedgerSurvival(root, repos, budget) => {
            let opts = aeon::ledger::survival::Options {
                budget: Some(std::time::Duration::from_secs(budget)),
                progress: true,
            };
            let s = aeon::ledger::survival::run(&root, &repos, opts)
                .map_err(|e| CliError::Run(io::Error::other(e)))?;
            println!(
                "survival: {} landings, {} unresolved, {} checks added, {} pending, {} repos indexed, {} left for the next run",
                s.landings, s.unresolved, s.checks, s.pending, s.indexed, s.left
            );
            Ok(0)
        }
        Mode::LedgerCost(root) => {
            let v = aeon::ledger::cost::report(&root)
                .map_err(|e| CliError::Run(io::Error::other(e)))?;
            println!("{}", aeon::canonical::text(&v));
            Ok(0)
        }
        Mode::LedgerArchive(root, older_than, dry_run) => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| CliError::Run(io::Error::other(e)))?
                .as_secs() as i64;
            let now = chrono::DateTime::from_timestamp(secs, 0)
                .ok_or_else(|| CliError::Run(io::Error::other("clock out of range")))?;
            let o = aeon::ledger::archive::Options {
                older_than,
                dry_run,
                today: now.date_naive(),
                archived_at: now.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            };
            let rep = aeon::ledger::archive::run(&root, &o)
                .map_err(|e| CliError::Run(io::Error::other(e)))?;
            print!("{}", rep.text(dry_run));
            Ok(0)
        }
        Mode::LedgerExtract(root, path) => {
            let dest = aeon::ledger::archive::extract(&root, &path)
                .map_err(|e| CliError::Run(io::Error::other(e)))?;
            println!("restored {}", dest.display());
            Ok(0)
        }
        Mode::LedgerOps(args) => {
            let (text, code) = aeon::ledger::audit::cli(&args);
            print!("{text}");
            Ok(code)
        }
        Mode::LedgerReport(root, as_json) => dispatch_report(ledger_alias(root, as_json)),
        Mode::Report(inv) => dispatch_report(inv),
        Mode::Mcp(args) => {
            aeon::mcp::execute(args).map_err(CliError::Run)?;
            Ok(0)
        }
        Mode::Market(args) => {
            println!("{}", aeon::market::execute(args).map_err(CliError::Run)?);
            Ok(0)
        }
        Mode::Record(args) => {
            println!(
                "{}",
                aeon::store::record::execute(args).map_err(CliError::Run)?
            );
            Ok(0)
        }
        Mode::Supervise {
            command,
            root,
            policy,
        } => {
            command
                .execute(&root, policy.as_deref())
                .map_err(CliError::Run)?;
            Ok(0)
        }
        Mode::Summary { dir, patterns } => {
            let summary = aeon::run::summarize(&dir, &patterns).map_err(CliError::Run)?;
            println!("{}", summary.to_json());
            Ok(0)
        }
        Mode::Run(dispatch) => {
            let (task, request) = *dispatch;
            let mut helper = aeon::run::deep::for_run();
            let outcome = aeon::protocol::dispatch::execute(task, request, &mut helper)
                .map_err(CliError::Run)?;
            Ok(outcome.exit_code)
        }
        Mode::Event(req) => {
            let (sinks, _) = aeon::protocol::dispatch::sinks();
            let event =
                aeon::protocol::dispatch::event(&req, sinks, Box::new(aeon::protocol::emit::now))
                    .map_err(|e| CliError::Run(io::Error::other(e)))?;
            println!("{}", aeon::canonical::text(&event));
            aeon::protocol::dispatch::record(aeon::store::root().ok().as_deref());
            Ok(0)
        }
        Mode::Scan(root) => {
            for line in aeon::discover::run_scan(&root).map_err(CliError::Run)? {
                println!("{line}");
            }
            Ok(0)
        }
        Mode::Send(req, dry_run) => {
            let msg = req.message(&aeon::discover::dispatch::me());
            if dry_run {
                println!("{}", aeon::canonical::text(&msg));
                return Ok(0);
            }
            let ipc = liminal_net::key::ipc_dir();
            let config = liminal_net::NodeConfig::from_env(
                "aeon-dispatch-sender",
                "aeon",
                aeon::protocol::bus::scope(&ipc),
            )
            .map_err(CliError::Run)?;
            let answer = aeon::discover::dispatch::send(config, &msg).map_err(CliError::Run)?;
            println!("{}", aeon::canonical::text(&answer));
            Ok(0)
        }
        Mode::Card => {
            println!("{}", aeon::canonical::text(&aeon::protocol::card()));
            Ok(0)
        }
        Mode::Protocols => {
            println!("{}", aeon::canonical::text(&aeon::protocol::protocols()));
            Ok(0)
        }
    }
}

#[derive(Debug)]
enum Mode {
    Version,
    Installed(bool),
    Completions,
    Deep(aeon::run::deep::Command),
    Help,
    LedgerOps(Vec<OsString>),
    Top,
    Sessions(
        &'static dyn aeon::agents::Agent,
        Option<chrono::DateTime<chrono::Utc>>,
    ),
    Export(PathBuf, PathBuf, Option<chrono::NaiveDate>),
    History(PathBuf, u32),
    Ledger(PathBuf),
    Quota(PathBuf, bool),
    LedgerBuild(PathBuf),
    LedgerSurvival(PathBuf, Vec<PathBuf>, u64),
    LedgerCost(PathBuf),
    LedgerReport(PathBuf, bool),
    LedgerArchive(PathBuf, i64, bool),
    LedgerExtract(PathBuf, String),
    Report(aeon::report::Invocation),
    Market(Vec<OsString>),
    Record(Vec<OsString>),
    Mcp(Vec<OsString>),
    Profile(Vec<OsString>),
    Queue(Vec<OsString>),
    Prompt(Vec<OsString>),
    Tune(Vec<OsString>),
    Bench(Vec<OsString>),
    Supervise {
        command: aeon::run::supervise::Command,
        root: PathBuf,
        policy: Option<PathBuf>,
    },
    Run(Box<(aeon::protocol::a2a::Task, aeon::run::RunRequest)>),
    Event(Box<aeon::protocol::dispatch::EventRequest>),
    Send(aeon::protocol::dispatch::SendRequest, bool),
    Card,
    Scan(std::path::PathBuf),
    Protocols,
    Agents(Vec<OsString>),
    Summary {
        dir: PathBuf,
        patterns: Vec<String>,
    },
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Mode, CliError> {
    let mut args = args.into_iter();
    let _program = args.next();
    let Some(command) = args.next() else {
        return Ok(Mode::Top);
    };
    let rest: Vec<_> = args.collect();
    completions::validate(
        command.to_str().ok_or_else(|| usage("unknown command"))?,
        &rest,
    )
    .map_err(usage)?;
    if command == "completions" {
        return match rest.len() {
            1 => Ok(Mode::Completions),
            _ => Err(usage("expected completions zsh")),
        };
    }
    let mut args = rest.into_iter();
    if command == "--version" && args.next().is_none() {
        return Ok(Mode::Version);
    }
    if command == "--installed" {
        let rest: Vec<OsString> = args.collect();
        return match rest.as_slice() {
            [] => Ok(Mode::Installed(false)),
            [flag] if flag == "--json" => Ok(Mode::Installed(true)),
            _ => Err(usage("expected --installed [--json]")),
        };
    }
    if (command == "--help" || command == "-h") && args.next().is_none() {
        return Ok(Mode::Help);
    }
    if command == "top" && args.next().is_none() {
        return Ok(Mode::Top);
    }
    use aeon::run::supervise::Command;
    if command == "deep" {
        use aeon::run::deep::Command::*;
        return match (args.next().as_deref().and_then(|s| s.to_str()), args.next()) {
            (Some("status"), None) => Ok(Mode::Deep(Status)),
            (Some("start"), None) => Ok(Mode::Deep(Start)),
            (Some("stop"), None) => Ok(Mode::Deep(Stop)),
            _ => Err(usage("expected deep status|start|stop")),
        };
    }
    if command == "mcp" {
        return Ok(Mode::Mcp(args.collect()));
    }
    if command == "event" {
        return parse_event(args);
    }
    if command == "scan" {
        let rest: Vec<OsString> = args.collect();
        return match rest.as_slice() {
            [] => Ok(Mode::Scan(aeon::store::default_root())),
            [flag, dir] if flag == "--root" => Ok(Mode::Scan(dir.into())),
            _ => Err(usage("expected scan [--root DIR]")),
        };
    }
    if command == "dispatch" {
        return parse_send(args);
    }
    if command == "card" || command == "protocols" {
        if args.next().is_some() {
            return Err(usage("expected no arguments"));
        }
        return Ok(if command == "card" {
            Mode::Card
        } else {
            Mode::Protocols
        });
    }
    if command == "bench" {
        return Ok(Mode::Bench(args.collect()));
    }
    if command == "export" {
        let (mut path, mut day) = (None, None);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--brief") if path.is_none() => {
                    path = Some(PathBuf::from(need_os(&mut args, "--brief")?))
                }
                Some("--day") if day.is_none() => {
                    let raw = need(&mut args, "--day")?;
                    day = Some(
                        raw.parse::<chrono::NaiveDate>()
                            .ok()
                            .filter(|d| {
                                d.to_string() == raw
                                    && raw.as_str() >= "2007-01-01"
                                    && raw.len() == 10
                            })
                            .ok_or_else(|| usage("expected YYYY-MM-DD from 2007 onward"))?,
                    );
                }
                _ => return Err(usage("unexpected export argument")),
            }
        }
        return Ok(Mode::Export(
            aeon::store::default_root(),
            path.ok_or_else(|| usage("missing --brief"))?,
            day,
        ));
    }
    if command == "sessions" {
        let (mut agent, mut json, mut since) = (None, false, None);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--agent") if agent.is_none() => {
                    let arg = args.next();
                    let client = arg
                        .as_ref()
                        .and_then(|s| s.to_str())
                        .and_then(aeon::agents::session_client);
                    agent = Some(client.ok_or_else(|| {
                        usage("expected codex, claude, grok, deepseek, gemini-ag or gemini-cli")
                    })?);
                }
                Some("--json") if !json => json = true,
                Some("--since") if since.is_none() => {
                    since = Some(
                        args.next()
                            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s.to_str()?).ok())
                            .ok_or_else(|| usage("expected RFC3339 timestamp"))?
                            .to_utc(),
                    );
                }
                _ => return Err(usage("unexpected sessions argument")),
            }
        }
        if !json {
            return Err(usage("expected --json"));
        }
        return Ok(Mode::Sessions(
            agent.ok_or_else(|| usage("expected --agent"))?,
            since,
        ));
    }
    if command == "history" {
        if args.next().as_deref() != Some(std::ffi::OsStr::new("--json")) {
            return Err(usage("expected history --json [--days N]"));
        }
        return match (args.next(), args.next(), args.next()) {
            (None, None, None) => Ok(Mode::History(aeon::store::default_root(), 30)),
            (Some(flag), Some(n), None) if flag == "--days" => n
                .to_str()
                .and_then(|n| n.parse().ok())
                .filter(|n| (1..=30).contains(n))
                .map(|n| Mode::History(aeon::store::default_root(), n))
                .ok_or_else(|| usage("days must be 1 to 30")),
            _ => Err(usage("expected history --json [--days N]")),
        };
    }
    if command == "report" {
        let rest: Vec<OsString> = args.collect();
        return aeon::report::parse(&rest).map(Mode::Report).map_err(usage);
    }
    if command == "quota" {
        return match (args.next(), args.next()) {
            (None, None) => Ok(Mode::Quota(aeon::store::default_root(), false)),
            (Some(flag), None) if flag == "--json" => {
                Ok(Mode::Quota(aeon::store::default_root(), true))
            }
            _ => Err(usage("expected quota [--json]")),
        };
    }
    if command == "ledger" {
        let rest: Vec<OsString> = args.collect();
        if rest.first().is_some_and(|c| c == "audit" || c == "nightly") {
            return Ok(Mode::LedgerOps(rest));
        }
        if rest.first().is_some_and(|c| c == "survival") {
            let mut root = aeon::store::default_root();
            let mut repos = Vec::new();
            let mut budget = aeon::ledger::survival::DEFAULT_BUDGET_SECS;
            let mut it = rest[1..].iter();
            while let Some(flag) = it.next() {
                let value = it
                    .next()
                    .ok_or_else(|| usage("ledger survival: flag needs DIR"))?;
                match flag.to_str() {
                    Some("--root") => root = value.into(),
                    Some("--repo") => repos.push(value.into()),
                    Some("--budget") => {
                        budget = value
                            .to_str()
                            .and_then(|v| v.parse().ok())
                            .ok_or_else(|| usage("ledger survival: --budget needs SECS"))?
                    }
                    _ => {
                        return Err(usage(
                            "expected ledger survival [--root DIR] [--repo DIR]... [--budget SECS]",
                        ));
                    }
                }
            }
            return Ok(Mode::LedgerSurvival(root, repos, budget));
        }
        if rest.first().is_some_and(|c| c == "archive") {
            const ARCHIVE: &str = "expected ledger archive [--root DIR] [--older-than DAYS] [--dry-run] or ledger archive --extract LOG-PATH [--root DIR]";
            let (mut root, mut older, mut dry, mut extract) =
                (aeon::store::default_root(), 14i64, false, None);
            let mut it = rest[1..].iter();
            while let Some(flag) = it.next() {
                match flag.to_str() {
                    Some("--dry-run") if !dry => dry = true,
                    Some("--root") => root = it.next().ok_or_else(|| usage(ARCHIVE))?.into(),
                    Some("--older-than") => {
                        older = it
                            .next()
                            .and_then(|n| n.to_str())
                            .and_then(|n| n.parse().ok())
                            .filter(|n: &i64| *n >= 0)
                            .ok_or_else(|| usage("--older-than needs a number of days"))?;
                    }
                    Some("--extract") if extract.is_none() => {
                        extract = Some(
                            it.next()
                                .and_then(|p| p.to_str())
                                .ok_or_else(|| usage(ARCHIVE))?
                                .to_string(),
                        );
                    }
                    _ => return Err(usage(ARCHIVE)),
                }
            }
            return match extract {
                Some(p) if !dry => Ok(Mode::LedgerExtract(root, p)),
                Some(_) => Err(usage(ARCHIVE)),
                None => Ok(Mode::LedgerArchive(root, older, dry)),
            };
        }
        if rest.first().is_some_and(|c| c == "report") {
            let (mut root, mut as_json) = (aeon::store::default_root(), false);
            let mut it = rest[1..].iter();
            while let Some(flag) = it.next() {
                match (flag.to_str(), it.as_slice().first()) {
                    (Some("--json"), _) if !as_json => as_json = true,
                    (Some("--root"), Some(dir)) => {
                        root = dir.into();
                        it.next();
                    }
                    _ => return Err(usage("expected ledger report [--json] [--root DIR]")),
                }
            }
            return Ok(Mode::LedgerReport(root, as_json));
        }
        let mut args = rest.into_iter();
        return match (args.next(), args.next(), args.next()) {
            (Some(flag), Some(path), None) if flag == "--json" => Ok(Mode::Ledger(path.into())),
            (Some(cmd), None, None) if cmd == "build" => {
                Ok(Mode::LedgerBuild(aeon::store::default_root()))
            }
            (Some(cmd), Some(flag), Some(root)) if cmd == "build" && flag == "--root" => {
                Ok(Mode::LedgerBuild(root.into()))
            }
            (Some(cmd), Some(flag), None) if cmd == "cost" && flag == "--json" => {
                Ok(Mode::LedgerCost(aeon::store::default_root()))
            }
            (Some(cmd), Some(flag), Some(root)) if cmd == "cost" && flag == "--json" => {
                match (root.to_str(), args.next()) {
                    (Some("--root"), Some(dir)) => Ok(Mode::LedgerCost(dir.into())),
                    _ => Err(usage("expected ledger cost --json [--root DIR]")),
                }
            }
            _ => Err(usage(
                "expected ledger --json FILE, ledger build [--root DIR], ledger cost --json [--root DIR], ledger report or ledger survival",
            )),
        };
    }
    if command == "agents" {
        return Ok(Mode::Agents(args.collect()));
    }
    if command == "profile" {
        return Ok(Mode::Profile(args.collect()));
    }
    if command == "prompt" {
        return Ok(Mode::Prompt(args.collect()));
    }
    if command == "tune" {
        return Ok(Mode::Tune(args.collect()));
    }
    if command == "queue" {
        return Ok(Mode::Queue(args.collect()));
    }
    if command == "market" {
        return Ok(Mode::Market(args.collect()));
    }
    if command == "record" {
        return Ok(Mode::Record(args.collect()));
    }
    if matches!(command.to_str(), Some("runs" | "watch" | "stop" | "signal")) {
        let mut root = PathBuf::from("logs");
        let mut policy = None;
        let mut json = false;
        let mut id = None;
        let mut sig = None;
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--root") => root = args.next().ok_or_else(|| usage("missing root"))?.into(),
                Some("--policy") => {
                    policy = Some(args.next().ok_or_else(|| usage("missing policy"))?.into())
                }
                Some("--json") => json = true,
                Some(s) if !s.starts_with("--") && id.is_none() => id = Some(s.to_owned()),
                Some(s) if !s.starts_with("--") && command == "signal" && sig.is_none() => {
                    sig = Some(s.to_owned())
                }
                _ => return Err(usage("unexpected argument")),
            }
        }
        let command = match (command.to_str(), id, json) {
            (Some("runs"), None, true) => Command::Runs,
            (Some("watch"), None, true) => Command::Watch,
            (Some("stop"), Some(id), false)
                if policy.is_none() && aeon::run::supervise::valid_stop_id(&id) =>
            {
                Command::Stop(id)
            }
            // The run's control table (T1483): TERM, INT, HUP stop it; QUIT,
            // KILL, USR1, USR2, STOP, TSTP, CONT go to its object.
            (Some("signal"), Some(id), false)
                if policy.is_none() && aeon::run::supervise::valid_stop_id(&id) =>
            {
                match sig
                    .as_deref()
                    .and_then(aeon::run::supervise::control_signal)
                {
                    Some(s) => Command::Signal(id, s),
                    None => {
                        return Err(usage(
                            "expected signal RUN-ID TERM|INT|HUP|QUIT|KILL|USR1|USR2|STOP|TSTP|CONT",
                        ));
                    }
                }
            }
            _ => return Err(usage("expected --json or stop ID")),
        };
        return Ok(Mode::Supervise {
            command,
            root,
            policy,
        });
    }
    if command != "run" {
        return Err(usage("unknown command"));
    }
    let mut flags = aeon::protocol::dispatch::Flags::default();
    let mut a2a = None;
    let mut summary = None;
    while let Some(arg) = args.next() {
        if &arg == "--" {
            flags.program = Some(
                args.next()
                    .ok_or_else(|| usage("missing command after --"))?,
            );
            flags.args = args.by_ref().collect();
            break;
        }
        let flag = arg.to_string_lossy();
        match flag.as_ref() {
            "--agent" => flags.agent = Some(need(&mut args, "--agent")?),
            "--task" => flags.task = Some(need(&mut args, "--task")?),
            "--run-id" => flags.run_id = Some(need(&mut args, "--run-id")?),
            "--log" => flags.log = Some(PathBuf::from(need_os(&mut args, "--log")?)),
            "--prompt" => flags.prompt = Some(PathBuf::from(need_os(&mut args, "--prompt")?)),
            "--accept" => flags.accept = Some(need(&mut args, "--accept")?),
            "--summary" => summary = Some(PathBuf::from(need_os(&mut args, "--summary")?)),
            "--a2a" => a2a = Some(PathBuf::from(need_os(&mut args, "--a2a")?)),
            "--role" => flags.role = Some(need(&mut args, "--role")?),
            "--size" => flags.size = Some(need(&mut args, "--size")?),
            "--timeout" => {
                let text = need(&mut args, "--timeout")?;
                let secs: u64 = text
                    .parse()
                    .map_err(|_| usage("--timeout needs a number of seconds"))?;
                flags.timeout = Some(Duration::from_secs(secs));
            }
            "--error-pattern" => flags
                .error_patterns
                .push(need(&mut args, "--error-pattern")?),
            other => return Err(usage(format!("unknown argument {other}"))),
        }
    }
    if let Some(dir) = summary {
        if flags.agent.is_some()
            || flags.task.is_some()
            || flags.run_id.is_some()
            || flags.log.is_some()
            || flags.prompt.is_some()
            || flags.accept.is_some()
            || flags.role.is_some()
            || flags.size.is_some()
            || flags.timeout.is_some()
            || flags.program.is_some()
            || a2a.is_some()
        {
            return Err(usage("--summary only accepts --error-pattern"));
        }
        return Ok(Mode::Summary {
            dir,
            patterns: flags.error_patterns,
        });
    }
    let task = match a2a {
        Some(path) => {
            if flags.task.is_some() {
                return Err(usage("--a2a gives the task; leave out --task"));
            }
            let text = if path.as_os_str() == "-" {
                io::read_to_string(io::stdin()).map_err(CliError::Run)?
            } else {
                std::fs::read_to_string(&path).map_err(CliError::Run)?
            };
            aeon::protocol::a2a::Task::parse(&text).map_err(usage)?
        }
        None => {
            // The old flags all stay required without a task file.
            if flags.task.is_none() {
                return Err(usage("missing --task"));
            }
            if flags.agent.is_none() {
                return Err(usage("missing --agent"));
            }
            if flags.run_id.is_none() {
                return Err(usage("missing --run-id"));
            }
            if flags.log.is_none() {
                return Err(usage("missing --log"));
            }
            if flags.program.is_none() {
                return Err(usage("missing -- before the command"));
            }
            aeon::protocol::dispatch::task_from_flags(&flags).map_err(usage)?
        }
    };
    let request = aeon::protocol::dispatch::request(&task, flags).map_err(usage)?;
    Ok(Mode::Run(Box::new((task, request))))
}

/// `aeon event NAME --task ID [--subject S] [--repo R] [--outcome O]
/// [--reason R] [--agent A] [--model M] [--effort E] [--run-id ID]
/// [--commit SHA] [--added N] [--removed N] [--test-lines N] [--code-lines N]
/// [--cost USD]`.
fn parse_event(mut args: impl Iterator<Item = OsString>) -> Result<Mode, CliError> {
    use aeon::protocol::dispatch::EventRequest;
    let kind = args
        .next()
        .and_then(|a| a.into_string().ok())
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| usage("expected event NAME --task ID"))?;
    let mut req = EventRequest {
        kind,
        ..EventRequest::default()
    };
    let mut task = None;
    while let Some(arg) = args.next() {
        let flag = arg.to_string_lossy().into_owned();
        let value = Some(need(&mut args, &flag)?);
        match flag.as_str() {
            "--task" => task = value,
            "--subject" => req.detail.subject = value,
            "--repo" => req.detail.repo = value,
            "--outcome" => req.detail.outcome = value,
            "--reason" => req.detail.reason = value,
            "--agent" => req.agent = value,
            "--model" => req.model = value,
            "--effort" => req.effort = value,
            "--run-id" => req.run = value,
            "--commit" => req.change("commit", value.into()),
            "--cost" => {
                let usd = value.and_then(|v| v.parse().ok());
                let usd = usd.ok_or_else(|| usage("--cost needs dollars"))?;
                req.cost(usd).map_err(usage)?;
            }
            "--added" | "--removed" | "--test-lines" | "--code-lines" => {
                let lines = value.and_then(|v| v.parse::<u32>().ok());
                let lines =
                    lines.ok_or_else(|| usage(format!("{flag} needs a number of lines")))?;
                req.change(&flag[2..].replace('-', "_"), lines.into());
            }
            other => return Err(usage(format!("unknown argument {other}"))),
        }
    }
    req.task = task.ok_or_else(|| usage("missing --task"))?;
    let kind = aeon::protocol::cdevents::by_name(&req.kind)
        .ok_or_else(|| usage(format!("unknown event {}", req.kind)))?;
    aeon::protocol::cdevents::check(kind, &req.detail).map_err(usage)?;
    Ok(Mode::Event(Box::new(req)))
}

/// `aeon dispatch --agent A --task ID::PROJECT --brief PATH --base REF [--dry-run]`.
fn parse_send(mut args: impl Iterator<Item = OsString>) -> Result<Mode, CliError> {
    let (mut agent, mut task, mut brief, mut base, mut dry) = (None, None, None, None, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--agent") if agent.is_none() => agent = Some(need(&mut args, "--agent")?),
            Some("--task") if task.is_none() => task = Some(need(&mut args, "--task")?),
            Some("--brief") if brief.is_none() => brief = Some(need(&mut args, "--brief")?),
            Some("--base") if base.is_none() => base = Some(need(&mut args, "--base")?),
            Some("--dry-run") if !dry => dry = true,
            _ => return Err(usage("unexpected dispatch argument")),
        }
    }
    let req = aeon::protocol::dispatch::SendRequest::new(
        &agent.ok_or_else(|| usage("missing --agent"))?,
        &task.ok_or_else(|| usage("missing --task"))?,
        &brief.ok_or_else(|| usage("missing --brief"))?,
        &base.ok_or_else(|| usage("missing --base"))?,
    )
    .map_err(usage)?;
    Ok(Mode::Send(req, dry))
}

fn need(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<String, CliError> {
    let value = need_os(args, flag)?;
    let text = value.to_string_lossy();
    if text.starts_with("--") {
        return Err(usage(format!("{flag} needs a value")));
    }
    Ok(text.into_owned())
}

fn need_os(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString, CliError> {
    args.next()
        .filter(|value| value != "--")
        .ok_or_else(|| usage(format!("{flag} needs a value")))
}

/// `aeon ledger report [--json]` = `aeon report ledger text|json`.
fn ledger_alias(root: PathBuf, as_json: bool) -> aeon::report::Invocation {
    use aeon::report::{Format, Invocation};
    let format = if as_json { Format::Json } else { Format::Text };
    Invocation::Show {
        name: "ledger".into(),
        format,
        root,
        day: None,
    }
}

fn dispatch_report(inv: aeon::report::Invocation) -> Result<i32, CliError> {
    let out = aeon::report::execute(&inv).map_err(|e| CliError::Run(io::Error::other(e)))?;
    print!("{out}");
    Ok(0)
}

fn usage(message: impl Into<String>) -> CliError {
    CliError::Usage(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<OsString> {
        parts.iter().map(OsString::from).collect()
    }

    #[test]
    fn version_takes_no_arguments() {
        assert!(matches!(
            parse(args(&["aeon", "--version"])),
            Ok(Mode::Version)
        ));
        assert!(parse(args(&["aeon", "--version", "extra"])).is_err());
        assert!(USAGE.contains("aeon --version"));
    }

    #[test]
    fn installed_takes_only_json() {
        for (words, json) in [
            (["aeon", "--installed"].as_slice(), false),
            (&["aeon", "--installed", "--json"], true),
        ] {
            assert!(matches!(parse(args(words)), Ok(Mode::Installed(j)) if j == json));
        }
        assert!(parse(args(&["aeon", "--installed", "extra"])).is_err());
        assert!(parse(args(&["aeon", "--installed", "--json", "x"])).is_err());
        assert!(USAGE.contains("aeon --installed [--json]"));
    }

    #[test]
    fn release_commands_parse() {
        let mut lines = include_str!("../README.md").lines();
        assert!(lines.any(|line| line == "## Release"));
        let mut missing: std::collections::BTreeSet<_> =
            completions::commands().iter().map(|c| c.name).collect();
        let known = missing.clone();
        let mut listed = std::collections::BTreeSet::new();
        for line in lines.take_while(|line| !line.starts_with("## ")) {
            let Some(entry) = line.strip_prefix("- ") else {
                continue;
            };
            let (command, description) = entry.strip_prefix('`').unwrap().split_once("` ").unwrap();
            assert!(!description.is_empty());
            let mut words = command.split_whitespace();
            assert_eq!(words.next(), Some("aeon"));
            let name = words.next().unwrap();
            assert!(known.contains(name), "unknown command: {name}");
            assert!(listed.insert(command), "duplicate command: {command}");
            missing.remove(name);
            let words = command.split_whitespace().map(OsString::from);
            if command.starts_with("aeon report agent ") {
                // The parser looks the agent up in the records: an empty root
                // proves the words are right on every machine.
                let words = words.chain(["--root".into(), "no-such-root".into()]);
                assert!(
                    matches!(parse(words), Err(CliError::Usage(e)) if e.starts_with("no agent NAME in ")),
                    "{command}"
                );
                continue;
            }
            parse(words).unwrap_or_else(|err| panic!("{command}: {err:?}"));
        }
        assert!(missing.is_empty(), "missing release commands: {missing:?}");
    }

    /// The `record` subcommands and flags that run are exactly those the
    /// command table (parser, completions) and the help hold.
    #[test]
    fn record_table_matches_the_implementation() {
        let sorted = |words: Vec<&'static str>| {
            let mut words = words;
            words.sort_unstable();
            words
        };
        let mut implemented: Vec<_> = aeon::store::record::KINDS
            .iter()
            .map(|k| (k.name, sorted([k.flags, &["--root"]].concat())))
            .collect();
        implemented.sort();
        let mut table: Vec<_> = completions::commands()
            .iter()
            .filter(|c| c.name == "record")
            .map(|c| (c.action, sorted(c.flags().collect())))
            .collect();
        table.sort();
        assert_eq!(table, implemented, "command table");
        let mut help: Vec<_> = USAGE
            .lines()
            .filter_map(|l| l.strip_prefix("aeon record "))
            .map(|l| {
                let mut words = l.split([' ', '[', ']']).filter(|w| !w.is_empty());
                let name = words.next().unwrap();
                (
                    name,
                    sorted(words.filter(|w| w.starts_with("--")).collect()),
                )
            })
            .collect();
        help.sort();
        assert_eq!(help, implemented, "help");
    }

    #[test]
    fn record_instance_runs_from_the_command_line() {
        let root = env::temp_dir().join(format!("aeon-T1605-instance-{}", process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut words = args(&[
            "aeon",
            "record",
            "instance",
            "--agent",
            "GLM-OR",
            "--client",
            "aider",
            "--host",
            "openrouter",
            "--model",
            "z-ai/glm",
            "--effort",
            "high",
            "--first-seen",
            "2026-12-01T00:00:00Z",
            "--last-seen",
            "2026-12-02T00:00:00Z",
            "--runs",
            "3",
            "--root",
        ]);
        words.push(root.clone().into());
        assert_eq!(dispatch(words).unwrap(), 0);
        let store = aeon::instances::Store::open(&root).unwrap();
        let agents = store.agents().unwrap();
        assert_eq!(agents.len(), 1);
        let a = &agents[0];
        assert_eq!(
            [&a.name, &a.client, &a.host, &a.first_seen, &a.last_seen],
            [
                "GLM-OR",
                "aider",
                "openrouter",
                "2026-12-01T00:00:00Z",
                "2026-12-02T00:00:00Z"
            ]
        );
        assert_eq!(
            store.pairs("GLM-OR").unwrap(),
            [("z-ai/glm".into(), "high".into(), 3)]
        );
        assert!(store.live().unwrap().is_empty());
        drop(store);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn completions_only_accepts_zsh() {
        assert!(matches!(
            parse(args(&["aeon", "completions", "zsh"])),
            Ok(Mode::Completions)
        ));
        for tail in ["", "bash", "zsh extra"] {
            let words = format!("aeon completions {tail}");
            assert!(parse(words.split_whitespace().map(OsString::from)).is_err());
        }
        assert!(USAGE.contains("aeon completions zsh"));
    }

    #[test]
    fn deep_requires_one_known_action() {
        use aeon::run::deep::Command::*;
        for (action, expected) in [("start", Start), ("status", Status), ("stop", Stop)] {
            assert!(
                matches!(parse(args(&["aeon","deep",action])),Ok(Mode::Deep(c)) if c == expected)
            );
        }
        assert!(parse(args(&["aeon", "deep"])).is_err());
        assert!(parse(args(&["aeon", "deep", "restart"])).is_err());
        assert!(parse(args(&["aeon", "deep", "start", "extra"])).is_err());
    }

    #[test]
    fn version_comes_from_the_manifest() {
        let manifest = include_str!("../Cargo.toml")
            .lines()
            .find_map(|l| l.strip_prefix("version = \""))
            .and_then(|l| l.strip_suffix('"'))
            .unwrap();
        assert_eq!(version(), format!("aeon {}", manifest.replacen('-', "", 1)));
        // The help lists the switch that prints it.
        assert!(USAGE.lines().any(|line| line == "aeon --version"));
    }

    #[test]
    fn help_names_the_monitor_and_binary() {
        assert_eq!(env!("CARGO_PKG_NAME"), "aeon");
        assert!(matches!(parse(args(&["aeon", "--help"])), Ok(Mode::Help)));
        assert!(USAGE.starts_with("Aeon\n\naeon [top]"));
        assert!(USAGE.lines().skip(2).all(|line| line.starts_with("aeon ")));
    }

    #[test]
    fn top_args() {
        assert!(matches!(parse(args(&["aeon"])), Ok(Mode::Top)));
        assert!(matches!(parse(args(&["aeon", "top"])), Ok(Mode::Top)));
        assert!(parse(args(&["aeon", "top", "extra"])).is_err());
    }

    #[test]
    fn export_args() {
        assert!(matches!(
            parse(args(&[
                "aeon",
                "export",
                "--brief",
                "report",
                "--day",
                "2026-12-16"
            ])),
            Ok(Mode::Export(_, _, Some(_)))
        ));
        for bad in ["2026-02-30", "2026-1-1", "no"] {
            assert!(parse(args(&["aeon", "export", "--brief", "report", "--day", bad])).is_err());
        }
        assert!(parse(args(&["aeon", "export"])).is_err());
    }

    #[test]
    fn parses_a_run_and_keeps_the_command_intact() {
        let mode = parse(args(&[
            "aeon",
            "run",
            "--agent",
            "Grok",
            "--task",
            "T259::Zeta",
            "--run-id",
            "abc",
            "--log",
            "logs",
            "--prompt",
            "my brief.md",
            "--accept",
            "cargo test && cargo fmt --check",
            "--timeout",
            "5",
            "--role",
            "review",
            "--size",
            "small",
            "--error-pattern",
            "ZZZ",
            "--",
            "cmd",
            "--flag",
            "x",
        ]))
        .unwrap();
        let Mode::Run(dispatch) = mode else {
            panic!("summary");
        };
        let (task, request) = *dispatch;
        // The old flags become an A2A task.
        assert_eq!(task.id, "T259");
        assert_eq!(task.meta("liminal.agent"), Some("Grok"));
        assert_eq!(task.meta("liminal.role"), Some("review"));
        assert_eq!(task.meta("liminal.run"), Some("abc"));
        assert_eq!(request.agent, "Grok");
        assert_eq!(
            (request.limits.role, request.limits.size),
            ("review", "small")
        );
        assert_eq!(request.task, "T259");
        assert_eq!(request.run_id, "abc");
        assert_eq!(request.prompt, Some(PathBuf::from("my brief.md")));
        assert_eq!(
            request.accept.as_deref(),
            Some("cargo test && cargo fmt --check")
        );
        assert_eq!(request.timeout, Some(Duration::from_secs(5)));
        assert_eq!(request.program, "cmd");
        assert_eq!(
            request.args,
            vec![OsString::from("--flag"), OsString::from("x")]
        );
        assert_eq!(request.error_patterns, vec!["ZZZ".to_string()]);
    }

    #[test]
    fn a_wrong_log_level_is_a_usage_error_only_where_a_pass_runs() {
        let args = || vec![OsString::from("run"), "--log".into(), "loud".into()];
        for variable in [None, Some(OsString::from("info"))] {
            let wrong = logged(args(), true, variable);
            assert!(matches!(wrong, Err(CliError::Usage(m)) if m.contains("off|error|warn")));
        }
        assert_eq!(logged(args(), false, Some("loud".into())).unwrap(), args());
        let right = vec![OsString::from("run"), "--log".into(), "off".into()];
        assert_eq!(logged(right, true, None).unwrap(), ["run"]);
    }

    #[test]
    fn run_accepts_an_a2a_task_file() {
        let path = std::env::temp_dir().join(format!("aeon-task-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"{"id":"T1347q::Zeta","contextId":"O14","metadata":{"liminal.agent":"Codex","liminal.role":"review","liminal.size":"small","liminal.model":"gpt-6","liminal.effort":"high","liminal.run":"r7","liminal.command":["codex","exec","-"]}}"#,
        )
        .unwrap();
        let file = path.to_str().unwrap();
        let mode = parse(args(&["aeon", "run", "--a2a", file]));
        let wrong = parse(args(&["aeon", "run", "--a2a", file, "--task", "T2::Zeta"]));
        let flag_command = parse(args(&["aeon", "run", "--a2a", file, "--", "x"]));
        std::fs::remove_file(&path).unwrap();
        let Ok(Mode::Run(dispatch)) = mode else {
            panic!("expected a run")
        };
        let (task, req) = *dispatch;
        assert_eq!(task.context_id.as_deref(), Some("O14"));
        assert_eq!((req.task.as_str(), req.run_id.as_str()), ("T1347q", "r7"));
        assert_eq!(req.agent, "Codex");
        assert_eq!((req.limits.role, req.limits.size), ("review", "small"));
        assert_eq!(req.program, "codex");
        assert_eq!(req.args, vec![OsString::from("exec"), OsString::from("-")]);
        assert_eq!(req.log_dir, PathBuf::from("logs").join("r7"));
        assert!(wrong.is_err());
        let Ok(Mode::Run(dispatch)) = flag_command else {
            panic!("expected a run")
        };
        assert_eq!(dispatch.1.program, "x");
        assert!(dispatch.1.args.is_empty());
    }

    #[test]
    fn run_refuses_a_task_without_its_project() {
        let base = ["aeon", "run", "--agent", "A", "--run-id", "r", "--log", "l"];
        let with = |task: &str| {
            let mut words = base.to_vec();
            words.extend(["--task", task, "--", "x"]);
            parse(args(&words))
        };
        let Err(CliError::Usage(why)) = with("T1") else {
            panic!("a task without a project must be refused")
        };
        assert!(why.contains("TASK::PROJECT"), "{why}");
        assert!(with("T1::Atlantis").is_err());
        assert!(matches!(with("T1::Platform"), Ok(Mode::Run(_))));
    }

    #[test]
    fn event_card_protocols_parse() {
        let Ok(Mode::Event(req)) = parse(args(&[
            "aeon",
            "event",
            "change.abandoned",
            "--task",
            "T9",
            "--reason",
            "superseded",
        ])) else {
            panic!("expected an event")
        };
        assert_eq!(
            (req.kind.as_str(), req.task.as_str()),
            ("change.abandoned", "T9")
        );
        assert!(parse(args(&["aeon", "event", "change.abandoned", "--task", "T9"])).is_err());
        // The one call when a task lands (README).
        let landed = |extra: &[&str]| {
            let mut v = vec!["aeon", "event", "change.merged", "--task", "T9::Zeta"];
            v.extend(["--run-id", "r9"]);
            v.extend_from_slice(extra);
            parse(args(&v))
        };
        let Ok(Mode::Event(req)) = landed(&[
            "--commit",
            "c9",
            "--added",
            "1",
            "--removed",
            "2",
            "--test-lines",
            "3",
            "--code-lines",
            "4",
            "--cost",
            "0.5",
        ]) else {
            panic!("a landing")
        };
        assert_eq!(req.run.as_deref(), Some("r9"));
        assert_eq!(req.cost_usd, Some(0.5));
        assert_eq!(
            req.detail.change,
            Some(serde_json::json!({"commit": "c9", "added": 1, "removed": 2,
                "test_lines": 3, "code_lines": 4}))
        );
        for bad in [["--added", "-1"], ["--cost", "x"], ["--cost", "-1"]] {
            assert!(landed(&bad).is_err(), "{bad:?}");
        }
        assert!(parse(args(&["aeon", "event", "change.deleted", "--task", "T9"])).is_err());
        assert!(
            parse(args(&[
                "aeon",
                "event",
                "testcaserun.finished",
                "--task",
                "T9"
            ]))
            .is_err()
        );
        assert!(matches!(parse(args(&["aeon", "card"])), Ok(Mode::Card)));
        assert!(matches!(
            parse(args(&["aeon", "protocols"])),
            Ok(Mode::Protocols)
        ));
        assert!(parse(args(&["aeon", "card", "x"])).is_err());
        let send = |extra: &[&str]| {
            let mut v = vec!["aeon", "dispatch", "--agent", "codex", "--task", "T1::Zeta"];
            v.extend_from_slice(extra);
            parse(args(&v))
        };
        let Ok(Mode::Send(req, true)) =
            send(&["--brief", "b/T1.md", "--base", "main", "--dry-run"])
        else {
            panic!("dispatch --dry-run");
        };
        assert_eq!((req.brief.as_str(), req.base.as_str()), ("b/T1.md", "main"));
        assert!(matches!(
            send(&["--brief", "b.md", "--base", "main"]),
            Ok(Mode::Send(_, false))
        ));
        assert!(send(&["--brief", "/b.md", "--base", "main"]).is_err());
        assert!(send(&["--brief", "b.md"]).is_err());
        assert!(
            parse(args(&[
                "aeon", "dispatch", "--agent", "x", "--task", "T1::Z", "--brief", "b", "--base",
                "m"
            ]))
            .is_err()
        );
    }

    #[test]
    fn summary_rejects_run_artifacts() {
        for flag in ["--prompt", "--accept"] {
            assert!(parse(args(&["aeon", "run", "--summary", "logs", flag, "x"])).is_err());
        }
    }

    #[test]
    fn history_requires_json_and_bounded_days() {
        assert!(matches!(
            parse(args(&["aeon", "history", "--json", "--days", "7"])),
            Ok(Mode::History(_, 7))
        ));
        assert!(parse(args(&["aeon", "history", "--json", "--days", "0"])).is_err());
        assert!(parse(args(&["aeon", "history"])).is_err());
    }

    #[test]
    fn sessions_requires_known_agent_json_and_valid_cutoff() {
        assert!(matches!(
            parse(args(&[
                "aeon",
                "sessions",
                "--agent",
                "claude",
                "--json",
                "--since",
                "2026-01-01T00:00:00Z"
            ])),
            Ok(Mode::Sessions(agent, Some(_))) if agent.name() == "Claude"
        ));
        assert!(matches!(
            parse(args(&[
                "aeon",
                "sessions",
                "--agent",
                "grok",
                "--json",
                "--since",
                "2026-01-01T00:00:00Z"
            ])),
            Ok(Mode::Sessions(agent, Some(_))) if agent.name() == "Grok"
        ));
        assert!(matches!(
            parse(args(&[
                "aeon", "sessions", "--agent", "deepseek", "--json"
            ])),
            Ok(Mode::Sessions(agent, None)) if agent.name() == "DeepSeek-OR"
        ));
        assert!(matches!(
            parse(args(&[
                "aeon",
                "sessions",
                "--agent",
                "gemini-ag",
                "--json",
                "--since",
                "2026-01-01T00:00:00Z"
            ])),
            Ok(Mode::Sessions(agent, Some(_))) if agent.name() == "Gemini-AG"
        ));
        assert!(matches!(
            parse(args(&[
                "aeon",
                "sessions",
                "--agent",
                "gemini-cli",
                "--json"
            ])),
            Ok(Mode::Sessions(agent, None)) if agent.name() == "Gemini-CLI"
        ));
        let mut argv = args(&["aeon", "sessions", "--agent", "codex", "--json"]);
        assert!(matches!(
            parse(argv.clone()),
            Ok(Mode::Sessions(agent, None)) if agent.name() == "Codex"
        ));
        argv.extend(args(&["--since", "2026-01-01T01:00:00+01:00"]));
        assert!(
            matches!(parse(argv.clone()),Ok(Mode::Sessions(agent,Some(t))) if agent.name() == "Codex" && t.timestamp()==1767225600)
        );
        argv.pop();
        argv.push("invalid".into());
        assert!(parse(argv).is_err());
        assert!(parse(args(&["aeon", "sessions", "--agent", "codex"])).is_err());
        assert!(parse(args(&["aeon", "sessions", "--agent", "other", "--json"])).is_err());
    }

    #[test]
    fn stop_requires_one_valid_run_id() {
        assert!(matches!(
            parse(args(&["aeon", "stop", "r1", "--root", "other"])),
            Ok(Mode::Supervise { command: aeon::run::supervise::Command::Stop(id), root, .. })
                if id == "r1" && root == std::path::Path::new("other")
        ));
        for id in ["", "bad\nid", &"x".repeat(257)] {
            assert!(parse(args(&["aeon", "stop", id])).is_err());
        }
        assert!(parse(args(&["aeon", "stop"])).is_err());
        assert!(parse(args(&["aeon", "stop", "a", "b"])).is_err());
    }

    #[test]
    fn signal_reaches_the_control_table() {
        // D6: every signal with a control is accepted, the rest refused.
        for sig in [
            "TERM", "SIGINT", "HUP", "QUIT", "KILL", "USR1", "USR2", "STOP", "TSTP", "CONT",
        ] {
            let want = aeon::signals::by_name(sig).unwrap();
            assert!(
                matches!(
                    parse(args(&["aeon", "signal", "r1", sig])),
                    Ok(Mode::Supervise { command: aeon::run::supervise::Command::Signal(id, s), .. })
                        if id == "r1" && s == want
                ),
                "{sig}"
            );
        }
        for sig in ["CHLD", "PIPE", "TTIN", "WINCH", "NOPE"] {
            assert!(
                parse(args(&["aeon", "signal", "r1", sig])).is_err(),
                "{sig}"
            );
        }
        assert!(parse(args(&["aeon", "signal", "r1"])).is_err());
        assert!(parse(args(&["aeon", "signal"])).is_err());
    }

    #[test]
    fn quota_args() {
        assert!(matches!(
            parse(args(&["aeon", "quota"])),
            Ok(Mode::Quota(_, false))
        ));
        assert!(matches!(
            parse(args(&["aeon", "quota", "--json"])),
            Ok(Mode::Quota(_, true))
        ));
        assert!(parse(args(&["aeon", "quota", "--json", "extra"])).is_err());
    }

    #[test]
    fn ledger_requires_one_file_and_json() {
        assert!(
            matches!(parse(args(&["aeon", "ledger", "--json", "week.jsonl"])),
            Ok(Mode::Ledger(path)) if path == std::path::Path::new("week.jsonl"))
        );
        assert!(parse(args(&["aeon", "ledger", "week.jsonl"])).is_err());
        assert!(parse(args(&["aeon", "ledger", "--json"])).is_err());
    }

    #[test]
    fn routes_market_commands() {
        let Mode::Market(values) = parse(args(&["aeon", "market", "show", "--json"])).unwrap()
        else {
            panic!("expected market")
        };
        assert_eq!(values, args(&["show", "--json"]));
    }

    #[test]
    fn rejects_a_run_without_a_command() {
        let err = parse(args(&["aeon", "run", "--agent", "Grok"])).unwrap_err();
        assert!(matches!(err, CliError::Usage(_)));
    }

    #[test]
    fn report_args_and_ledger_alias() {
        use aeon::report::{Format, Invocation};
        let Mode::Report(Invocation::Show {
            name,
            format,
            root,
            day,
        }) = parse(args(&["aeon", "report", "ledger", "json", "--root", "R"])).unwrap()
        else {
            panic!("report")
        };
        assert_eq!(
            (name.as_str(), format, root.clone(), day),
            ("ledger", Format::Json, PathBuf::from("R"), None)
        );
        assert!(matches!(
            parse(args(&["aeon", "ledger", "report", "--json", "--root", "R"])),
            Ok(Mode::LedgerReport(r, true)) if r == root
        ));
        assert!(matches!(
            parse(args(&["aeon", "report", "list"])),
            Ok(Mode::Report(Invocation::List))
        ));
        assert!(parse(args(&["aeon", "report"])).is_err());
        // the alias runs the same invocation as `report ledger json|text`
        for (alias, word) in [
            (
                &["aeon", "ledger", "report", "--root", "R", "--json"][..],
                "json",
            ),
            (&["aeon", "ledger", "report", "--root", "R"][..], "text"),
        ] {
            let Ok(Mode::LedgerReport(r, j)) = parse(args(alias)) else {
                panic!("alias")
            };
            let Ok(Mode::Report(inv)) =
                parse(args(&["aeon", "report", "ledger", word, "--root", "R"]))
            else {
                panic!("report")
            };
            assert_eq!(ledger_alias(r, j), inv);
        }
        assert!(USAGE.contains("aeon report NAME"));
        assert!(USAGE.contains("report agent --agent NAME"));
    }

    /// Commands without a `--root` flag read the state dir as the others do,
    /// never the folder they were started in (T1606).
    #[test]
    fn quota_history_and_export_read_the_state_dir() {
        let state = aeon::store::default_root();
        for line in [
            &["aeon", "quota"][..],
            &["aeon", "quota", "--json"],
            &["aeon", "history", "--json"],
            &["aeon", "history", "--json", "--days", "7"],
            &["aeon", "export", "--brief", "out.json"],
        ] {
            let root = match parse(args(line)).unwrap() {
                Mode::Quota(root, _) | Mode::History(root, _) | Mode::Export(root, _, _) => root,
                other => panic!("{other:?}"),
            };
            assert_eq!(root, state, "{line:?}");
        }
    }
}
