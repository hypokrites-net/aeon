// SPDX-License-Identifier: BSD-3-Clause
//! Launch one command and record its process tree.
//!
//! Windows places the command in a job object. Linux uses a cgroup v2 child
//! when the current cgroup is writable, and a process group otherwise. Timeout
//! and Ctrl-C (or SIGTERM) stop the tree: a graceful signal, a short wait, then
//! a kill. The command's exit code is the outcome's exit code.
#[cfg(target_os = "linux")]
pub(crate) use linux::{clock_ticks, page_bytes};
#[cfg(windows)]
pub(crate) use windows::{Commands, Os, sample_agents, started, system};

mod acceptance;
pub mod acts;
pub mod background;
mod book;
mod child;
pub(crate) mod condition;
pub mod control;
pub mod deep;
pub(crate) mod evaluate;
mod events;
pub mod explain;
pub(crate) mod held;
pub mod hibernate;
mod inbox;
mod log;
pub mod output;
pub mod pause;
pub mod record;
pub mod scrub;
pub mod slow;
mod tee;
pub mod watchdog;
use crate::names::agent_name;
use serde_json::{Value, json};
use watchdog::{Progress, Watchdog};
pub mod policy;
pub mod supervise;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(test)]
mod os_tests;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as host;
#[cfg(windows)]
use windows as host;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("aeon run supports Windows and Linux");

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

pub use acceptance::Acceptance;
use book::{Book, LiveProc, Sample, Track, observe, settle, sync, write_change, write_start};
pub use child::{
    Input, RunRequest, browser_process, check_noop_browser, child_command, child_env, noop_browser,
    opens_tui,
};
use child::{command_line, validate};
pub use events::{EventCollector, ExtensionEvent, FieldValue, Observation, ObservedProc};
use inbox::Inbox;
pub use log::{Summary, summarize};
use tee::{Mirror, Output, tee};

pub const SCHEMA: u32 = log::SCHEMA;
/// How long a graceful signal has before the tree is killed.
pub const GRACE: Duration = Duration::from_secs(30);

/// The same while Aeon's own window closes, which leaves it five seconds.
const CLOSING_GRACE: Duration = Duration::from_secs(2);

fn grace() -> Duration {
    match host::closing() {
        true => CLOSING_GRACE,
        false => GRACE,
    }
}
/// How often the job or cgroup is sampled for new and exited processes.
pub const SAMPLE_EVERY: Duration = Duration::from_millis(500);

static RUN_GATE: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub struct RunOutcome {
    pub spawn_failed: bool,
    pub first_output_ms: Option<u64>,
    pub stalled: bool,
    pub acceptance: Option<Acceptance>,
    pub exit_code: i32,
    pub timed_out: bool,
    pub stopped: bool,
    /// The child opened a full-screen terminal UI (seen in its output).
    pub tui: bool,
    /// A browser or URL opener appeared in the run's process tree (headless
    /// runs stop at once: the tripwire).
    pub browser: bool,
    /// The run was put to sleep ([`hibernate`]): its tree has ended, the run
    /// has not. It is neither stopped nor failed.
    pub asleep: bool,
}

/// Launch `req.program` and block until the tree has stopped.
///
/// One run at a time in this process: the console control handler is global.
pub fn execute(req: RunRequest, hooks: &mut dyn EventCollector) -> io::Result<RunOutcome> {
    execute_carried(req, hooks, None)
}

/// The same for the run of a task that Aeon was given: with what is carried
/// it can be put to sleep, and go on after one.
pub fn execute_carried(
    req: RunRequest,
    hooks: &mut dyn EventCollector,
    carried: Option<&hibernate::Carried>,
) -> io::Result<RunOutcome> {
    crate::rights::may_start()?;
    let cwd = std::env::current_dir()?;
    let state = crate::store::default_root();
    execute_at(
        req,
        &cwd,
        &state,
        Some(crate::agents::capture_usage),
        |req, evidence| execute_coder(req, hooks, &cwd, &state, evidence, carried),
    )
}

// Bench and book trials use private working directories and may substitute
// arbitrary commands for a named agent: what they use is no usage of it.
pub(crate) fn execute_in(
    req: RunRequest,
    hooks: &mut dyn EventCollector,
    cwd: &Path,
) -> io::Result<RunOutcome> {
    execute_at(req, cwd, cwd, None, |req, evidence| {
        execute_coder(req, hooks, cwd, cwd, evidence, None)
    })
}

type CaptureUsage = fn(&std::ffi::OsStr, &[&str]) -> Result<String, &'static str>;

fn execute_at(
    mut req: RunRequest,
    cwd: &Path,
    state: &Path,
    capture: Option<CaptureUsage>,
    coder: impl FnOnce(&RunRequest, &mut dyn FnMut(&mut Value)) -> io::Result<RunOutcome>,
) -> io::Result<RunOutcome> {
    validate(&req)?;
    policy::prepare(&mut req, cwd, state)?;
    let _gate = RUN_GATE.lock().unwrap_or_else(|err| err.into_inner());
    if agent_name(&req.agent) == "Gemini-AG" && crate::agents::third_party_model(&req.args) {
        req.agent = "Gemini-GPT".into();
    }
    acceptance::run(&req, cwd, &acceptance::Bash, || {
        let Some(capture) = capture else {
            return coder(&req, &mut |_| {});
        };
        let logs = cwd.join(&req.log_dir);
        crate::agents::with_usage(
            &agent_name(&req.agent),
            &req.run_id,
            state,
            &logs,
            |command| capture(&req.program, command),
            |evidence| coder(&req, evidence),
        )
    })
}

fn execute_coder(
    req: &RunRequest,
    hooks: &mut dyn EventCollector,
    cwd: &Path,
    state: &Path,
    evidence: &mut dyn FnMut(&mut Value),
    carried: Option<&hibernate::Carried>,
) -> io::Result<RunOutcome> {
    crate::secrets::learn_environment();
    let _stop = host::StopGuard::arm()?;
    let inbox = Inbox::new().open();
    let mut run = Run::open(req, hooks, cwd, state, evidence, inbox, carried)?;
    let mut ticket = pause::Ticket::new(state, req)?;
    if !run.may_start(&mut ticket)? {
        return run.never_started();
    }
    run.look_at_files();
    // That look can take time: a pause may have come during it.
    if !run.may_start(&mut ticket)? {
        return run.never_started();
    }
    let Some(mut live) = run.launch(&ticket)? else {
        return Ok(run.outcome);
    };
    // Its command runs, and its log and the board have it: whoever asked for a
    // run without a window can find it now. Is nobody there, it ends.
    let begun = background::ready(&req.run_id);
    let ended = begun.and_then(|()| run.follow(&mut live, &mut ticket));
    // Who asked for a sleep reads from the board whether this `aeon run`
    // still works on it: it stays there until what the task goes on from is
    // kept. Any other run leaves the board with its command.
    let _held = run.asleep.is_some().then_some(ticket);
    if let Err(e) = ended.and_then(|()| run.finish(&mut live)) {
        let _ = live.tree.kill();
        run.actions.exit_code = live.exit;
        let _ = run.actions.close_with(run.used() + run.elapsed());
        live.join();
        return Err(e);
    }
    drop(live);
    // A run that sleeps has no end to keep a record of.
    if run.outcome.asleep {
        return Ok(run.outcome);
    }
    run.files.after = watchdog::files(&run.workspace, &run.logs);
    run.save();
    Ok(run.outcome)
}

/// A run on its way to sleep: its tree was asked to end for that.
struct Asleep {
    plan: hibernate::Plan,
    until: Option<u64>,
    /// The commands that were stopped half-way.
    running: Vec<String>,
}

/// One run: what was asked, its logs and what is known of it.
struct Run<'a> {
    req: &'a RunRequest,
    hooks: &'a mut dyn EventCollector,
    cwd: &'a Path,
    state: &'a Path,
    /// Adds the usage of the provider to a row of the ledger.
    evidence: &'a mut dyn FnMut(&mut Value),
    workspace: PathBuf,
    logs: PathBuf,
    /// What a stop and a signal ask the run by.
    control: u64,
    inbox: Inbox,
    actions: log::ActionLog,
    files: record::Seen,
    dog: Watchdog,
    ctl: control::State,
    /// A signal asked for the end, or was one.
    stop_asked: bool,
    killed: bool,
    started: Instant,
    /// The same moment by the calendar.
    origin: SystemTime,
    /// When the worktree is looked at again, in ms since the start.
    next_scan: u64,
    output: Arc<Output>,
    outcome: RunOutcome,
    /// What the run of a task carries: with it the run can sleep, and go on
    /// after a sleep.
    carried: Option<&'a hibernate::Carried>,
    /// Its tree was ended for a sleep.
    asleep: Option<Asleep>,
    /// It was told why it stays awake; the request is still there.
    refused: bool,
    /// How long its outputs were when this `aeon run` began to add to them.
    grown: [u64; 2],
}

/// A woken run that ends this soon with a word that its session is not known
/// could not go on.
const GONE_WITHIN: u64 = 120_000;

/// The command while it runs.
struct Live {
    child: Child,
    tree: host::Tree,
    seen: BTreeMap<u32, Track>,
    /// The threads that copy its output.
    copies: Vec<JoinHandle<()>>,
    exit: Option<i32>,
}

impl Live {
    /// Wait until all it printed is in the logs.
    fn join(&mut self) {
        for copy in self.copies.drain(..) {
            let _ = copy.join();
        }
    }
}

impl watchdog::ProcessTree for Live {
    fn graceful(&mut self) {
        let _ = self.tree.graceful();
    }
    fn done(&mut self) -> io::Result<bool> {
        Ok(self.child.try_wait()?.is_some() && self.tree.sample()?.live.is_empty())
    }
    fn force(&mut self) -> io::Result<()> {
        self.tree.kill()
    }
    fn grace(&self) -> Duration {
        grace()
    }
}

impl<'a> Run<'a> {
    fn open(
        req: &'a RunRequest,
        hooks: &'a mut dyn EventCollector,
        cwd: &'a Path,
        state: &'a Path,
        evidence: &'a mut dyn FnMut(&mut Value),
        inbox: Inbox,
        carried: Option<&'a hibernate::Carried>,
    ) -> io::Result<Self> {
        let path = req.log_dir.join("actions.jsonl");
        let mut limits = req.limits;
        let actions = match carried.and_then(|c| c.woken.as_ref()) {
            // Its log goes on. Until this `aeon run` has said that it carries
            // the run, the log gets no end from it: the run sleeps on.
            Some(woken) => {
                limits = limits.after(woken.ran());
                let mut actions = log::ActionLog::append(&path, &req.run_id)?;
                actions.before = (woken.cpu_ms, woken.io_bytes);
                actions.peak_memory = woken.peak_memory;
                actions
            }
            None => log::ActionLog::create(&path, &req.run_id)?,
        };
        let started = Instant::now();
        Ok(Self {
            req,
            hooks,
            cwd,
            state,
            evidence,
            workspace: cwd.canonicalize()?,
            logs: req.log_dir.canonicalize()?,
            control: supervise::generation(),
            inbox,
            actions,
            files: record::Seen::default(),
            dog: Watchdog {
                limits,
                ..Watchdog::default()
            },
            ctl: control::State::default(),
            stop_asked: false,
            killed: false,
            started,
            origin: SystemTime::now(),
            next_scan: 60_000,
            output: Arc::new(Output::new(started)),
            outcome: RunOutcome::default(),
            carried,
            asleep: None,
            refused: false,
            grown: [0, 0],
        })
    }

    fn elapsed(&self) -> u64 {
        elapsed_ms(&self.started)
    }

    /// What a run that slept goes on from.
    fn woken(&self) -> Option<&'a hibernate::Woken> {
        self.carried.and_then(|c| c.woken.as_ref())
    }

    /// How long the run ran before its last sleep, its pauses included.
    fn used(&self) -> u64 {
        self.woken().map_or(0, |w| w.used_ms)
    }

    /// The first row of this `aeon run`: the start of the run, or that it goes
    /// on after a sleep. From that row on it sleeps no more.
    fn begin(&mut self, containment: &str, control: u64) -> io::Result<()> {
        let Some(woken) = self.woken() else {
            return write_start(&mut self.actions, self.req, self.cwd, containment, control);
        };
        book::write_woken(&mut self.actions, self.req, containment, control, woken)?;
        hibernate::forget(self.state, &self.req.run_id)?;
        self.hooks.woken();
        Ok(())
    }

    fn stamp(&self, ms: u64) -> String {
        log::timestamp(self.origin + Duration::from_millis(ms))
    }

    /// Add a row to the ledger of the run.
    fn record(&mut self, mut row: Value, ms: u64) -> io::Result<()> {
        row["ts"] = self.stamp(ms).into();
        row["run_id"] = self.req.run_id.clone().into();
        row["agent"] = self.req.agent.clone().into();
        row["task"] = self.req.task.clone().into();
        // It may ask a provider's program, which takes seconds.
        if !host::closing() {
            (self.evidence)(&mut row);
        }
        let mut ledger = File::options();
        let mut ledger = ledger
            .create(true)
            .append(true)
            .open(self.logs.join("ledger.jsonl"))?;
        ledger.write_all(format!("{row}\n").as_bytes())
    }

    fn save(&self) {
        let record = record::of(self.req, self.state, &self.outcome, &self.files);
        record::save(&self.logs, &record);
    }

    /// Wait while a pause holds the run; false when it was stopped meanwhile.
    fn may_start(&mut self, ticket: &mut pause::Ticket) -> io::Result<bool> {
        let (inbox, dir, control) = (&mut self.inbox, &self.req.log_dir, self.control);
        let run = &self.req.run_id;
        // One that a pause holds has begun for who asked for it. When nobody
        // is there any more to hear that, it ends.
        let stopped = || {
            background::ready(run).is_err()
                || host::stop_requested()
                || supervise::stop_requester(dir, control).is_some()
                || inbox.stop_asked()
        };
        let wait = || thread::sleep(Duration::from_millis(100));
        ticket.before_start(
            control,
            self.hooks,
            &mut self.actions,
            condition::clock,
            stopped,
            wait,
        )
    }

    /// The end of a run that was stopped while a pause held it: no command was
    /// started, and the log says so to the one who asked.
    fn never_started(mut self) -> io::Result<RunOutcome> {
        let by = supervise::stop_requester(&self.req.log_dir, self.control);
        // Only who names the run ends one that sleeps: an Aeon that is ended
        // while it waits to wake it, as when the computer shuts down, leaves
        // it asleep.
        if self.woken().is_some() && by.is_none() {
            return Err(io::Error::other(
                "ended before the task was woken: it sleeps on",
            ));
        }
        self.begin("none", self.control)?;
        if let Some(by) = by {
            supervise::write_stop(&mut self.actions, &by, "graceful")?;
        }
        self.actions.stopped = true;
        self.actions.close_with(self.used())?;
        self.outcome.stopped = true;
        // As a command that ended by TERM.
        self.outcome.exit_code = 128 + 15;
        self.save();
        Ok(self.outcome)
    }

    /// What the worktree holds before the command changes it.
    fn look_at_files(&mut self) {
        self.dog.previous.worktree = watchdog::fingerprint(&self.workspace, &self.logs);
        // What a run changed before it slept is change of the run.
        let kept = self.woken().and_then(|_| hibernate::files(&self.logs));
        self.files.before = kept.or_else(|| watchdog::files(&self.workspace, &self.logs));
        // A log folder used again: its old record is not this run's.
        let _ = std::fs::remove_file(self.logs.join(record::FILE));
    }

    /// Start the command. None when it cannot be started, which the outcome
    /// says.
    fn launch(&mut self, ticket: &pause::Ticket) -> io::Result<Option<Live>> {
        let req = self.req;
        let woken = self.woken();
        // What it printed before its sleep stays.
        let open = |name| output::Log::open(&self.logs.join(name), woken.is_some());
        let [out, err] = output::FILES.map(open);
        let (out, err) = (out?, err?);
        self.grown = [out.len(), err.len()];
        self.started = Instant::now();
        self.origin = SystemTime::now();
        self.output = Arc::new(Output::new(self.started));
        let limits = req.limits;
        if woken.is_none() {
            let start = json!({"event":"start","role":limits.role,"size":limits.size});
            self.record(start, 0)?;
        }
        let (mut cmd, _) = child_command(req, self.cwd, io::stdin().is_terminal());
        if req.stdin == Input::PromptFile {
            let prompt = req.prompt.as_ref();
            let prompt = prompt.ok_or_else(|| io::Error::other("missing stdin prompt"))?;
            cmd.stdin(File::open(prompt)?);
        }
        let launch = host::Launch::prepare(&req.run_id)?;
        launch.apply(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            // A run that cannot be woken has not failed: it sleeps on.
            Err(e) if woken.is_some() => {
                launch.abort();
                let why = format!("cannot start {}: {e}", req.program.display());
                return Err(io::Error::new(e.kind(), why));
            }
            Err(e) => {
                launch.abort();
                self.not_started(127, &e)?;
                let why = format!("cannot start {}: {e}", req.program.display());
                eprintln!("Aeon: {why}");
                self.outcome.spawn_failed = true;
                self.outcome.exit_code = 127;
                self.files.spawn_error = Some(why);
                self.save();
                return Ok(None);
            }
        };
        let output = &self.output;
        let out = child
            .stdout
            .take()
            .map(|from| tee(from, out, Mirror::Out, output.clone()));
        let err = child
            .stderr
            .take()
            .map(|from| tee(from, err, Mirror::Err, output.clone()));
        let copies = out.into_iter().chain(err);
        let tree = match launch.contain(&child) {
            Ok(tree) => tree,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                copies.for_each(|copy| _ = copy.join());
                if woken.is_some() {
                    return Err(e);
                }
                self.actions.exit_code = Some(1);
                self.not_started(1, &e)?;
                return Err(e);
            }
        };
        self.begin(tree.label(), self.control)?;
        if let Some(woken) = woken {
            let row = json!({"event":"woken","role":limits.role,"size":limits.size,
                "slept_s":woken.slept_ms / 1000,"session":woken.session});
            self.record(row, 0)?;
        }
        let root = tree.root();
        self.inbox.refuse([root].into());
        self.inbox.open_object(self.control);
        // The child cannot have left its number to another yet: it is not
        // reaped.
        let started = host::started(root);
        ticket.root(root, started)?;
        let own = LiveProc {
            pid: root,
            ppid: std::process::id(),
            started,
            command: command_line(req),
        };
        let mut seen = BTreeMap::new();
        for change in sync(&mut seen, &[own], root, None, &BTreeMap::new()) {
            write_change(&mut self.actions, &change)?;
        }
        Ok(Some(Live {
            child,
            tree,
            seen,
            copies: copies.collect(),
            exit: None,
        }))
    }

    fn not_started(&mut self, code: i32, why: &io::Error) -> io::Result<()> {
        write_start(&mut self.actions, self.req, self.cwd, "none", 0)?;
        self.actions.spawn_error = Some(why.to_string());
        let ms = self.elapsed();
        self.record(self.dog.end(code, ms), ms)?;
        self.actions.close_with(ms)
    }

    /// Watch the command until it ended by itself or was ended.
    fn follow(&mut self, live: &mut Live, ticket: &mut pause::Ticket) -> io::Result<()> {
        let mut next_sample = Instant::now();
        loop {
            self.answer(live, ticket)?;
            if live.exit.is_some() {
                return Ok(());
            }
            let (now, paused) = (self.elapsed(), self.ctl.paused());
            ticket.heartbeat(now, paused, &mut self.actions, io::stderr())?;
            if self.stop_if_due(live)? {
                return Ok(());
            }
            // A stopped tree cannot make progress. Leave directory walks and
            // process sampling idle until it resumes.
            if !self.ctl.paused() && Instant::now() >= next_sample {
                self.sample(live)?;
                let asked = Instant::now();
                let wait = || thread::sleep(Duration::from_millis(50));
                if self.dog.stop_if_stalled(live, || asked.elapsed(), wait)? {
                    live.child.wait()?;
                    self.outcome.stopped = true;
                    self.outcome.stalled = true;
                    live.exit = Some(-1);
                    return Ok(());
                }
                next_sample = Instant::now() + SAMPLE_EVERY;
            }
            if let Some(status) = live.child.try_wait()? {
                live.exit = Some(status_code(&status));
                return Ok(());
            }
            let wait = if self.ctl.paused() { 200 } else { 50 };
            thread::sleep(Duration::from_millis(wait));
        }
    }

    /// Do what the signals that came ask for.
    fn answer(&mut self, live: &mut Live, ticket: &pause::Ticket) -> io::Result<()> {
        // A transient state-dir failure must never kill a running tree.
        let asked = ticket.asked(self.ctl.paused(), condition::clock());
        let (pending, sleep) = asked.unwrap_or_default();
        let pending = pending.into_iter();
        for signal in pending.chain(self.inbox.take()) {
            let marker = signal.via == control::Via::Marker;
            if marker && let Some(status) = live.child.try_wait()? {
                live.exit = Some(status_code(&status));
                return Ok(());
            }
            let now = self.elapsed();
            let own = |pid| live.seen.contains_key(&pid);
            let (effect, mut row) = self.ctl.handle(&signal, &mut live.tree, own, now);
            self.stop_asked |= effect.stop;
            self.killed |= effect.killed;
            if effect.dump || effect.checkpoint {
                row["pids"] = live.seen.keys().copied().collect::<Vec<_>>().into();
                row["cpu_ms"] = self.actions.cpu().into();
                row["peak_memory"] = self.actions.peak_memory.into();
                row["last_output_ms"] = self.output.timestamp.load(Ordering::Relaxed).into();
                row["state"] = self.dog.state.name().into();
                row["paused"] = self.ctl.paused().into();
            }
            if effect.reload {
                let limits = reload(self.req, self.cwd, self.state);
                row["role"] = limits.role.into();
                row["size"] = limits.size.into();
                row["probation"] = limits.probation.into();
                self.dog.limits = match self.woken() {
                    Some(woken) => limits.after(woken.ran()),
                    None => limits,
                };
            }
            if let Some(d) = effect.resumed_after {
                self.files.resumed = true;
                self.dog.resume(d);
            }
            if let Some(paused) = effect.paused {
                self.hooks.paused(paused);
            }
            self.actions.line("signal", &json_fields(&row))?;
            if (marker || effect.paused.is_some())
                && let Err(e) = ticket.acknowledge(&signal, self.ctl.paused(), &row)
            {
                eprintln!("Aeon: cannot record pause state: {e}");
            }
        }
        // After the signals: a stop that came with the request to sleep wins.
        match sleep {
            None => self.refused = false,
            Some(hold) if !self.refused => {
                self.sleep(live, ticket, hold)?;
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// Someone asked for the run to end: it is not put to sleep instead.
    fn stopping(&self) -> bool {
        self.stop_asked
            || host::stop_requested()
            || supervise::stop_requester(&self.req.log_dir, self.control).is_some()
    }

    /// How this run could go on after a sleep; why not, in words that follow
    /// "it".
    fn plan(&self) -> Result<hibernate::Plan, String> {
        if self.carried.is_none() {
            return Err("is a trial run, which nothing would wake".into());
        }
        if self.stopping() {
            return Err("is being stopped".into());
        }
        // No secret is kept in a file: the check of the task is kept as it is.
        let accept = self.req.accept.as_deref();
        if accept.is_some_and(|check| crate::secrets::blank(check) != check) {
            return Err(
                "has a secret in the check of its task, and Aeon keeps none in a file".into(),
            );
        }
        let text = |s: &std::ffi::OsString| s.to_str().map(str::to_owned);
        let no_text = "has a command line that is no text";
        let program = text(&self.req.program).ok_or(no_text)?;
        let args: Option<Vec<_>> = self.req.args.iter().map(text).collect();
        let args = args.ok_or(no_text)?;
        // Nothing is stopped for a sleep that could not be kept.
        hibernate::ready(self.state)
            .map_err(|e| format!("could not be kept in the state folder ({e})"))?;
        let output = hibernate::output(&self.logs);
        let tools = hibernate::tools::TOOLS;
        hibernate::plan(&program, &args, &output, tools, &mut |tool| {
            hibernate::home_of(tool)
        })
    }

    /// Someone asked the run to sleep. When it can go on later, its tree is
    /// asked to end as for a stop; true when it has ended. A run that cannot
    /// go on stays as it is, and who asked is told why.
    fn sleep(
        &mut self,
        live: &mut Live,
        ticket: &pause::Ticket,
        hold: pause::Hold,
    ) -> io::Result<bool> {
        let plan = match self.plan() {
            Ok(plan) => plan,
            Err(why) => {
                self.refused = true;
                let row = json!({"outcome": "refused", "reason": why});
                self.actions.line("hibernate", &json_fields(&row))?;
                if let Err(e) = ticket.stay_awake(&why) {
                    eprintln!("Aeon: cannot answer a request to hibernate: {e}");
                }
                return Ok(false);
            }
        };
        if let Some(status) = live.child.try_wait()? {
            live.exit = Some(status_code(&status));
            return Ok(true);
        }
        // A frozen tree hears nothing until it goes on.
        let now = self.elapsed();
        if let Some(d) = self.ctl.thaw_for_stop(&mut live.tree, now) {
            self.dog.resume(d);
            self.hooks.paused(false);
        }
        // The builds that are stopped half-way are named when it goes on.
        let _ = observe(&mut self.book(live));
        let seen = live.seen.iter();
        let procs: Vec<_> = seen
            .map(|(pid, t)| (*pid, t.ppid, t.command.clone()))
            .collect();
        let running = hibernate::running(&procs, live.tree.root());
        let start = Instant::now();
        let asked = supervise::shutdown(
            live,
            &mut self.actions,
            Some("aeon hibernate"),
            || start.elapsed(),
            || thread::sleep(Duration::from_millis(50)),
        )?;
        live.exit = Some(status_code(&live.child.wait()?));
        // A command that had ended by itself has an end, and no sleep.
        if asked {
            self.asleep = Some(Asleep {
                plan,
                until: hold.until,
                running,
            });
        }
        Ok(true)
    }

    /// The tree has ended for a sleep: keep what it takes to go on, and say
    /// in the log that the run sleeps. It gets no end.
    fn fall_asleep(&mut self, asleep: Asleep) -> io::Result<()> {
        let ms = self.elapsed();
        let paused = self.ctl.paused_ms(ms);
        let before = self.woken();
        let task = self.carried.map(|c| c.a2a.clone()).unwrap_or_default();
        let logs = self.cwd.join(&self.req.log_dir);
        let mut s = hibernate::Sleeper::of(self.req, self.cwd, &logs, &asleep.plan, &task);
        // As the deadline of a run counts: its pauses are no time of it.
        let ran = ms.saturating_sub(paused);
        let left = |limit: Duration| (limit.as_millis() as u64).saturating_sub(ran);
        s.timeout_left_ms = self.req.timeout.map(left);
        s.used_ms = self.used() + ms;
        s.paused_ms = before.map_or(0, |w| w.paused_ms) + paused;
        s.cpu_ms = self.actions.cpu();
        s.peak_memory = self.actions.peak_memory;
        s.io_bytes = self.actions.io();
        s.place = before.map_or_else(|| log::epoch(self.origin), |w| w.place);
        s.since = condition::clock();
        s.until = asleep.until;
        s.sleeps = before.map_or(0, |w| w.sleeps) + 1;
        s.running = asleep.running;
        let row = json!({"event": "hibernated", "wall_s": s.used_ms / 1000,
            "active_s": s.ran() / 1000, "tool": s.tool, "session": s.session});
        self.record(row, ms)?;
        let mut fields = vec![
            log::field_str("tool", &s.tool),
            log::field_str("session", &s.session),
            log::field_u64("used_ms", s.used_ms),
            log::field_u64("paused_ms", s.paused_ms),
            log::field_strings("running", &s.running),
        ];
        if let Some(until) = s.until {
            fields.push(log::field_str("until", &log::stamp(until)));
        }
        // What it changed so far is change of the run, also after its sleep.
        if let Some(before) = &self.files.before
            && let Err(e) = hibernate::keep_files(&self.logs, before)
        {
            eprintln!("Aeon: the files from before the run are not kept: {e}");
        }
        // First what it goes on from, then the word that it sleeps: a run
        // that says so can be woken.
        hibernate::keep(self.state, s)?;
        self.actions.suspend(&log::join_fields(&fields))?;
        self.outcome.asleep = true;
        self.outcome.exit_code = hibernate::EXIT;
        self.outcome.first_output_ms = self.output.first.get().copied();
        Ok(())
    }

    /// The tree has ended for a sleep: true when the run sleeps now. What
    /// could not be kept cannot go on, and its command has ended all the
    /// same: that run is listed no more and ends as stopped, not as failed,
    /// with a word that the task needs a new start.
    fn kept_asleep(&mut self, asleep: Asleep) -> bool {
        let Err(e) = self.fall_asleep(asleep) else {
            return true;
        };
        let why = format!(
            "it was stopped to sleep, and could not be kept for that ({e}): the task needs a new start"
        );
        eprintln!("Aeon: {why}");
        let _ = hibernate::forget(self.state, &self.req.run_id);
        self.outcome.stopped = true;
        self.files.gone = Some(why);
        false
    }

    /// End the command when someone asked for it, its time is over or it
    /// opened what a headless run must not. True when it has ended.
    fn stop_if_due(&mut self, live: &mut Live) -> io::Result<bool> {
        let headless = self.req.stop_on_tui;
        self.outcome.browser |= headless && live.seen.values().any(|t| t.browser);
        let opened = self.outcome.browser || headless && self.output.tui.load(Ordering::Relaxed);
        let requester = supervise::stop_requester(&self.req.log_dir, self.control);
        let asked = requester.is_some() || host::stop_requested() || self.stop_asked;
        let stopping = asked || opened;
        let now = self.elapsed();
        if stopping && let Some(d) = self.ctl.thaw_for_stop(&mut live.tree, now) {
            self.dog.resume(d);
            self.hooks.paused(false);
        }
        let limit = self.req.timeout.map(|limit| limit.as_millis() as u64);
        let due = limit.is_some_and(|limit| self.ctl.deadline_reached(limit, self.elapsed()));
        if !stopping && !due {
            return Ok(false);
        }
        self.outcome.timed_out = !stopping;
        let start = Instant::now();
        let signalled = supervise::shutdown(
            live,
            &mut self.actions,
            requester.as_deref(),
            || start.elapsed(),
            || thread::sleep(Duration::from_millis(50)),
        )?;
        self.outcome.stopped = stopping && !opened && signalled;
        live.exit = Some(status_code(&live.child.wait()?));
        Ok(true)
    }

    fn book<'b>(&'b mut self, live: &'b mut Live) -> Book<'b> {
        Book {
            tree: &mut live.tree,
            seen: &mut live.seen,
            actions: &mut self.actions,
            hooks: self.hooks,
            run_id: &self.req.run_id,
            root_code: live.exit,
        }
    }

    /// Look at the processes and at the progress they make.
    fn sample(&mut self, live: &mut Live) -> io::Result<()> {
        let seen = observe(&mut self.book(live));
        self.inbox.refuse(live.seen.keys().copied().collect());
        seen?;
        self.output.calls.flush(&mut self.actions)?;
        let mut progress = Progress {
            cpu: self.actions.cpu_ms,
            output: self.output.bytes.load(Ordering::Relaxed),
            tokens: watchdog::tokens(&self.logs).unwrap_or(self.dog.previous.tokens),
            worktree: None,
        };
        if self.elapsed() >= self.next_scan {
            progress.worktree = watchdog::fingerprint(&self.workspace, &self.logs);
            self.next_scan = self.elapsed() + 60_000;
        }
        let now = self.elapsed();
        let agent = &self.req.agent;
        let changed = self.dog.sample(now, progress, agent, &self.output.window);
        let (state, last) = (self.dog.state.name(), self.stamp(self.dog.last));
        if changed {
            let note = json!({"event": "note", "state": state, "last_progress": last});
            self.record(note, now)?;
        }
        let row = format!(
            r#""cpu_ms":{},"peak_memory":{},"last_output_ms":{},"last_progress":"{last}","state":"{state}""#,
            self.actions.cpu(),
            self.actions.peak_memory,
            self.output.timestamp.load(Ordering::Relaxed),
        );
        self.actions.line("sample", &row)
    }

    /// The command has ended: end what it left behind and write the last rows.
    fn finish(&mut self, live: &mut Live) -> io::Result<()> {
        if self.ctl.paused() && !self.killed {
            // The command vanished while frozen. Release any surviving
            // children before the graceful shutdown and keep the loss out of
            // agent scores.
            self.files.lost = true;
            self.ctl.thaw_for_stop(&mut live.tree, self.elapsed());
            self.hooks.paused(false);
        }
        let mut book = self.book(live);
        observe(&mut book)?;
        settle(&mut book)?;
        live.join();
        self.output.calls.flush(&mut self.actions)?;
        if let Some(asleep) = self.asleep.take()
            && self.kept_asleep(asleep)
        {
            return Ok(());
        }

        let code = live.exit.unwrap_or(1);
        // A tree killed by QUIT or KILL was stopped on request.
        self.outcome.stopped |= self.killed;
        self.session_gone(code)?;
        self.outcome.exit_code = code;
        self.outcome.tui = self.output.tui.load(Ordering::Relaxed);
        self.outcome.first_output_ms = self.output.first.get().copied();
        self.actions.exit_code = Some(code);
        self.actions.timed_out = self.outcome.timed_out;
        self.actions.stopped = self.outcome.stopped;
        let ms = self.elapsed();
        // The end of a stalled run is told by the watchdog, even if its
        // shutdown was clean.
        let mut end = self.dog.end(code, ms);
        // The time before a sleep is time of the run; the sleep is none.
        let (used, paused) = self.woken().map_or((0, 0), |w| (w.used_ms, w.paused_ms));
        if let Some(woken) = self.woken() {
            let wall = end["wall_s"].as_u64().unwrap_or_default();
            end["wall_s"] = (wall + used / 1000).into();
            end["sleeps"] = woken.sleeps.into();
        }
        watchdog::active(&mut end, used + ms, paused + self.ctl.paused_ms(ms));
        self.files.stalled = end["reason"].as_str().map(str::to_owned);
        end["last_progress"] = self.stamp(self.dog.last).into();
        self.record(end, ms)?;
        let mut fields = vec![];
        if let Some(ms) = self.outcome.first_output_ms {
            fields.push(log::field_u64("first_output_ms", ms));
        }
        if let Some(n) = self.hooks.output_tokens() {
            fields.push(log::field_u64("output_tokens", n));
        }
        self.actions.line("output", &log::join_fields(&fields))?;
        self.actions.close_with(used + ms)
    }

    /// A woken run whose tool said at once that it does not know the session
    /// has not failed: it could not go on, and needs a new start.
    fn session_gone(&mut self, code: i32) -> io::Result<()> {
        let Some(woken) = self.woken() else {
            return Ok(());
        };
        let ended = code != 0 && !self.outcome.stopped && !self.outcome.timed_out;
        if !ended || self.elapsed() >= GONE_WITHIN {
            return Ok(());
        }
        let tools = hibernate::tools::TOOLS.iter();
        let said = hibernate::output_since(&self.logs, self.grown);
        if tools
            .filter(|t| t.name == woken.tool)
            .any(|t| t.says_gone(&said))
        {
            let why = hibernate::gone_line(&woken.tool, &woken.session);
            eprintln!("Aeon: {why}");
            supervise::write_stop(&mut self.actions, "aeon wake", "session_gone")?;
            self.outcome.stopped = true;
            self.files.gone = Some(why);
        }
        Ok(())
    }
}

/// A JSON object's fields, for `ActionLog::line`.
fn json_fields(row: &Value) -> String {
    let text = row.to_string();
    text.get(1..text.len().saturating_sub(1))
        .unwrap_or("")
        .to_owned()
}

/// USR2: the run's limits again, from its role and size and the current
/// probation policy.
fn reload(req: &RunRequest, cwd: &Path, state: &Path) -> watchdog::Limits {
    let mut limits =
        watchdog::Limits::lookup(req.limits.role, req.limits.size).unwrap_or(req.limits);
    match policy::probation(req, cwd, state) {
        Ok(on) => limits.probation = on,
        // A policy that cannot be read keeps the limits the run has.
        Err(_) => return req.limits,
    }
    limits
}

impl control::Tree for host::Tree {
    fn pause(&mut self) -> io::Result<&'static str> {
        host::Tree::pause(self)
    }
    fn resume(&mut self) -> io::Result<&'static str> {
        host::Tree::resume(self)
    }
    fn kill(&mut self) -> io::Result<()> {
        host::Tree::kill(self)
    }
}

fn elapsed_ms(started: &Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

fn status_code(status: &ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::child::tests::req;
    use super::*;

    #[test]
    fn dispatch_probes_the_planning_database_even_on_coder_error() {
        let root = crate::scratch::test_dir("dispatch");
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mut request = req(Input::Piped);
        request.log_dir = root.join("logs/day/task/aeon/r");
        request.agent = "Grok CLI".into();
        request.program = "grok.exe".into();
        let result = execute_at(
            request,
            &work,
            &root,
            Some(|program, command| {
                assert_eq!(program, "grok.exe");
                assert_eq!(command, ["grok", "usage", "--json"]);
                Ok(r#"{"status":"ok","period":"weekly","usedPercent":21,"resetsAt":"2026-12-21T00:42:00-08:00"}"#.into())
            }),
            |_, _| {
                // A clock that steps back, as in WSL, puts the reading after now.
                let later = crate::clock::now() + chrono::Duration::hours(1);
                let rows = crate::ledger::quota::read_at(&root, later);
                assert_eq!(
                    rows[0].resets_at.as_deref(),
                    Some("2026-12-21T08:42:00.000000000Z")
                );
                Err(io::Error::other("coder unavailable"))
            },
        );
        assert!(matches!(result, Err(e) if e.to_string() == "coder unavailable"));
        assert!(!crate::store::ledger_db(&work).exists());
        let db = rusqlite::Connection::open(crate::store::ledger_db(&root)).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM quota WHERE agent='Grok' AND used_pct=21",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
