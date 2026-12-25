// SPDX-License-Identifier: BSD-3-Clause
//! `aeon run` as an A2A dispatch: the task becomes a run request (the old
//! flags become a task first), and the run publishes its events.
use super::a2a::{Task, TaskState};
use super::bus::{self, Net, Sink};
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
    /// The orchestrator that creates the task, and the person it is for.
    pub orchestrator: Option<String>,
    pub person: Option<String>,
    /// What the run is called.
    pub title: Option<String>,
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
        ("liminal.orchestrator", &flags.orchestrator),
        ("liminal.for", &flags.person),
        ("liminal.title", &flags.title),
    ] {
        if let Some(v) = value {
            metadata.insert(key.into(), v.clone().into());
        }
    }
    Task::from_value(&serde_json::json!({"id": id, "metadata": metadata}))
}

/// A run ID for a task without one: `<task>-<UTC yyyymmddThhmmss>`.
pub fn new_run_id(task: &str) -> String {
    format!("{task}-{}", crate::clock::now().format("%Y%m%dT%H%M%S"))
}

/// The run request for a task. The caller names the agent (`--agent` or
/// `liminal.agent`): Aeon never chooses one, so a task without an agent, or
/// with a blank one, is refused here, before anything is written.
pub fn request(task: &Task, flags: Flags) -> Result<RunRequest, String> {
    task.meta("liminal.project").ok_or_else(|| {
        format!(
            "task {0} names no project: write it as ID::PROJECT, for example {0}::Website",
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
    task.meta("liminal.title").map(title).transpose()?;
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
            .unwrap_or_else(|| crate::settings::here().logs().join(&run_id)),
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

/// The name of a run as it is kept: one line, and no secret in it.
fn title(text: &str) -> Result<String, String> {
    crate::strike::checked(text).map_err(|e| format!("the title: {e}"))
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
        // [`request`] refused a wrong one.
        title: task.meta("liminal.title").and_then(|t| title(t).ok()),
    }
}

/// The event log and liminal-net; a sink that cannot start is skipped
/// with a note (the run itself never fails for it).
pub fn sinks() -> Vec<Box<dyn Sink>> {
    let mut sinks: Vec<Box<dyn Sink>> = Vec::new();
    match crate::history::storage::state_dir() {
        Ok(root) => sinks.push(Box::new(bus::Signed {
            keys: crate::sign::system(&root),
            root,
        })),
        Err(e) => eprintln!("aeon: no event log ({e})"),
    }
    match Net::from_env() {
        Ok(net) => sinks.push(Box::new(net)),
        Err(e) => eprintln!("aeon: events not on liminal-net ({e})"),
    }
    sinks
}

fn report(emitter: &mut Emitter) {
    for e in emitter.errors.drain(..) {
        eprintln!("aeon: an event was not published ({e})");
    }
}

/// What a run's log dir holds for the final artifacts (pure but for reads).
pub fn finish_from_logs(log_dir: &Path, task: &Task, outcome: &RunOutcome) -> Finish {
    // A tool may write in another encoding than UTF-8.
    let read = |name: &str| {
        let bytes = std::fs::read(log_dir.join(name)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let mut usage = read("usage.json")
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| Usage::from_value(&v))
        .unwrap_or_default();
    if usage.model.is_none() {
        usage.model = task.meta("liminal.model").map(str::to_owned);
    }
    let remarks = read("remarks.md").or_else(|| read("remarks.txt"));
    let result = emit::last_block(&log_dir.join("stdout.log"));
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
        record: kept(log_dir, task),
        logs,
        input_required: outcome.tui,
        // Completed says 0 already; a command that never ran has no code.
        exit: (outcome.exit_code != 0 && !outcome.spawn_failed).then_some(outcome.exit_code.into()),
    }
}

/// The run's record, with the model and effort its task asked for where the
/// command line does not say them.
fn kept(log_dir: &Path, task: &Task) -> Option<Value> {
    let mut record = crate::run::record::load(log_dir)?;
    for (key, meta) in [
        ("model_asked", "liminal.model"),
        ("effort_asked", "liminal.effort"),
    ] {
        if record[key].is_null()
            && let Some(value) = task.meta(meta)
        {
            record[key] = value.into();
        }
    }
    crate::run::record::save(log_dir, &record);
    Some(record)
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
    /// It goes on with a run that slept, and has not said so yet.
    woke: bool,
}

impl crate::run::EventCollector for Paused<'_> {
    fn paused(&mut self, paused: bool) {
        self.inner.paused(paused);
        self.emitter.paused(paused, &Usage::default());
        report(self.emitter);
    }
    fn woken(&mut self) {
        if std::mem::take(&mut self.woke) {
            self.emitter.hibernated(false, &Usage::default());
            report(self.emitter);
        }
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
    carry(task, req, hooks, None)
}

/// Go on with the run of a task that slept ([`crate::run::hibernate`]). It is
/// the same run: it is not created or submitted again, and its events say
/// only that it sleeps no more.
pub fn execute_woken(
    task: Task,
    req: RunRequest,
    hooks: &mut dyn crate::run::EventCollector,
    woken: crate::run::hibernate::Woken,
) -> io::Result<RunOutcome> {
    carry(task, req, hooks, Some(woken))
}

/// The base of the event IDs of what goes on with a run after a sleep: the
/// IDs of its earlier part are taken.
fn woken_base(run: &str, since: u64) -> String {
    format!("{run}-w{since}")
}

fn carry(
    task: Task,
    req: RunRequest,
    hooks: &mut dyn crate::run::EventCollector,
    woken: Option<crate::run::hibernate::Woken>,
) -> io::Result<RunOutcome> {
    let cwd = std::env::current_dir()?;
    let log_dir = cwd.join(&req.log_dir);
    let state_dir = crate::store::root().ok();
    let again = woken.is_some();
    if !again
        && let Some(dir) = &state_dir
        && let Some(why) = created(dir, &*crate::sign::system(dir), &task, &req)
    {
        eprintln!("aeon: the task is not signed, so that only the person decides on it ({why})");
    }
    let mut emitter = Emitter::new(
        task.clone(),
        route(&task, &req),
        Box::new(crate::clock::stamp),
        sinks(),
    );
    if let Some(woken) = &woken {
        emitter.id_base = woken_base(&req.run_id, woken.since);
    } else {
        emit::start(
            &mut emitter,
            &[(
                log_dir.join("stdout.log").to_string_lossy().into_owned(),
                "text/plain",
            )],
        );
        report(&mut emitter);
    }
    if let Some(dir) = &state_dir {
        crate::ledger::own::catch_up_in_background(dir);
    }
    let run_id = req.run_id.clone();
    let carried = crate::run::hibernate::Carried {
        a2a: task.to_value(TaskState::Working),
        woken,
    };
    let outcome = crate::run::execute_carried(
        req,
        &mut Paused {
            inner: hooks,
            emitter: &mut emitter,
            woke: again,
        },
        Some(&carried),
    );
    let outcome = match outcome {
        Ok(o) => o,
        // It was not woken: the run sleeps on, and has not failed.
        Err(e)
            if again
                && state_dir
                    .as_deref()
                    .is_some_and(|dir| crate::run::hibernate::sleeps(dir, &run_id)) =>
        {
            return Err(e);
        }
        Err(e) => {
            let usage = Usage {
                remarks: Some(e.to_string()),
                ..Usage::default()
            };
            if let Some(kept) = kept(&log_dir, &task) {
                emitter.artifact("record", vec![super::a2a::data_part(kept)], false, true);
            }
            emitter.status(TaskState::Failed, &usage);
            report(&mut emitter);
            record(state_dir.as_deref());
            warn(state_dir.as_deref(), &emitter.route);
            return Err(e);
        }
    };
    // Its processes have ended, the run has not: no artifact, no last state.
    if outcome.asleep {
        emitter.hibernated(true, &Usage::default());
        report(&mut emitter);
        record(state_dir.as_deref());
        return Ok(outcome);
    }
    let state = emit::final_state(&outcome);
    let mut done = finish_from_logs(&log_dir, &task, &outcome);
    if state == TaskState::Completed {
        done.change = emit::git_change(&cwd, task.meta("liminal.repo"));
    }
    let rerun = done.change.is_some()
        && crate::history::storage::state_dir().is_ok_and(|root| emit::is_rerun(&root, &task.id));
    emit::finish(&mut emitter, state, &done, rerun);
    report(&mut emitter);
    record(state_dir.as_deref());
    warn(state_dir.as_deref(), &emitter.route);
    Ok(outcome)
}

/// Close the run of a task that slept and will not go on: its record, then
/// canceled with the reason. `of` is its agent, its run and since when it
/// slept.
pub(crate) fn closed(state: &Path, task: &Value, of: (&str, &str, u64), record: &Value, why: &str) {
    let (agent, run, since) = of;
    let Ok(task) = Task::from_value(task) else {
        return;
    };
    let route = Route {
        task: task.id.clone(),
        agent: Some(agent.to_owned()),
        project: task.meta("liminal.project").map(str::to_owned),
        model: task.meta("liminal.model").map(str::to_owned),
        effort: task.meta("liminal.effort").map(str::to_owned),
        run: Some(run.to_owned()),
        title: task.meta("liminal.title").and_then(|t| title(t).ok()),
    };
    let mut emitter = Emitter::new(task, route, Box::new(crate::clock::stamp), sinks());
    emitter.id_base = woken_base(run, since);
    let part = super::a2a::data_part(record.clone());
    emitter.artifact("record", vec![part], false, true);
    let usage = Usage {
        remarks: Some(why.to_owned()),
        ..Usage::default()
    };
    emitter.status(TaskState::Canceled, &usage);
    report(&mut emitter);
    self::record(Some(state));
}

/// Record who the run is from and for, before anything else of it. Why that
/// could not be, when the task names an orchestrator.
pub(crate) fn created(
    state: &Path,
    keys: &dyn crate::sign::Keys,
    task: &Task,
    req: &RunRequest,
) -> Option<String> {
    let name = task.meta("liminal.orchestrator")?;
    let fields = serde_json::json!({"run_id": req.run_id, "task": task.id, "agent": req.agent,
        "model": task.meta("liminal.model"), "for": task.meta("liminal.for")});
    crate::identity::created(state, keys, name, fields).err()
}

/// Say once that the last runs of the agent all failed by its setup.
fn warn(state_dir: Option<&Path>, route: &Route) {
    let agent = route.agent.as_deref().unwrap_or_default();
    if let Some(dir) = state_dir
        && let Ok(strikes) = crate::strike::Strikes::load(dir)
        && let Some(p) = strikes.just_now(agent)
    {
        eprintln!("aeon: {}", crate::strike::problem(&p));
    }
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
    pub title: Option<String>,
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

    /// `--title`: what the run is called.
    pub fn title(&mut self, text: &str) -> Result<(), String> {
        self.title = Some(title(text)?);
        Ok(())
    }

    /// `--reviewer`: a name that is shown, and gives nobody a right.
    pub fn reviewer(&mut self, name: &str) -> Result<(), String> {
        let name = crate::strike::checked(name).map_err(|e| format!("the reviewer: {e}"))?;
        self.detail.reviewer = Some(name);
        Ok(())
    }

    /// `--at`: when it landed.
    pub fn at(&mut self, time: &str) -> Result<(), String> {
        let time = crate::store::record::time(time).map_err(|e| format!("--at: {e}"))?;
        self.detail.at = Some(time);
        Ok(())
    }

    /// Whether it can have landed when `--at` says: not later than now, and
    /// not before its run ended, where the records in `state` tell that. The
    /// end of a lost one is only when that was noticed.
    pub fn timely(&self, state: &Path, now: crate::clock::Time) -> Result<(), String> {
        use crate::report::hourly::parse_time;
        use chrono::SubsecRound;
        let Some((said, at)) = self
            .detail
            .at
            .as_deref()
            .and_then(|t| Some((t, parse_time(t)?)))
        else {
            return Ok(());
        };
        if at > now {
            return Err(format!("--at {said} is later than now"));
        }
        let Some(run) = &self.run else {
            return Ok(());
        };
        let strikes = crate::strike::Strikes::load(state).map_err(|e| e.0)?;
        let run = strikes.feedback.runs.get(run);
        let run = run.filter(|r| r["how"] != crate::ledger::own::LOST);
        match run.and_then(|r| r["end"].as_str()) {
            // Many a time, such as that of a commit, is told in whole seconds.
            Some(end) if parse_time(end).is_some_and(|t| at < t.trunc_subsecs(0)) => {
                Err(format!("--at {said} is before the run ended, at {end}"))
            }
            _ => Ok(()),
        }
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
        title: req.title.clone(),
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

/// What `aeon dispatch` sends to the `aeon-dispatch` node. Aeon only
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
        if !task.contains("::") {
            return Err(format!(
                "task {task} names no project: write it as ID::PROJECT, for example T12::Website"
            ));
        }
        Task::from_value(&serde_json::json!({"id": task}))?;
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
    pub fn message(&self) -> Value {
        serde_json::json!({
            "kind": crate::discover::dispatch::KIND,
            "task": self.task,
            "cli": self.agent,
            "args": [],
            "brief": self.brief,
            "base": self.base,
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
