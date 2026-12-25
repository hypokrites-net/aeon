// SPDX-License-Identifier: BSD-3-Clause
//! The command line: from its words to a [`Mode`], and from that to what is
//! printed and the exit code. 1 is a failure, 2 a wrong command line.

mod ledger;
mod run;
#[cfg(test)]
mod tests;
mod words;

use crate::completions::{self, USAGE};
use aeon::report::{Invocation, Of};
use aeon::{WRONG_WORDS, WrongWords, print};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;
use words::Words;

/// What `aeon --help` says below the commands.
const NOTES: &str = "\
`aeon COMMAND --help` shows the lines of one command.
A task is ID::PROJECT, such as T12::Website; any project name will do.

Folders:
  .aeonrc           in your home: the settings of your account. aeon setup asks for them.
                    What a command line says goes before a variable, a variable before the file.
  AEON_HISTORY_DIR  the state dir, all that Aeon records: runs, readings, decisions.
                    Default: .aeon in %LOCALAPPDATA% on Windows, in your home elsewhere.
  AEON_HOME         the agent registry (agents.json) alone; it does not move the state dir.
                    Default: aeon in the platform's config folder.
Set both to keep a trial apart from your own data.";

/// What a command prints, what it says beside that, and its exit code.
type Told = (String, Option<String>, i32);

#[derive(Debug)]
pub enum CliError {
    Usage(String),
    Run(io::Error),
}

impl From<io::Error> for CliError {
    fn from(e: io::Error) -> Self {
        match e.get_ref().is_some_and(|e| e.is::<WrongWords>()) {
            true => usage(e.to_string()),
            false => Self::Run(e),
        }
    }
}

impl From<String> for CliError {
    fn from(why: String) -> Self {
        match why == WRONG_WORDS {
            true => usage(why),
            false => Self::Run(io::Error::other(why)),
        }
    }
}

fn usage(message: impl Into<String>) -> CliError {
    CliError::Usage(message.into())
}

fn wrong() -> CliError {
    usage(WRONG_WORDS)
}

fn said(text: impl Into<String>) -> Told {
    (text.into(), None, 0)
}

fn line(text: impl std::fmt::Display) -> Told {
    said(format!("{text}\n"))
}

/// Carry out a command line; the exit code.
pub fn run(args: Vec<OsString>) -> i32 {
    let (mut args, flagged) = flag_of(args);
    if behind(&mut args) {
        aeon::run::background::enter();
    }
    let named: Vec<_> = args.iter().take(2).filter_map(|a| a.to_str()).collect();
    let (name, action) = match named[..] {
        [name, action] => (name, action),
        [name] => (name, ""),
        _ => ("", ""),
    };
    let settings = aeon::settings::here();
    if !mends(name)
        && let Some(why) = settings.stops()
    {
        tell(Some(why));
        return 1;
    }
    if !tells_only(name) {
        tell(settings.differs(|name| std::env::var_os(name)));
    }
    let done = with_rights(name, flagged, aeon::rights::held())
        .map(|allowed| {
            if allowed {
                aeon::rights::allow();
            }
        })
        .and_then(|()| parse(&args))
        .and_then(|mode| run::listed(mode, &aeon::store::default_root()))
        .and_then(Mode::carry_out);
    let (text, beside, code) = done.unwrap_or_else(|e| failed(name, action, e));
    match print(&mut io::stdout().lock(), &text) {
        Ok(_) => {
            tell(beside);
            code
        }
        Err(e) => {
            tell(Some(format!("stdout: {e}")));
            1
        }
    }
}

/// The commands that start another program, or do what another process
/// asks of them.
const STARTS: [&str; 10] = [
    "run",
    "bench",
    "tune",
    "prompt",
    "setup",
    "--setup",
    "mcp",
    "apply",
    "hibernate",
    "wake",
];

/// The command line without `--with-rights`, and whether it had it among
/// Aeon's own words: what follows `--` belongs to the program to start.
fn flag_of(mut args: Vec<OsString>) -> (Vec<OsString>, bool) {
    let own = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let at = args[..own].iter().position(|a| a == aeon::rights::FLAG);
    if let Some(at) = at {
        args.remove(at);
    }
    (args, at.is_some())
}

/// Whether this is the process of a run without a window; the command line is
/// then that of any other run.
fn behind(args: &mut Vec<OsString>) -> bool {
    let word = aeon::run::background::WORD;
    let is = args.first().is_some_and(|a| a == "run") && args.get(1).is_some_and(|a| a == word);
    if is {
        args.remove(1);
    }
    is
}

/// Whether this command may start programs with the rights of the system:
/// only when its own command line said so. Without that word such a command
/// refuses when Aeon has them; no setting and no variable takes its place.
fn with_rights(name: &str, flagged: bool, held: bool) -> Result<bool, CliError> {
    let flag = aeon::rights::FLAG;
    let starts = STARTS.contains(&name);
    match (starts, flagged) {
        (false, true) => Err(usage(format!(
            "{flag} goes only with a command that starts a program: {}",
            STARTS.join(", ")
        ))),
        (true, false) if held => Err(CliError::Run(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Aeon has administrator rights, and `aeon {name}` would start a program with them. Start it without the rights, or say {flag} on this command"
            ),
        ))),
        _ => Ok(flagged),
    }
}

/// Whether a command only prints what the program itself knows.
fn tells_only(name: &str) -> bool {
    let all = [
        "help",
        "--help",
        "-h",
        "--version",
        "completions",
        "card",
        "protocols",
    ];
    all.contains(&name)
}

/// Whether a command goes on when the settings can't be understood: those that
/// say what is wrong or mend it, and the screen, which shows it.
fn mends(name: &str) -> bool {
    ["", "top", "config", "setup", "--setup"].contains(&name) || tells_only(name)
}

/// What is said of a command that was not carried out.
fn failed(name: &str, action: &str, e: CliError) -> Told {
    let why = match e {
        CliError::Usage(why) => why,
        CliError::Run(e) => return (String::new(), Some(e.to_string()), 1),
    };
    let help = help_for(name, action).unwrap_or_else(|| MORE.into());
    (String::new(), Some(format!("{why}\n\n{help}")), 2)
}

fn tell(line: Option<String>) {
    if let Some(line) = line {
        let _ = writeln!(io::stderr(), "Aeon: {line}");
    }
}

/// End the program, with a last word on the ledger's chain.
pub fn leave(code: i32) -> ! {
    tell(aeon::chain::said());
    aeon::chain::leave();
    aeon::machine::leave();
    std::process::exit(code);
}

/// Whether a command leaves something in the temp folder when it is killed,
/// as the live view does; the others end too soon to clean up beside their work.
pub fn sweeps(command: Option<&OsString>) -> bool {
    let all = ["top", "serve", "run", "bench", "tune"];
    command.is_none_or(|c| all.iter().any(|name| c == name))
}

/// What `aeon --version` prints: the name and the version from Cargo.toml.
fn version() -> String {
    format!("aeon {}", env!("AEON_VERSION"))
}

const MORE: &str = "`aeon --help` lists every command.";

/// The lines of the help on a command, those with `action` when there are
/// such; then where the rest is. None: there is no such command.
fn help_for(command: &str, action: &str) -> Option<String> {
    let is = |line: &&str, at: usize, name: &str| {
        let word = line.split_whitespace().nth(at).unwrap_or_default();
        word.split('|')
            .any(|w| w.trim_matches(['[', ']']) == name && !name.is_empty())
    };
    let mut lines: Vec<_> = USAGE.lines().filter(|l| is(l, 1, command)).collect();
    if lines.iter().any(|l| is(l, 2, action)) {
        lines.retain(|l| is(l, 2, action));
    }
    (!lines.is_empty()).then(|| format!("{}\n\n{MORE}", lines.join("\n")))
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
    let (args, level) = aeon::log::take(args, variable.as_deref()).map_err(usage)?;
    aeon::log::start(level);
    Ok(args)
}

/// The level of the variable, else of the settings.
fn level() -> Option<OsString> {
    let settings = aeon::settings::here().log_level();
    of_both(std::env::var_os(aeon::log::VARIABLE), settings)
}

fn of_both(variable: Option<OsString>, settings: Option<&str>) -> Option<OsString> {
    let variable = variable.filter(|v| !v.is_empty());
    variable.or_else(|| settings.map(Into::into))
}

type Reads = fn(Vec<OsString>) -> Result<Told, CliError>;

/// The commands that read their words themselves.
const READERS: &[(&str, Reads)] = &[
    ("agents", |a| Ok(line(aeon::agents::registry::execute(a)?))),
    ("apply", |a| target("apply", a)),
    ("bench", |a| {
        let passes = a.first().is_some_and(|a| a == "run" || a == "rate");
        let args = logged(a, passes, level())?;
        Ok(match aeon::bench::execute(args)? {
            serde_json::Value::String(table) => line(table),
            report => line(aeon::canonical::text(&report)),
        })
    }),
    ("chat", |a| {
        let (text, code) = aeon::chat::execute(a)?;
        Ok((text, None, code))
    }),
    ("config", |a| Ok(aeon::settings::execute(a)?)),
    ("dispute", |a| Ok(line(aeon::strike::dispute(a)?))),
    ("flag", |a| Ok(line(aeon::strike::flag(a)?))),
    ("host", |a| Ok(line(aeon::host::execute(a)?))),
    ("identity", |a| {
        let (text, code) = aeon::identity::execute(a)?;
        Ok((text + "\n", None, code))
    }),
    ("install", |a| Ok(line(aeon::install::execute(a)?))),
    ("invalidate", |a| Ok(line(aeon::strike::execute(a)?))),
    ("log", |a| {
        if a.iter().any(|word| word == "--follow") {
            let end = aeon::run::output::execute(a)?;
            return Ok((String::new(), Some(end).filter(|e| !e.is_empty()), 0));
        }
        let (text, whole) = aeon::run::scrub::execute(a)?;
        Ok((text + "\n", None, i32::from(!whole)))
    }),
    ("market", |a| Ok(line(aeon::market::execute(a)?))),
    ("mcp", |a| {
        aeon::mcp::execute(a)?;
        Ok(said(""))
    }),
    ("profile", |a| Ok(line(aeon::profile::execute(a)?))),
    ("prompt", |a| {
        let (text, code) = aeon::prompt::execute_prompt(a)?;
        Ok((text + "\n", None, code))
    }),
    ("queue", |a| Ok(line(aeon::prompt::execute(a)?))),
    ("record", |a| Ok(line(aeon::store::record::execute(a)?))),
    ("service", |a| Ok(aeon::service::execute(a)?)),
    ("setup", |a| Ok(aeon::setup::execute(a)?)),
    ("--setup", |a| Ok(aeon::setup::execute(a)?)),
    ("sign", |a| target("sign", a)),
    ("strike", |a| Ok(line(aeon::strike::execute(a)?))),
    ("target", |a| target("target", a)),
    ("tools", |a| Ok(line(aeon::tools::execute(a)?))),
    ("tune", |a| {
        let passes = a.first().is_none_or(|a| a != "show");
        let args = logged(a, passes, level())?;
        Ok(line(aeon::prompt::execute_tune_cmd(args)?))
    }),
    ("validate", |a| Ok(line(aeon::strike::validate(a)?))),
];

fn target(verb: &str, args: Vec<OsString>) -> Result<Told, CliError> {
    let (mut text, why, code) = aeon::target::execute(verb, args).ok_or_else(wrong)?;
    if !text.is_empty() {
        text.push('\n');
    }
    Ok((text, why, code))
}

/// What `aeon machine` is asked.
#[derive(Debug)]
enum Machine {
    Show(bool),
    Turn(bool),
    /// For so many minutes, and whether to print every reading.
    Record(Option<u64>, bool),
}

/// A command line that is right, not carried out yet.
#[derive(Debug)]
enum Mode {
    Words(Reads, Vec<OsString>),
    /// Print this.
    Say(String),
    Machine(Machine),
    Installed(bool),
    Deep(aeon::run::deep::Command),
    Ledger(ledger::Command),
    /// How often the figures are read and whether in panels, where the command
    /// says it.
    Top(Option<aeon::live::Delay>, Option<bool>),
    /// End the live view that stays in the background.
    TopQuit,
    /// The live view without a window, in front, until it is told to end.
    Serve,
    Sessions(
        &'static aeon::agents::Agent,
        Option<chrono::DateTime<chrono::Utc>>,
    ),
    Export(PathBuf, PathBuf, Option<chrono::NaiveDate>),
    History(PathBuf, u32),
    Quota(PathBuf, bool),
    Report(Invocation),
    Doctor(bool),
    Explain {
        id: String,
        root: PathBuf,
        json: bool,
    },
    Pause(aeon::run::pause::Command, bool),
    /// Freeze, resume, halt or set the priority of a run or task.
    Act {
        deed: aeon::run::acts::Deed,
        name: String,
        logs: Option<PathBuf>,
    },
    Supervise {
        command: aeon::run::supervise::Command,
        root: PathBuf,
        policy: Option<PathBuf>,
    },
    Run(Box<(aeon::protocol::a2a::Task, aeon::run::RunRequest)>),
    /// The same in a process without a window.
    Background(Box<(aeon::protocol::a2a::Task, aeon::run::background::Order)>),
    /// `aeon hibernate` and `aeon wake`.
    Sleep(aeon::run::hibernate::Command),
    /// Go on with the run that sleeps, at once or when its time has come.
    Wake {
        id: String,
        due: bool,
    },
    Event(Box<aeon::protocol::dispatch::EventRequest>),
    Send(aeon::protocol::dispatch::SendRequest, bool),
    Scan(PathBuf),
    Summary {
        dir: PathBuf,
        patterns: Vec<String>,
    },
}

/// The help on the command in `words`, or all of it.
fn help(words: &[OsString]) -> Result<Mode, CliError> {
    let words = words.iter().map(|w| w.to_str().unwrap_or("?"));
    let words: Vec<_> = words.filter(|w| !["--help", "-h"].contains(w)).collect();
    Ok(Mode::Say(match words[..] {
        [] => format!("{USAGE}\n\n{NOTES}\n"),
        [command, ..] => {
            let action = words.get(1).copied().unwrap_or_default();
            let help = help_for(command, action);
            help.ok_or_else(|| usage(format!("unknown command: {command}")))? + "\n"
        }
    }))
}

fn parse(args: &[OsString]) -> Result<Mode, CliError> {
    let Some((command, args)) = args.split_first() else {
        return Ok(Mode::Top(None, None));
    };
    let name = command.to_str().ok_or_else(|| usage("unknown command"))?;
    if ["help", "--help", "-h"].contains(&name) {
        return help(args);
    }
    let words = Words::read(name, args)?;
    if words.on("--help") {
        let mut asked = vec![command.clone()];
        asked.extend(args.first().cloned());
        return help(&asked);
    }
    if let Some((_, reads)) = READERS.iter().find(|(reader, _)| *reader == name) {
        return Ok(Mode::Words(*reads, args.to_vec()));
    }
    match name {
        "run" => return run::parse(words, args),
        "event" => return run::event(words),
        "dispatch" => return run::send(words),
        "ledger" => return ledger::parse(words, args.to_vec()),
        "report" => return aeon::report::parse(args).map(Mode::Report).map_err(usage),
        "resume" if words.on("--root") => return run::act(name, words),
        "pause" | "resume" => return pause(name, args),
        "hibernate" | "wake" => return sleep(name, args),
        "freeze" | "halt" | "priority" | "slow" => return run::act(name, words),
        "runs" | "watch" | "stop" | "signal" => return run::supervise(name, words),
        _ => words.once()?,
    }
    let json = words.on("--json");
    let state = aeon::store::default_root;
    Ok(match name {
        "--version" => Mode::Say(version() + "\n"),
        "--installed" => Mode::Installed(json),
        "completions" => Mode::Say(completions::zsh()),
        "card" => Mode::Say(aeon::canonical::text(&aeon::protocol::card()) + "\n"),
        "protocols" => Mode::Say(aeon::canonical::text(&aeon::protocol::protocols()) + "\n"),
        "scan" => Mode::Scan(words.root()),
        "quota" => Mode::Quota(state(), json),
        "doctor" => Mode::Doctor(json),
        "serve" => Mode::Serve,
        "top" => {
            let quit = words.on("--quit");
            let delay = words.text("--refresh")?;
            let delay = delay.map(|d| {
                aeon::live::Delay::parse(&d)
                    .ok_or_else(|| usage("--refresh needs a time from 100ms to 10s"))
            });
            let look = match (words.on("--look"), words.on("--classic")) {
                (true, true) => return Err(usage("--look and --classic do not go together")),
                (true, false) => Some(true),
                (false, true) => Some(false),
                (false, false) => None,
            };
            match (quit, delay.transpose()?, look) {
                (true, None, None) => Mode::TopQuit,
                (true, ..) => return Err(usage("--quit takes no other option")),
                (false, delay, look) => Mode::Top(delay, look),
            }
        }
        "deep" => {
            use aeon::run::deep::Command::*;
            Mode::Deep(match args[0].to_str() {
                Some("status") => Status,
                Some("start") => Start,
                Some("stop") => Stop,
                _ => return Err(wrong()),
            })
        }
        "machine" => {
            let most = |n: &u64| (1..=525_600).contains(n);
            let minutes = words.parsed("--minutes", "1 to 525600 minutes", most)?;
            Mode::Machine(match args.first().and_then(|a| a.to_str()) {
                Some("on") => Machine::Turn(true),
                Some("off") => Machine::Turn(false),
                Some("record") => Machine::Record(minutes, json),
                _ => Machine::Show(json),
            })
        }
        "history" if json => {
            let days = words.parsed("--days", "1 to 30 days", |n| (1..=30).contains(n))?;
            Mode::History(state(), days.unwrap_or(30))
        }
        "export" => {
            let day = words.text("--day")?;
            let from_2007 = |d: &chrono::NaiveDate| {
                Some(d.to_string()) == day && d.to_string().as_str() >= "2007-01-01"
            };
            let day = words.parsed("--day", "YYYY-MM-DD from 2007 onward", from_2007)?;
            let file = words.path("--brief");
            Mode::Export(state(), file.ok_or_else(|| usage("missing --brief"))?, day)
        }
        "sessions" if json => {
            let agent = words.need("--agent")?;
            let agent = aeon::agents::session_client(&agent).ok_or_else(wrong)?;
            let since = words.parsed("--since", "an RFC3339 time", |_| true)?;
            let since: Option<chrono::DateTime<chrono::FixedOffset>> = since;
            Mode::Sessions(agent, since.map(|t| t.to_utc()))
        }
        "rating" => {
            let filter = |flag| match words.text(flag)? {
                Some(s) if s.trim().is_empty() || s.chars().any(char::is_control) => {
                    Err(usage(format!("{flag} needs a value")))
                }
                value => Ok(value),
            };
            let of = match (filter("--host")?, words.on("--by-host")) {
                (Some(host), false) => Of::Host(host),
                (None, true) => Of::Each,
                (None, false) => Of::All,
                _ => return Err(wrong()),
            };
            Mode::Report(Invocation::Rating {
                root: state(),
                agent: filter("--agent")?,
                role: filter("--role")?,
                history: words.on("--history"),
                json,
                of,
            })
        }
        _ => return Err(wrong()),
    })
}

fn pause(verb: &str, args: &[OsString]) -> Result<Mode, CliError> {
    let words = args.iter().map(|s| s.clone().into_string());
    let words = words.collect::<Result<Vec<_>, _>>().map_err(|_| wrong())?;
    let command = aeon::run::pause::Command::parse(verb == "resume", &words);
    let (command, json) = command.ok_or_else(wrong)?;
    Ok(Mode::Pause(command, json))
}

fn sleep(verb: &str, args: &[OsString]) -> Result<Mode, CliError> {
    let words = args.iter().map(|s| s.clone().into_string());
    let words = words.collect::<Result<Vec<_>, _>>().map_err(|_| wrong())?;
    let command = aeon::run::hibernate::Command::parse(verb == "wake", &words);
    Ok(Mode::Sleep(command.ok_or_else(wrong)?))
}

/// Whether `aeon hibernate` or `aeon wake` is refused: like the other acts
/// they are off until tested, but for what only reads. `var` reads the
/// environment.
fn sleep_off(
    command: &aeon::run::hibernate::Command,
    var: impl Fn(&str) -> Option<String>,
) -> bool {
    !command.reads() && !aeon::run::acts::on(var)
}

impl Mode {
    fn carry_out(self) -> Result<Told, CliError> {
        let state = aeon::store::default_root;
        Ok(match self {
            Self::Words(reads, args) => reads(args)?,
            Self::Say(text) => said(text),
            Self::Ledger(command) => command.carry_out()?,
            Self::Deep(command) => line(command.execute()?),
            Self::Installed(json) => line(aeon::discover::installed(&state(), json)?),
            Self::Top(delay, look) => {
                aeon::live::run(delay, look)?;
                said("")
            }
            Self::TopQuit => line(aeon::live::quit()?),
            Self::Serve => {
                aeon::live::serve()?;
                said("")
            }
            Self::Sessions(agent, since) => {
                let found = agent.session_adapter().scan(&agent.home()?, since)?;
                line(found.to_json())
            }
            Self::Export(root, path, day) => {
                aeon::brief::execute(&root, &path, day)?;
                said("")
            }
            Self::History(root, days) => line(aeon::history::execute(&root, days)?),
            Self::Doctor(json) => line(aeon::identity::doctor(json)?),
            Self::Explain { id, root, json } => {
                let doc = aeon::run::explain::explain(&root, &id)?;
                line(match json {
                    true => aeon::canonical::text(&doc),
                    false => aeon::run::explain::text(&doc),
                })
            }
            Self::Machine(Machine::Show(json)) => line(aeon::machine::show(&state(), json)?),
            Self::Machine(Machine::Turn(on)) => line(aeon::machine::turn(&state(), on)?),
            Self::Machine(Machine::Record(minutes, json)) => {
                let most = minutes.map(|n| Duration::from_secs(n * 60));
                aeon::machine::record(&state(), most, |reading| {
                    let line = reading.line().filter(|_| json);
                    if line.is_some_and(|l| {
                        !matches!(print(&mut io::stdout(), &format!("{l}\n")), Ok(true))
                    }) {
                        leave(0);
                    }
                })?;
                said("")
            }
            Self::Quota(root, json) => line(aeon::ledger::quota::report(&root, json)?),
            Self::Report(asked) => said(aeon::report::execute(&asked)?),
            Self::Supervise {
                command,
                root,
                policy,
            } => {
                use aeon::run::supervise::Command::{Runs, Watch};
                match command.execute_at_shell(&root, policy.as_deref()) {
                    // Whoever read the list has seen enough.
                    Err(e)
                        if e.kind() == io::ErrorKind::BrokenPipe
                            && matches!(command, Runs | Watch) => {}
                    done => done?,
                }
                said("")
            }
            Self::Pause(command, json) => (String::new(), None, command.execute(json)?),
            Self::Act { .. } if !aeon::run::acts::on(|name| std::env::var(name).ok()) => {
                (String::new(), Some(aeon::run::acts::OFF.into()), 2)
            }
            Self::Act { deed, name, logs } => {
                line(aeon::live::command(deed, &name, logs.as_deref())?)
            }
            Self::Summary { dir, patterns } => {
                line(aeon::run::summarize(&dir, &patterns)?.to_json())
            }
            Self::Run(run) => {
                let mut helper = aeon::run::deep::for_run();
                let done = aeon::protocol::dispatch::execute(run.0, run.1, &mut helper)?;
                (String::new(), None, done.exit_code)
            }
            Self::Background(run) => {
                let beside = aeon::run::background::start(&run.1)?;
                (format!("{}\n", run.1.run), beside, 0)
            }
            // What only reads may be asked while the actions are off.
            Self::Sleep(command) if sleep_off(&command, |name| std::env::var(name).ok()) => {
                (String::new(), Some(aeon::run::acts::OFF.into()), 2)
            }
            Self::Sleep(command) => {
                let (text, code) = command.execute()?;
                (text, None, code)
            }
            Self::Wake { id, due } => {
                let mut helper = aeon::run::deep::for_run();
                let done = aeon::run::hibernate::go_on(&id, due, &mut helper)?;
                (String::new(), None, done.exit_code)
            }
            Self::Event(event) => run::publish(&event)?,
            Self::Send(request, dry_run) => run::ask(&request, dry_run)?,
            Self::Scan(root) => {
                let lines = aeon::discover::run_scan(&root)?;
                said(lines.iter().map(|l| format!("{l}\n")).collect::<String>())
            }
        })
    }
}
