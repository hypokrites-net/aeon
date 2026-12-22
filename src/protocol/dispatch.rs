// SPDX-License-Identifier: BSD-3-Clause
//! `aeon run` as an A2A dispatch: the task becomes a run request (the old
//! flags become a task first), and the run publishes its events.
use super::a2a::{Task, TaskState};
use super::bus::{self, EventLog, Net, Sink};
use super::cdevents::{self, Detail};
use super::cloudevent::Route;
use super::emit::{self, Emitter, Finish, Usage};
use crate::run::{Input, RunOutcome, RunRequest, watchdog::Limits};
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Flags given beside (or instead of) a task file. A flag wins over the
/// task's metadata only where the task leaves the field out.
#[derive(Clone, Debug, Default)]
pub struct Flags {
    pub agent: Option<String>,
    pub task: Option<String>,
    pub run_id: Option<String>,
    pub log: Option<PathBuf>,
    pub prompt: Option<PathBuf>,
    pub accept: Option<String>,
    pub role: Option<String>,
    pub size: Option<String>,
    pub timeout: Option<Duration>,
    pub error_patterns: Vec<String>,
    pub program: Option<OsString>,
    pub args: Vec<OsString>,
}

/// The A2A task the old flags stand for.
pub fn task_from_flags(flags: &Flags) -> Result<Task, String> {
    let id = flags.task.clone().ok_or("missing --task")?;
    let mut metadata = Map::new();
    for (key, value) in [
        ("liminal.agent", &flags.agent),
        ("liminal.role", &flags.role),
        ("liminal.size", &flags.size),
        ("liminal.run", &flags.run_id),
    ] {
        if let Some(v) = value {
            metadata.insert(key.into(), v.clone().into());
        }
    }
    Task::from_value(&serde_json::json!({"id": id, "metadata": metadata}))
}

/// A run ID for a task without one: `<task>-<UTC yyyymmddThhmmss>`.
pub fn new_run_id(task: &str) -> String {
    format!(
        "{task}-{}",
        chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).format("%Y%m%dT%H%M%S")
    )
}

/// The run request for a task. The caller names the agent (`--agent` or
/// `liminal.agent`): Aeon never chooses one, so a task without an agent, or
/// with a blank one, is refused here, before anything is written.
pub fn request(task: &Task, flags: Flags) -> Result<RunRequest, String> {
    task.meta("liminal.project").ok_or_else(|| {
        format!(
            "dispatch needs TASK::PROJECT (e.g. {}::Zeta): the project is missing",
            task.id
        )
    })?;
    let pick = |flag: &Option<String>, key: &str| {
        flag.clone().or_else(|| task.meta(key).map(str::to_owned))
    };
    let agent = pick(&flags.agent, "liminal.agent")
        .filter(|a| !a.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "task {} names no agent: set liminal.agent in its metadata (or --agent); Aeon does not choose one",
                task.id
            )
        })?;
    let run_id = pick(&flags.run_id, "liminal.run").unwrap_or_else(|| new_run_id(&task.id));
    if !super::a2a::valid_id(&run_id) {
        return Err("the run ID must be letters, digits, . _ -".into());
    }
    let role = pick(&flags.role, "liminal.role").unwrap_or_else(|| "code".into());
    let size = pick(&flags.size, "liminal.size").unwrap_or_else(|| "medium".into());
    let limits = Limits::lookup(&role, &size).ok_or("invalid role or size")?;
    let (program, args) = match flags.program {
        Some(p) => (p, flags.args),
        None => {
            let mut command = task
                .meta_list("liminal.command")
                .into_iter()
                .map(OsString::from);
            let program = command
                .next()
                .ok_or("missing -- COMMAND or liminal.command")?;
            (program, command.collect())
        }
    };
    Ok(RunRequest {
        agent,
        task: task.id.clone(),
        log_dir: flags
            .log
            .unwrap_or_else(|| PathBuf::from("logs").join(&run_id)),
        run_id,
        prompt: flags.prompt,
        accept: flags.accept,
        limits,
        timeout: flags.timeout,
        program,
        args,
        error_patterns: flags.error_patterns,
        stdin: Input::Piped,
        stop_on_tui: false,
    })
}

/// The routing attributes of a task's run.
pub fn route(task: &Task, req: &RunRequest) -> Route {
    Route {
        task: task.id.clone(),
        agent: Some(req.agent.clone()),
        project: task.meta("liminal.project").map(str::to_owned),
        model: task.meta("liminal.model").map(str::to_owned),
        effort: task.meta("liminal.effort").map(str::to_owned),
        run: Some(req.run_id.clone()),
    }
}

/// The event log and liminal-net; a sink that cannot start is skipped
/// with a note (the run itself never fails for it).
pub fn sinks() -> (Vec<Box<dyn Sink>>, Vec<Value>) {
    let mut sinks: Vec<Box<dyn Sink>> = Vec::new();
    let mut prior = Vec::new();
    match bus::log_path() {
        Ok(path) => {
            prior = bus::read_log(&path).unwrap_or_default();
            sinks.push(Box::new(EventLog(path)));
        }
        Err(e) => eprintln!("aeon: no event log ({e})"),
    }
    match Net::from_env() {
        Ok(net) => sinks.push(Box::new(net)),
        Err(e) => eprintln!("aeon: events not on liminal-net ({e})"),
    }
    (sinks, prior)
}

fn report(emitter: &mut Emitter) {
    for e in emitter.errors.drain(..) {
        eprintln!("aeon: an event was not published ({e})");
    }
}

/// What a run's log dir holds for the final artifacts (pure but for reads).
pub fn finish_from_logs(log_dir: &Path, task: &Task, outcome: &RunOutcome) -> Finish {
    let read = |name: &str| std::fs::read_to_string(log_dir.join(name)).ok();
    let mut usage = read("usage.json")
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| Usage::from_value(&v))
        .unwrap_or_default();
    if usage.model.is_none() {
        usage.model = task.meta("liminal.model").map(str::to_owned);
    }
    let remarks = read("remarks.md").or_else(|| read("remarks.txt"));
    let result = read("stdout.log").and_then(|out| emit::smf_block(&out));
    let logs = ["stdout.log", "stderr.log", "actions.jsonl"]
        .iter()
        .map(|n| log_dir.join(n))
        .filter(|p| p.is_file())
        .map(|p| (p.to_string_lossy().into_owned(), media(&p)))
        .collect();
    Finish {
        usage,
        remarks,
        result,
        change: None,
        logs,
        input_required: outcome.tui,
        // Completed says 0 already; a command that never ran has no code.
        exit: (outcome.exit_code != 0 && !outcome.spawn_failed).then_some(outcome.exit_code.into()),
    }
}

fn media(path: &Path) -> &'static str {
    if path.extension().is_some_and(|e| e == "jsonl") {
        "application/jsonl"
    } else {
        "text/plain"
    }
}

/// The run's hooks, with pauses published as A2A status (`liminal.paused`).
struct Paused<'a> {
    inner: &'a mut dyn crate::run::EventCollector,
    emitter: &'a mut Emitter,
}

impl crate::run::EventCollector for Paused<'_> {
    fn paused(&mut self, paused: bool) {
        self.inner.paused(paused);
        self.emitter.paused(paused, &Usage::default());
        report(self.emitter);
    }
    fn output_tokens(&self) -> Option<u64> {
        self.inner.output_tokens()
    }
    fn poll(&mut self, observation: &crate::run::Observation) -> Vec<crate::run::ExtensionEvent> {
        self.inner.poll(observation)
    }
}

/// Run a task and publish its events.
pub fn execute(
    task: Task,
    req: RunRequest,
    hooks: &mut dyn crate::run::EventCollector,
) -> io::Result<RunOutcome> {
    let (sinks, prior) = sinks();
    let cwd = std::env::current_dir()?;
    let log_dir = cwd.join(&req.log_dir);
    let mut emitter = Emitter::new(task.clone(), route(&task, &req), Box::new(emit::now), sinks);
    emit::start(
        &mut emitter,
        &[(
            log_dir.join("stdout.log").to_string_lossy().into_owned(),
            "text/plain",
        )],
    );
    report(&mut emitter);
    let state_dir = crate::store::root().ok();
    if let Some(dir) = &state_dir {
        crate::ledger::own::catch_up_in_background(dir);
    }
    let outcome = crate::run::execute(
        req,
        &mut Paused {
            inner: hooks,
            emitter: &mut emitter,
        },
    );
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            let usage = Usage {
                remarks: Some(e.to_string()),
                ..Usage::default()
            };
            emitter.status(TaskState::Failed, &usage);
            report(&mut emitter);
            record(state_dir.as_deref());
            return Err(e);
        }
    };
    let state = emit::final_state(&outcome);
    let mut done = finish_from_logs(&log_dir, &task, &outcome);
    if state == TaskState::Completed {
        done.change = emit::git_change(&cwd, task.meta("liminal.repo"));
    }
    emit::finish(&mut emitter, state, &done, emit::is_rerun(&prior, &task.id));
    report(&mut emitter);
    record(state_dir.as_deref());
    Ok(outcome)
}

/// Bring the tables of records.db up to the event just written. Another Aeon
/// that is writing takes it along; a failure is said and costs nothing, as
/// the event log keeps the event.
pub fn record(state_dir: Option<&Path>) {
    if let Some(dir) = state_dir
        && let Err(e) = crate::ledger::own::catch_up(dir, Duration::from_secs(2))
    {
        eprintln!("aeon: records.db not brought up to date ({e})");
    }
}

/// An `aeon event` request.
#[derive(Clone, Debug, Default)]
pub struct EventRequest {
    pub kind: String,
    pub task: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub run: Option<String>,
    /// What the task cost, in dollars, when that is known exactly.
    pub cost_usd: Option<f64>,
    pub detail: Detail,
}

/// The line counts of `liminal.change` an `aeon event` can state.
pub const CHANGE_NUMBERS: &[&str] = &["added", "removed", "test_lines", "code_lines"];

impl EventRequest {
    /// Say one thing about the change: its commit or a number of lines.
    pub fn change(&mut self, field: &str, value: Value) {
        let change = self
            .detail
            .change
            .get_or_insert_with(|| Value::Object(Map::new()));
        change[field] = value;
    }

    /// `--cost`: dollars, zero or more.
    pub fn cost(&mut self, usd: f64) -> Result<(), String> {
        if !usd.is_finite() || usd < 0. {
            return Err("the cost must be zero or more dollars".into());
        }
        self.cost_usd = Some(usd);
        Ok(())
    }
}

/// Publish one CDEvents stage event for a task to `sinks`.
pub fn event(
    req: &EventRequest,
    sinks: Vec<Box<dyn Sink>>,
    clock: emit::Clock,
) -> Result<Value, String> {
    let kind = cdevents::by_name(&req.kind).ok_or_else(|| format!("unknown event {}", req.kind))?;
    let task = Task::from_value(&serde_json::json!({"id": req.task}))?;
    let route = Route {
        task: task.id.clone(),
        project: task.meta("liminal.project").map(str::to_owned),
        agent: req.agent.clone(),
        model: req.model.clone(),
        effort: req.effort.clone(),
        run: req.run.clone(),
    };
    let mut emitter = Emitter::new(task, route, clock, sinks);
    // Two `aeon event`s of one task never share an id: each has its own base.
    emitter.id_base = format!(
        "{}-{}",
        emitter.task.id,
        &liminal_net::handshake::nonce()[..12]
    );
    let usage = Usage {
        cost_usd: req.cost_usd,
        cost_kind: req.cost_usd.map(|_| "exact".into()),
        ..Usage::default()
    };
    let event = emitter.stage(kind, &req.detail, &usage)?;
    if let Some(e) = emitter.errors.first() {
        return Err(format!("not published: {e}"));
    }
    Ok(event)
}

/// T1588: what `aeon dispatch` sends to the `aeon-dispatch` node. Aeon only
/// sends it; admitting and starting stay with the node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendRequest {
    pub agent: String,
    pub task: String,
    pub brief: String,
    pub base: String,
}

impl SendRequest {
    /// The checked request: a known agent (a CLI Aeon knows), a TASK::PROJECT,
    /// and a brief path relative to the project root.
    pub fn new(agent: &str, task: &str, brief: &str, base: &str) -> Result<SendRequest, String> {
        if !crate::discover::CLIS.iter().any(|c| c.name == agent) {
            let known: Vec<_> = crate::discover::CLIS.iter().map(|c| c.name).collect();
            return Err(format!(
                "unknown agent {agent:?}: expected one of {}",
                known.join(", ")
            ));
        }
        match task.split_once("::") {
            Some((id, project)) if super::a2a::valid_id(id) && !project.is_empty() => {}
            _ => return Err("the task must be ID::PROJECT".into()),
        }
        if brief.is_empty() || absolute(brief) {
            return Err(format!(
                "the brief path must be relative to the project root: {brief}"
            ));
        }
        if base.is_empty() {
            return Err("the base must not be empty".into());
        }
        Ok(SendRequest {
            agent: agent.into(),
            task: task.into(),
            brief: brief.into(),
            base: base.into(),
        })
    }

    /// The request object for `aeon-dispatch` (see discover::dispatch).
    pub fn message(&self, user: &str) -> Value {
        serde_json::json!({
            "kind": crate::discover::dispatch::KIND,
            "task": self.task,
            "cli": self.agent,
            "args": [],
            "brief": self.brief,
            "base": self.base,
            "user": user,
        })
    }
}

/// Absolute on any system Aeon runs on: `/x`, `\x`, `C:...`, `\\host`.
fn absolute(path: &str) -> bool {
    let b = path.as_bytes();
    Path::new(path).is_absolute()
        || path.starts_with('/')
        || path.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}
