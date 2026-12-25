// SPDX-License-Identifier: BSD-3-Clause
//! `aeon run`, what controls a run, and what is said about a task.

use super::{CliError, Mode, Told, Words, line, usage, words, wrong};
use aeon::protocol::dispatch::{self, EventRequest, Flags, SendRequest};
use aeon::protocol::{a2a::Task, project};
use aeon::run::acts::{Deed, Level};
use aeon::run::{background, slow, supervise};
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::time::Duration;

/// `args` are the words as they were given: a run in the background is given
/// the same ones.
pub fn parse(words: Words, args: &[OsString]) -> Result<Mode, CliError> {
    if words.on("--explain") {
        words.only("--explain", &["--root", "--json"])?;
        return Ok(Mode::Explain {
            id: words.one()?,
            root: words.root(),
            json: words.on("--json"),
        });
    }
    // What `aeon wake` starts: the run that sleeps is all it is told.
    if words.on("--wake") {
        words.only("--wake", &["--when-due"])?;
        return Ok(Mode::Wake {
            id: words.one()?,
            due: words.on("--when-due"),
        });
    }
    words.bare()?;
    let patterns = words.all("--error-pattern");
    let patterns = patterns.map(|p| words::text("--error-pattern", p));
    let error_patterns = patterns.collect::<Result<Vec<_>, _>>()?;
    if let Some(dir) = words.path("--summary") {
        words.only("--summary", &["--error-pattern"])?;
        return Ok(Mode::Summary {
            dir,
            patterns: error_patterns,
        });
    }
    if words.on("--root") || words.on("--json") {
        return Err(usage("--root and --json only go with --explain"));
    }
    let timeout = words.parsed("--timeout", "a number of seconds", |_| true)?;
    let mut child = words.child.iter().flatten().cloned();
    let run_id = words.text("--run-id")?;
    let own = || aeon::settings::here().log_of(run_id.as_deref()?);
    let log = words.path("--log").or_else(own);
    let flags = Flags {
        agent: words.text("--agent")?,
        task: words.text("--task")?,
        run_id,
        log,
        prompt: words.path("--prompt"),
        accept: words.text("--accept")?,
        role: words.text("--role")?,
        size: words.text("--size")?,
        orchestrator: words.text("--orchestrator")?,
        person: words.text("--for")?,
        title: words.text("--title")?,
        timeout: timeout.map(Duration::from_secs),
        error_patterns,
        program: child.next(),
        args: child.collect(),
    };
    if words.child.is_some() && flags.program.is_none() {
        return Err(usage("missing command after --"));
    }
    let mut input = None;
    let task = match words.path("--a2a") {
        Some(path) => given(&path, &flags, &mut input)?,
        None => {
            // Without a task file all of these are needed.
            for flag in ["--task", "--agent", "--run-id", "--log"] {
                if !words.on(flag) && !(flag == "--log" && flags.log.is_some()) {
                    return Err(usage(format!("missing {flag}")));
                }
            }
            if flags.program.is_none() {
                return Err(usage("missing -- before the command"));
            }
            dispatch::task_from_flags(&flags).map_err(usage)?
        }
    };
    let request = dispatch::request(&task, flags).map_err(usage)?;
    // The process without a window is given the word, too, and carries the run.
    if words.on("--background") && !background::inside() {
        let order = background::Order {
            run: request.run_id,
            args: args.to_vec(),
            input,
        };
        return Ok(Mode::Background(Box::new((task, order))));
    }
    Ok(Mode::Run(Box::new((task, request))))
}

/// The task in a file, or on standard input for `-`; what is read there is
/// left in `input`, as it can be read only once.
fn given(path: &Path, flags: &Flags, input: &mut Option<String>) -> Result<Task, CliError> {
    if flags.task.is_some() {
        return Err(usage("--a2a gives the task; leave out --task"));
    }
    let text = match path.as_os_str() == "-" {
        true => input.insert(io::read_to_string(io::stdin())?).clone(),
        false => std::fs::read_to_string(path)?,
    };
    let mut task = Task::parse(&text).map_err(usage)?;
    for (key, name) in [
        ("liminal.orchestrator", &flags.orchestrator),
        ("liminal.for", &flags.person),
        ("liminal.title", &flags.title),
    ] {
        if let Some(name) = name {
            task.metadata.insert(key.into(), name.as_str().into());
        }
    }
    Ok(task)
}

/// `aeon event NAME --task ID ...`.
pub fn event(words: Words) -> Result<Mode, CliError> {
    let mut event = EventRequest {
        kind: words.one()?,
        task: words.need("--task")?,
        ..EventRequest::default()
    };
    for (flag, value) in &words.options {
        let value = value.as_ref().map(|v| words::text(flag, v)).transpose()?;
        let detail = &mut event.detail;
        match *flag {
            "--subject" => detail.subject = value,
            "--repo" => detail.repo = value,
            "--outcome" => detail.outcome = value,
            "--reason" => detail.reason = value,
            "--agent" => event.agent = value,
            "--model" => event.model = value,
            "--effort" => event.effort = value,
            "--run-id" => event.run = value,
            "--title" => event.title(&value.unwrap_or_default()).map_err(usage)?,
            "--reviewer" => event.reviewer(&value.unwrap_or_default()).map_err(usage)?,
            "--at" => event.at(&value.unwrap_or_default()).map_err(usage)?,
            "--commit" => event.change("commit", value.into()),
            "--cost" => {
                let usd = value.and_then(|v| v.parse().ok());
                let usd = usd.ok_or_else(|| usage("--cost needs dollars"))?;
                event.cost(usd).map_err(usage)?;
            }
            "--added" | "--removed" | "--test-lines" | "--code-lines" => {
                let lines = value.and_then(|v| v.parse::<u32>().ok());
                let lines =
                    lines.ok_or_else(|| usage(format!("{flag} needs a number of lines")))?;
                event.change(&flag[2..].replace('-', "_"), lines.into());
            }
            _ => {}
        }
    }
    use aeon::protocol::cdevents;
    let kind = cdevents::by_name(&event.kind).ok_or_else(|| {
        let names: Vec<_> = cdevents::NAMES.iter().map(|(n, _)| *n).collect();
        let names = names.join(", ");
        usage(format!("unknown event {}: one of {names}", event.kind))
    })?;
    cdevents::check(kind, &event.detail).map_err(usage)?;
    Ok(Mode::Event(Box::new(event)))
}

/// `aeon dispatch --agent A --task ID::PROJECT --brief PATH --base REF`.
pub fn send(words: Words) -> Result<Mode, CliError> {
    words.once()?;
    let [agent, task, brief, base] =
        ["--agent", "--task", "--brief", "--base"].map(|flag| words.need(flag));
    let request = SendRequest::new(&agent?, &task?, &brief?, &base?).map_err(usage)?;
    Ok(Mode::Send(request, words.on("--dry-run")))
}

/// Take a task only when its project is known: any is, unless `state` holds
/// a list of projects. A landing is taken only for a time it can have been at.
pub fn listed(mut mode: Mode, state: &Path) -> Result<Mode, CliError> {
    match &mut mode {
        Mode::Run(run) => project::check(&mut run.0, state).map_err(usage)?,
        Mode::Background(run) => project::check(&mut run.0, state).map_err(usage)?,
        Mode::Event(event) => {
            event.task = project::check_id(&event.task, state).map_err(usage)?;
            event.timely(state, aeon::clock::now()).map_err(usage)?;
        }
        Mode::Send(request, _) => {
            request.task = project::check_id(&request.task, state).map_err(usage)?;
        }
        _ => {}
    }
    Ok(mode)
}

/// `aeon freeze`, `resume`, `halt`, `priority` and `slow`.
pub fn act(verb: &str, words: Words) -> Result<Mode, CliError> {
    let percent = "5 to 90 percent";
    let cpu = words.parsed("--cpu", percent, |p| slow::PERCENTS.contains(p))?;
    let plain: Vec<_> = words.plain.iter().filter_map(|w| w.to_str()).collect();
    let (name, deed) = match (verb, &plain[..]) {
        ("freeze", [name]) => (name, Deed::Freeze),
        ("resume", [name]) => (name, Deed::Resume),
        ("halt", [name]) => (name, Deed::Halt),
        ("slow", [name]) if !words.on("--off") => (name, Deed::Slow(cpu.unwrap_or(slow::PERCENT))),
        ("slow", [name]) if cpu.is_none() => (name, Deed::FullSpeed),
        ("priority", [name, level]) => {
            let level = Level::from_name(level).ok_or_else(wrong)?;
            (name, Deed::Priority(level))
        }
        _ => return Err(wrong()),
    };
    if !supervise::valid_stop_id(name) {
        return Err(usage("that is no run ID or task"));
    }
    Ok(Mode::Act {
        deed,
        name: name.to_string(),
        logs: words.path("--root"),
    })
}

/// `aeon runs`, `watch`, `stop` and `signal`.
pub fn supervise(verb: &str, words: Words) -> Result<Mode, CliError> {
    use supervise::Command;
    let plain: Vec<_> = words.plain.iter().filter_map(|w| w.to_str()).collect();
    let command = match (verb, &plain[..]) {
        ("runs", []) if words.on("--json") => Command::Runs,
        ("watch", []) if words.on("--json") => Command::Watch,
        ("stop", [id]) if supervise::valid_stop_id(id) => Command::Stop(id.to_string()),
        // TERM, INT and HUP stop the run; the others go to its object.
        ("signal", [id, signal]) if supervise::valid_stop_id(id) => {
            let signal = supervise::control_signal(signal).ok_or_else(wrong)?;
            Command::Signal(id.to_string(), signal)
        }
        _ => return Err(wrong()),
    };
    // Without --root, a stop looks where the event log says the run logs.
    let logs = aeon::settings::here().logs();
    let root = words.path("--root").unwrap_or_else(|| match &command {
        Command::Stop(id) | Command::Signal(id, _) => {
            supervise::stop_root(&aeon::store::default_root(), id, logs)
        }
        _ => logs,
    });
    Ok(Mode::Supervise {
        command,
        root,
        policy: words.path("--policy"),
    })
}

pub fn publish(event: &EventRequest) -> Result<Told, CliError> {
    let now = Box::new(aeon::clock::stamp);
    let event = dispatch::event(event, dispatch::sinks(), now)?;
    dispatch::record(aeon::store::root().ok().as_deref());
    Ok(line(aeon::canonical::text(&event)))
}

pub fn ask(request: &SendRequest, dry_run: bool) -> Result<Told, CliError> {
    if let Some(why) = aeon::run::pause::notice(&aeon::store::default_root())? {
        return Err(format!("dispatch refused: {why}").into());
    }
    let message = request.message();
    if dry_run {
        return Ok(line(aeon::canonical::text(&message)));
    }
    let scope = aeon::protocol::bus::scope(&liminal_net::key::ipc_dir());
    let config = liminal_net::NodeConfig::from_env("aeon-dispatch-sender", "aeon", scope)?;
    let answer = aeon::discover::dispatch::send(config, &message)?;
    Ok(line(aeon::canonical::text(&answer)))
}
