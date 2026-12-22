// SPDX-License-Identifier: BSD-3-Clause
//! Launch one command and record its process tree.
//!
//! Windows places the command in a job object. Linux uses a cgroup v2 child
//! when the current cgroup is writable, and a process group otherwise. Timeout
//! and Ctrl-C (or SIGTERM) stop the tree: a graceful signal, a short wait, then
//! a kill. The command's exit code is the outcome's exit code.
#[cfg(target_os = "linux")]
pub(crate) use linux::clock_ticks;
#[cfg(windows)]
pub(crate) use windows::sample_agents;

mod acceptance;
pub mod control;
pub mod deep;
mod log;
pub mod watchdog;
use serde_json::json;
use watchdog::{Progress, Watchdog};
pub mod policy;
#[path = "run/supervise.rs"]
pub mod stream;

pub mod supervise {
    use super::{policy, stream};
    use std::{io, path::Path};
    pub(super) use stream::generation;
    #[cfg(test)]
    pub(super) use stream::request_path;

    #[derive(Debug)]
    pub enum Command {
        Runs,
        Watch,
        Stop(String),
        /// A control signal to a run: TERM, INT and HUP stop it (object and
        /// stop file); the others go to its object only.
        Signal(String, crate::signals::Signal),
    }

    /// The signals `aeon signal` sends, by name (`SIG` optional).
    pub fn control_signal(name: &str) -> Option<crate::signals::Signal> {
        crate::signals::by_name(name).filter(|s| super::control::accepted(*s))
    }

    /// A single positional run ID accepted by `aeon stop`.
    pub fn valid_stop_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 256
            && !id.starts_with("--")
            && !id.chars().any(char::is_control)
    }

    impl Command {
        pub fn execute(&self, root: &Path, config: Option<&Path>) -> io::Result<()> {
            match self {
                Self::Runs => policy::runs(root, config, io::stdout().lock()),
                Self::Watch => stream::Command::Watch.execute(root, config),
                Self::Stop(id) => stream::Command::Stop(id.clone()).execute(root, config),
                Self::Signal(id, s) => {
                    stream::Command::Signal(id.clone(), *s).execute(root, config)
                }
            }
        }
    }
}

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

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::IsTerminal;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use acceptance::Acceptance;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    inner: log::Summary,
    pub reason: Option<String>,
}

impl std::ops::Deref for Summary {
    type Target = log::Summary;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl Summary {
    pub fn to_json(&self) -> String {
        let mut text = self.inner.to_json();
        if let Some(reason) = &self.reason {
            text.pop();
            text.push(',');
            text.push_str(&log::field_str("reason", reason));
            text.push('}');
        }
        text
    }
}

pub const SCHEMA: u32 = log::SCHEMA;
/// How long a graceful signal has before the tree is killed.
pub const GRACE: Duration = Duration::from_secs(30);
/// How often the job or cgroup is sampled for new and exited processes.
pub const SAMPLE_EVERY: Duration = Duration::from_millis(500);

static RUN_GATE: Mutex<()> = Mutex::new(());

/// What `aeon run` was asked to launch.
#[derive(Debug)]
pub struct RunRequest {
    pub agent: String,
    pub task: String,
    pub run_id: String,
    pub log_dir: PathBuf,
    pub prompt: Option<PathBuf>,
    pub accept: Option<String>,
    pub limits: watchdog::Limits,
    pub timeout: Option<Duration>,
    pub program: OsString,
    pub args: Vec<OsString>,
    /// Added to [`log::DEFAULT_ERROR_PATTERNS`]. An empty list keeps the defaults.
    pub error_patterns: Vec<String>,
    /// Where the child's stdin comes from.
    pub stdin: Input,
    /// End the run as soon as the child opens a full-screen terminal UI
    /// (headless callers: bench and tune), instead of waiting for the timeout.
    pub stop_on_tui: bool,
}

/// The child's stdin. Never the owner's terminal: an agent CLI that sees a TTY
/// may open its TUI or wait on a prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A bench prompt too long to pass on the command line.
    PromptFile,
    /// The null device (bench, tune).
    Null,
    /// aeon's own stdin when it is a pipe or file (a dispatch script piping
    /// the prompt, e.g. `codex exec -`); the null device when it is a terminal.
    Piped,
}

impl Input {
    /// Whether the child gets aeon's own stdin, given whether that is a terminal.
    pub fn inherits(self, parent_is_terminal: bool) -> bool {
        self == Input::Piped && !parent_is_terminal
    }
}

/// Byte sequences that switch a terminal to the alternate screen: a full-screen TUI.
const TUI_SEQUENCES: [&[u8]; 3] = [b"\x1b[?1049h", b"\x1b[?1047h", b"\x1b[?47h"];

/// Whether a process command line is a browser or URL opener (the
/// tripwire of headless runs).
pub fn browser_process(command: &str) -> bool {
    let c = command.to_lowercase().replace('\\', "/");
    let first = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => c.split_whitespace().next().unwrap_or(""),
    };
    let exe = first
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_end_matches(".exe")
        .to_owned();
    matches!(
        exe.as_str(),
        "chrome"
            | "msedge"
            | "firefox"
            | "brave"
            | "opera"
            | "iexplore"
            | "explorer"
            | "xdg-open"
            | "open"
            | "wslview"
            | "sensible-browser"
            | "x-www-browser"
            | "gnome-open"
            | "kde-open"
    ) || (exe == "rundll32" && c.contains("url.dll"))
        || (exe == "cmd" && c.contains("start "))
        || (exe == "powershell" || exe == "pwsh") && c.contains("start-process")
}

/// Whether `bytes` holds a TUI start sequence.
pub fn opens_tui(bytes: &[u8]) -> bool {
    TUI_SEQUENCES
        .iter()
        .any(|seq| bytes.windows(seq.len()).any(|w| w == *seq))
}

/// The environment every agent child gets so nothing opens the owner's browser:
/// `BROWSER`/`GH_BROWSER` name one no-op program (Python 3.12 takes the whole
/// value as the program name), and on Unix the display variables are removed so
/// xdg-open/wslview fall back to `$BROWSER`. Set (Some) or removed (None).
/// Windows `start`/ShellExecute and macOS `open` have no environment switch;
/// headless flags and stdin from the null device are the guard there.
pub fn child_env() -> Vec<(&'static str, Option<&'static str>)> {
    let noop = if cfg!(windows) {
        r"C:\Program Files\Git\usr\bin\true.exe"
    } else {
        "true"
    };
    let mut env = vec![
        ("BROWSER", Some(noop)),
        ("GH_BROWSER", Some(noop)),
        // Python CLIs (aider) print UTF-8 glyphs; a cp1252 console crashes them.
        ("PYTHONUTF8", Some("1")),
        ("PYTHONIOENCODING", Some("utf-8")),
    ];
    if cfg!(unix) {
        env.extend([("DISPLAY", None), ("WAYLAND_DISPLAY", None)]);
    }
    env
}

/// The no-op program [`child_env`] names as the browser, as a path to check.
pub fn noop_browser() -> &'static Path {
    Path::new(if cfg!(windows) {
        r"C:\Program Files\Git\usr\bin\true.exe"
    } else {
        "/usr/bin/true"
    })
}

/// Refuse a headless launch when the no-op browser is missing: without it
/// Python's `webbrowser` falls through to the system's default browser.
pub fn check_noop_browser(noop: &Path) -> io::Result<()> {
    if noop.is_file() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "the no-op browser {} is missing; a child could open the owner's browser, so nothing is launched",
                noop.display()
            ),
        ))
    }
}

/// The child command, before host containment: piped output, stdin per
/// [`Input`], and [`child_env`]. Returns the command and whether stdin is inherited.
pub fn child_command(req: &RunRequest, cwd: &Path, parent_is_terminal: bool) -> (Command, bool) {
    let mut cmd = Command::new(&req.program);
    let inherit = req.stdin.inherits(parent_is_terminal);
    cmd.args(&req.args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if inherit {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    for (key, value) in child_env() {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    // The task, where the OS shows it: the child's environment block.
    cmd.env("AEON_TASK", &req.task);
    (cmd, inherit)
}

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
}

struct LiveProc {
    pid: u32,
    ppid: u32,
    command: String,
}

struct Sample {
    live: Vec<LiveProc>,
    exits: BTreeMap<u32, i32>,
    cpu_ms: u64,
    peak_memory: u64,
    io_bytes: u64,
}

/// A process in the tree at one sample, passed to collectors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedProc {
    pub pid: u32,
    pub ppid: u32,
    pub command: String,
}

/// The tree at one sample. Collectors must not assume a process is still alive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub run_id: String,
    pub processes: Vec<ObservedProc>,
}

/// A JSON value a collector may attach to an extension event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    Str(String),
}

/// One extra action. `kind` is `file`, `net`, `model_call`, or a later name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionEvent {
    pub kind: String,
    pub fields: Vec<(String, FieldValue)>,
}

impl ExtensionEvent {
    pub fn model_call(model: impl Into<String>, failed: bool, detail: impl Into<String>) -> Self {
        Self {
            kind: "model_call".into(),
            fields: vec![
                ("model".into(), FieldValue::Str(model.into())),
                ("failed".into(), FieldValue::Bool(failed)),
                ("detail".into(), FieldValue::Str(detail.into())),
            ],
        }
    }

    /// Schema 1 file event.
    pub fn file_event(pid: u32, op: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            kind: "file".into(),
            fields: vec![
                ("pid".into(), FieldValue::U64(u64::from(pid))),
                ("op".into(), FieldValue::Str(op.into())),
                ("path".into(), FieldValue::Str(path.into())),
            ],
        }
    }

    /// Schema 1 network event.
    pub fn net_event(pid: u32, proto: impl Into<String>, remote: impl Into<String>) -> Self {
        Self {
            kind: "net".into(),
            fields: vec![
                ("pid".into(), FieldValue::U64(u64::from(pid))),
                ("proto".into(), FieldValue::Str(proto.into())),
                ("remote".into(), FieldValue::Str(remote.into())),
            ],
        }
    }
}

/// Called on each sample. Return events to append to `actions.jsonl`.
///
/// A1-DEEP collectors use this to add `file` and `net` events. A model adapter
/// uses [`ExtensionEvent::model_call`]. The default collector adds nothing.
pub trait EventCollector {
    /// The run was paused (true) or resumed (false) by a control signal.
    fn paused(&mut self, _paused: bool) {}

    /// Final adapter count, when available after the process exits.
    fn output_tokens(&self) -> Option<u64> {
        None
    }

    fn poll(&mut self, observation: &Observation) -> Vec<ExtensionEvent>;
}

impl EventCollector for () {
    fn poll(&mut self, _: &Observation) -> Vec<ExtensionEvent> {
        Vec::new()
    }
}

struct Track {
    command: String,
    ppid: u32,
}

enum ChangeKind {
    Start,
    Exit,
}

struct ProcChange {
    kind: ChangeKind,
    pid: u32,
    ppid: u32,
    command: String,
    exit_code: Option<i32>,
}

/// Launch `req.program` and block until the tree has stopped.
///
/// One run at a time in this process: the console control handler is global.
pub fn execute(req: RunRequest, hooks: &mut dyn EventCollector) -> io::Result<RunOutcome> {
    let cwd = std::env::current_dir()?;
    execute_at(
        req,
        &cwd,
        &crate::store::default_root(),
        Some(crate::agents::capture_usage),
        |req, evidence| execute_coder(req, hooks, &cwd, &crate::store::default_root(), evidence),
    )
}

// Bench and book trials use private working directories and may substitute
// arbitrary commands for a named agent. They aren't planning dispatches.
pub(crate) fn execute_in(
    req: RunRequest,
    hooks: &mut dyn EventCollector,
    cwd: &Path,
) -> io::Result<RunOutcome> {
    execute_at(req, cwd, cwd, None, |req, evidence| {
        execute_coder(req, hooks, cwd, cwd, evidence)
    })
}

type CaptureUsage = fn(&std::ffi::OsStr, &[&str]) -> Result<String, &'static str>;

fn execute_at(
    mut req: RunRequest,
    cwd: &Path,
    state: &Path,
    capture: Option<CaptureUsage>,
    coder: impl FnOnce(&RunRequest, &mut dyn FnMut(&mut serde_json::Value)) -> io::Result<RunOutcome>,
) -> io::Result<RunOutcome> {
    validate(&req)?;
    policy::prepare(&mut req, cwd, state)?;
    let _gate = RUN_GATE.lock().unwrap_or_else(|err| err.into_inner());
    if crate::report::hourly::agent_name(&req.agent) == "Gemini-AG"
        && crate::agents::third_party_model(&req.args)
    {
        req.agent = "Gemini-GPT".into();
    }
    acceptance::run(&req, cwd, &acceptance::Bash, || {
        let Some(capture) = capture else {
            return coder(&req, &mut |_| {});
        };
        let logs = cwd.join(&req.log_dir);
        crate::agents::with_usage(
            &crate::report::hourly::agent_name(&req.agent),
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
    evidence: &mut dyn FnMut(&mut serde_json::Value),
) -> io::Result<RunOutcome> {
    host::clear_stop();
    let _stop = host::StopGuard::arm()?;
    // Aeon as a liminal-net process: control signals arrive here, by its
    // pid node (the node network on Windows; on Linux the StopGuard's
    // handlers) and, once the run has its control, by its run object.
    let (net_tx, net_rx) = std::sync::mpsc::channel::<control::Request>();
    let pid_tx = net_tx.clone();
    let net = crate::signals::client().and_then(|client| {
        crate::signals::Listener::start(client, std::process::id(), move |f| {
            let _ = pid_tx.send(control::Request::from_fire(&f, control::Via::Pid));
        })
    });
    let net_ok = match &net {
        Ok(_) => true,
        Err(e) => {
            crate::signals::fallback_notice(e);
            false
        }
    };
    let _net = net.ok();
    let mut net_stop = false;
    let mut ctl = control::State::default();
    let mut killed = false;

    let mut actions = log::ActionLog::create(&req.log_dir.join("actions.jsonl"), &req.run_id)?;
    let stdout_path = req.log_dir.join("stdout.log");
    let stderr_path = req.log_dir.join("stderr.log");
    File::create(&stdout_path)?;
    File::create(&stderr_path)?;

    let patterns = log::resolve_patterns(&req.error_patterns);
    let logs = req.log_dir.canonicalize()?;
    let workspace = cwd.canonicalize()?;
    let mut dog = Watchdog {
        limits: req.limits,
        ..Watchdog::default()
    };
    dog.previous.worktree = watchdog::fingerprint(&workspace, &logs);
    let mut scan_at = 60_000;
    let ledger_path = logs.join("ledger.jsonl");
    let mut ledger = File::options()
        .create(true)
        .append(true)
        .open(ledger_path)?;
    let started = Instant::now();
    let origin = std::time::SystemTime::now();
    let stamp = |ms| log::timestamp(origin + Duration::from_millis(ms));
    let mut record = |mut row: serde_json::Value, ms: u64| -> io::Result<()> {
        row["ts"] = stamp(ms).into();
        row["run_id"] = req.run_id.clone().into();
        row["agent"] = req.agent.clone().into();
        row["task"] = req.task.clone().into();
        evidence(&mut row);
        ledger.write_all(format!("{row}\n").as_bytes())
    };
    record(
        json!({"event":"start","role":req.limits.role,"size":req.limits.size}),
        0,
    )?;
    let (mut cmd, _) = child_command(req, cwd, io::stdin().is_terminal());
    if req.stdin == Input::PromptFile {
        let path = req
            .prompt
            .as_ref()
            .ok_or_else(|| io::Error::other("missing stdin prompt"))?;
        cmd.stdin(std::fs::File::open(path)?);
    }
    let launch = host::Launch::prepare(&req.run_id)?;
    launch.apply(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            launch.abort();
            write_start(&mut actions, req, &patterns, cwd, "none", 0)?;
            actions.spawn_error = Some(err.to_string());
            actions.close_with(elapsed_ms(&started))?;
            record(dog.end(127, elapsed_ms(&started)), elapsed_ms(&started))?;
            eprintln!("Aeon: cannot start command: {err}");
            return Ok(RunOutcome {
                spawn_failed: true,
                first_output_ms: None,
                stalled: false,
                acceptance: None,
                exit_code: 127,
                timed_out: false,
                stopped: false,
                tui: false,
                browser: false,
            });
        }
    };

    let child_out = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout pipe"))?;
    let child_err = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr pipe"))?;
    let last_output = Arc::new(Output {
        calls: log::ModelCalls::default(),
        window: Mutex::default(),
        started,
        bytes: AtomicU64::new(0),
        timestamp: AtomicU64::new(0),
        first: Default::default(),
        tui: AtomicBool::new(false),
    });
    let out_thread = tee(
        child_out,
        File::create(&stdout_path)?,
        Mirror::Out,
        last_output.clone(),
    );
    let err_thread = tee(
        child_err,
        File::create(&stderr_path)?,
        Mirror::Err,
        last_output.clone(),
    );

    let mut tree = match launch.contain(&child) {
        Ok(tree) => tree,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            join_tee(out_thread, err_thread);
            write_start(&mut actions, req, &patterns, cwd, "none", 0)?;
            actions.spawn_error = Some(err.to_string());
            actions.exit_code = Some(1);
            record(dog.end(1, elapsed_ms(&started)), elapsed_ms(&started))?;
            actions.close_with(elapsed_ms(&started))?;
            return Err(err);
        }
    };

    let control = supervise::generation();
    write_start(&mut actions, req, &patterns, cwd, tree.label(), control)?;
    // The run's own tree, as last observed: the object refuses its senders.
    let inside = Arc::new(Mutex::new(BTreeSet::from([tree.root()])));
    // The run object: every control signal, with its sender, on every OS.
    let _object = if net_ok {
        let tx = net_tx.clone();
        let tree_pids = inside.clone();
        crate::signals::client()
            .and_then(|client| {
                crate::signals::Listener::object(
                    client,
                    &control::object_name(control),
                    move |f| {
                        let pids = tree_pids.lock().unwrap_or_else(|e| e.into_inner());
                        control::admit(f.signal, f.sender, |p| pids.contains(&p))
                    },
                    move |f| {
                        let _ = tx.send(control::Request::from_fire(&f, control::Via::Object));
                    },
                )
            })
            .map_err(|e| crate::signals::fallback_notice(&e))
            .ok()
    } else {
        None
    };
    drop(net_tx);
    let root = tree.root();
    let root_cmd = command_line(req);
    let mut seen = BTreeMap::from([(
        root,
        Track {
            command: root_cmd.clone(),
            ppid: std::process::id(),
        },
    )]);
    write_change(
        &mut actions,
        &ProcChange {
            kind: ChangeKind::Start,
            pid: root,
            ppid: std::process::id(),
            command: root_cmd,
            exit_code: None,
        },
    )?;

    let limit_ms = req.timeout.map(|limit| limit.as_millis() as u64);
    let mut next_sample = Instant::now();
    let mut exit_code = None;
    let mut timed_out = false;
    let mut stopped = false;
    let mut stalled = false;
    let mut browser = false;

    loop {
        let requester = stream::stop_requester(&req.log_dir, control);
        if req.stop_on_tui && seen.values().any(|t| browser_process(&t.command)) {
            browser = true;
        }
        let tui_stop = req.stop_on_tui && (last_output.tui.load(Ordering::Relaxed) || browser);
        #[cfg(target_os = "linux")]
        let received: Vec<control::Request> = host::take_received()
            .into_iter()
            .map(|(signal, pid)| control::Request {
                signal,
                via: control::Via::Os,
                sender_pid: pid,
                sender_node: None,
                id: None,
                value: None,
            })
            .collect();
        #[cfg(not(target_os = "linux"))]
        let received: Vec<control::Request> = Vec::new();
        for signal in received.into_iter().chain(net_rx.try_iter()) {
            let now = elapsed_ms(&started);
            let (effect, mut row) = ctl.handle(&signal, &mut tree, |p| seen.contains_key(&p), now);
            net_stop |= effect.stop;
            killed |= effect.killed;
            if effect.dump || effect.checkpoint {
                row["pids"] = seen.keys().copied().collect::<Vec<_>>().into();
                row["cpu_ms"] = actions.cpu_ms.into();
                row["peak_memory"] = actions.peak_memory.into();
                row["last_output_ms"] = last_output.timestamp.load(Ordering::Relaxed).into();
                row["state"] = dog.state.name().into();
                row["paused"] = ctl.paused().into();
            }
            if effect.reload {
                dog.limits = reload(req, cwd, state);
                row["role"] = dog.limits.role.into();
                row["size"] = dog.limits.size.into();
                row["probation"] = dog.limits.probation.into();
            }
            if let Some(d) = effect.resumed_after {
                dog.resume(d);
            }
            if let Some(paused) = effect.paused {
                hooks.paused(paused);
            }
            actions.line("signal", &json_fields(&row))?;
        }
        let stopping = requester.is_some() || host::stop_requested() || tui_stop || net_stop;
        if stopping && let Some(d) = ctl.thaw_for_stop(&mut tree, elapsed_ms(&started)) {
            dog.resume(d);
            hooks.paused(false);
        }
        let due = limit_ms.is_some_and(|limit| ctl.deadline_reached(limit, elapsed_ms(&started)));
        if stopping || due {
            timed_out = !stopping;
            let start = Instant::now();
            let signalled = stream::shutdown(
                &mut OwnedTree {
                    tree: &mut tree,
                    child: &mut child,
                },
                &mut actions,
                requester.as_deref(),
                || start.elapsed(),
                || thread::sleep(Duration::from_millis(50)),
            )?;
            stopped = stopping && !tui_stop && signalled;
            exit_code = Some(status_code(&child.wait()?));
            break;
        }
        if Instant::now() >= next_sample {
            let sampled = observe(&mut Book {
                tree: &mut tree,
                seen: &mut seen,
                actions: &mut actions,
                hooks,
                run_id: &req.run_id,
                root_code: exit_code,
            });
            *inside.lock().unwrap_or_else(|e| e.into_inner()) = seen.keys().copied().collect();
            let sampled = sampled.and_then(|()| {
                last_output.calls.flush(&mut actions)?;
                let mut progress = Progress {
                    cpu: actions.cpu_ms,
                    output: last_output.bytes.load(Ordering::Relaxed),
                    tokens: watchdog::tokens(&logs).unwrap_or(dog.previous.tokens),
                    worktree: None,
                };
                if elapsed_ms(&started) >= scan_at {
                    progress.worktree = watchdog::fingerprint(&workspace, &logs);
                    scan_at = elapsed_ms(&started) + 60_000;
                }
                let now = elapsed_ms(&started);
                // Paused: the watchdog's clocks stand still.
                if !ctl.paused() && dog.sample(now, progress, &req.agent, &last_output.window) {
                    let note = json!({
                        "event": "note",
                        "state": dog.state.name(),
                        "last_progress": stamp(dog.last)
                    });
                    record(note, now)?;
                }
                actions.line(
                    "sample",
                    &format!(
                        r#""cpu_ms":{},"peak_memory":{},"last_output_ms":{},"last_progress":"{}","state":"{}""#,
                        actions.cpu_ms,
                        actions.peak_memory,
                        last_output.timestamp.load(Ordering::Relaxed),
                        stamp(dog.last),
                        dog.state.name()
                    ),
                )
            });
            if let Err(err) = sampled {
                let _ = tree.kill();
                actions.exit_code = exit_code;
                actions.close_with(elapsed_ms(&started))?;
                join_tee(out_thread, err_thread);
                return Err(err);
            }
            let stopping = Instant::now();
            if !ctl.paused()
                && dog.stop_if_stalled(
                    &mut OwnedTree {
                        tree: &mut tree,
                        child: &mut child,
                    },
                    || stopping.elapsed(),
                    || thread::sleep(Duration::from_millis(50)),
                )?
            {
                stopped = true;
                child.wait()?;
                stalled = true;
                exit_code = Some(-1);
                break;
            }
            next_sample = Instant::now() + SAMPLE_EVERY;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = Some(status_code(&status));
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(err) => {
                let _ = tree.kill();
                actions.exit_code = exit_code;
                actions.close_with(elapsed_ms(&started))?;
                join_tee(out_thread, err_thread);
                return Err(err);
            }
        }
    }

    {
        let mut book = Book {
            tree: &mut tree,
            seen: &mut seen,
            actions: &mut actions,
            hooks,
            run_id: &req.run_id,
            root_code: exit_code,
        };
        observe(&mut book)?;
        settle(&mut book)?;
    }
    join_tee(out_thread, err_thread);
    last_output.calls.flush(&mut actions)?;

    actions.exit_code = exit_code.or(Some(1));
    actions.timed_out = timed_out;
    // A tree killed by QUIT or KILL was stopped on request.
    stopped |= killed;
    actions.stopped = stopped;
    // A watchdog stop overrides the child status, even if shutdown was clean.
    let code = actions.exit_code.unwrap_or(1);
    let elapsed = elapsed_ms(&started);
    let mut end = dog.end(code, elapsed);
    end["last_progress"] = stamp(dog.last).into();
    record(end, elapsed)?;
    let first_output_ms = last_output.first.get().copied();
    let mut fields = vec![];
    if let Some(ms) = first_output_ms {
        fields.push(log::field_u64("first_output_ms", ms));
    }
    if let Some(n) = hooks.output_tokens() {
        fields.push(log::field_u64("output_tokens", n));
    }
    actions.line("output", &log::join_fields(&fields))?;
    actions.close_with(elapsed)?;
    drop(tree);
    Ok(RunOutcome {
        spawn_failed: false,
        first_output_ms,
        stalled,
        acceptance: None,
        exit_code: code,
        timed_out,
        stopped,
        tui: last_output.tui.load(Ordering::Relaxed),
        browser,
    })
}

/// Read the action and output logs, plus the watchdog's final ledger record.
pub fn summarize(dir: &Path, extra_patterns: &[String]) -> io::Result<Summary> {
    let inner = log::summarize(dir, extra_patterns)?;
    let reason = if inner.exit_code == Some(-1) {
        end_reason(dir, &inner.run_id)
    } else {
        None
    };
    Ok(Summary { inner, reason })
}

fn end_reason(dir: &Path, run_id: &str) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let path = dir.join("ledger.jsonl");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let offset = file.metadata().ok()?.len().saturating_sub(8192);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut tail = Vec::new();
    file.take(8192).read_to_end(&mut tail).ok()?;
    let last = tail.rsplit(|b| *b == b'\n').find(|s| !s.is_empty())?;
    let row: serde_json::Value = serde_json::from_slice(last).ok()?;
    if row["run_id"] == run_id && row["event"] == "end" && row["exit"] == -1 {
        return Some(row["reason"].as_str()?.to_owned());
    }
    None
}

/// A JSON object's fields, for `ActionLog::line`.
fn json_fields(row: &serde_json::Value) -> String {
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

struct Book<'a> {
    tree: &'a mut host::Tree,
    seen: &'a mut BTreeMap<u32, Track>,
    actions: &'a mut log::ActionLog,
    hooks: &'a mut dyn EventCollector,
    run_id: &'a str,
    root_code: Option<i32>,
}

fn settle(book: &mut Book<'_>) -> io::Result<()> {
    let root = book.tree.root();
    if book.seen.keys().any(|pid| *pid != root) {
        let _ = book.tree.graceful();
        let until = Instant::now() + GRACE;
        while Instant::now() < until && book.seen.keys().any(|pid| *pid != root) {
            thread::sleep(Duration::from_millis(50));
            observe(book)?;
        }
        let _ = book.tree.kill();
        thread::sleep(Duration::from_millis(50));
        observe(book)?;
    }
    if book.seen.contains_key(&root) {
        let ppid = book.seen.get(&root).map(|track| track.ppid).unwrap_or(0);
        let command = book
            .seen
            .get(&root)
            .map(|track| track.command.clone())
            .unwrap_or_default();
        write_change(
            book.actions,
            &ProcChange {
                kind: ChangeKind::Exit,
                pid: root,
                ppid,
                command,
                exit_code: book.root_code,
            },
        )?;
        book.seen.remove(&root);
    }
    Ok(())
}

struct OwnedTree<'a> {
    tree: &'a mut host::Tree,
    child: &'a mut Child,
}
impl watchdog::ProcessTree for OwnedTree<'_> {
    fn graceful(&mut self) {
        let _ = self.tree.graceful();
    }
    fn done(&mut self) -> io::Result<bool> {
        Ok(self.child.try_wait()?.is_some() && self.tree.sample()?.live.is_empty())
    }
    fn force(&mut self) -> io::Result<()> {
        self.tree.kill()
    }
}

fn observe(book: &mut Book<'_>) -> io::Result<()> {
    let sample = book.tree.sample()?;
    book.actions.cpu_ms = book.actions.cpu_ms.max(sample.cpu_ms);
    book.actions.peak_memory = book.actions.peak_memory.max(sample.peak_memory);
    book.actions.io_bytes = book.actions.io_bytes.max(sample.io_bytes);
    let changes = sync(
        book.seen,
        &sample.live,
        book.tree.root(),
        book.root_code,
        &sample.exits,
    );
    for change in &changes {
        write_change(book.actions, change)?;
    }
    let observation = Observation {
        run_id: book.run_id.to_string(),
        processes: sample
            .live
            .iter()
            .map(|proc| ObservedProc {
                pid: proc.pid,
                ppid: proc.ppid,
                command: proc.command.clone(),
            })
            .collect(),
    };
    write_events(book.actions, book.hooks.poll(&observation))
}

fn write_events(actions: &mut log::ActionLog, events: Vec<ExtensionEvent>) -> io::Result<()> {
    for event in events {
        if let Some(fields) = extension_fields(&event) {
            actions.line(&event.kind, &fields)?;
        }
    }
    Ok(())
}

fn sync(
    seen: &mut BTreeMap<u32, Track>,
    live: &[LiveProc],
    root: u32,
    root_code: Option<i32>,
    exits: &BTreeMap<u32, i32>,
) -> Vec<ProcChange> {
    let mut live_ids = BTreeSet::new();
    let mut changes = Vec::new();
    for proc in live {
        live_ids.insert(proc.pid);
        if let Some(prev) = seen.get_mut(&proc.pid) {
            if prev.command.is_empty() && !proc.command.is_empty() {
                prev.command.clone_from(&proc.command);
            }
            if prev.ppid == 0 && proc.ppid != 0 {
                prev.ppid = proc.ppid;
            }
            continue;
        }
        seen.insert(
            proc.pid,
            Track {
                command: proc.command.clone(),
                ppid: proc.ppid,
            },
        );
        changes.push(ProcChange {
            kind: ChangeKind::Start,
            pid: proc.pid,
            ppid: proc.ppid,
            command: proc.command.clone(),
            exit_code: None,
        });
    }
    let gone: Vec<u32> = seen
        .keys()
        .copied()
        .filter(|pid| !live_ids.contains(pid))
        .collect();
    for pid in gone {
        let Some(track) = seen.remove(&pid) else {
            continue;
        };
        let exit_code = if pid == root {
            root_code.or_else(|| exits.get(&pid).copied())
        } else {
            exits.get(&pid).copied()
        };
        changes.push(ProcChange {
            kind: ChangeKind::Exit,
            pid,
            ppid: track.ppid,
            command: track.command,
            exit_code,
        });
    }
    changes
}

fn write_change(actions: &mut log::ActionLog, change: &ProcChange) -> io::Result<()> {
    let kind = match change.kind {
        ChangeKind::Start => "proc_start",
        ChangeKind::Exit => "proc_exit",
    };
    let mut fields = vec![
        log::field_u64("pid", u64::from(change.pid)),
        log::field_u64("ppid", u64::from(change.ppid)),
        log::field_str("command", &log::bound_command(&change.command)),
    ];
    if matches!(change.kind, ChangeKind::Exit) {
        fields.push(match change.exit_code {
            Some(code) => log::field_i64("exit_code", i64::from(code)),
            None => "\"exit_code\":null".to_string(),
        });
    }
    actions.line(kind, &log::join_fields(&fields))
}

fn write_start(
    actions: &mut log::ActionLog,
    req: &RunRequest,
    patterns: &[String],
    cwd: &Path,
    containment: &str,
    control: u64,
) -> io::Result<()> {
    let argv = argv_of(req);
    let fields = log::join_fields(&[
        log::field_str("agent", &req.agent),
        log::field_str("role", req.limits.role),
        log::field_str("size", req.limits.size),
        log::field_str("task", &req.task),
        log::field_str("command", &command_line(req)),
        log::field_strings("argv", &argv),
        log::field_str("cwd", &cwd.to_string_lossy()),
        log::field_strings("error_patterns", patterns),
        log::field_str("containment", containment),
        log::field_u64("control", control),
    ]);
    if req.limits.probation {
        actions.line("start", &format!(r#"{fields},"probation":true"#))
    } else {
        actions.line("start", &fields)
    }
}

fn extension_fields(event: &ExtensionEvent) -> Option<String> {
    if !is_name(&event.kind) {
        return None;
    }
    let mut fields = Vec::new();
    for (key, value) in &event.fields {
        if !is_name(key) || key == "schema" || key == "ts" || key == "type" || key == "run_id" {
            continue;
        }
        fields.push(match value {
            FieldValue::Null => format!("\"{key}\":null"),
            FieldValue::Bool(v) => log::field_bool(key, *v),
            FieldValue::I64(v) => log::field_i64(key, *v),
            FieldValue::U64(v) => log::field_u64(key, *v),
            FieldValue::Str(v) => log::field_str(key, &log::bound_command(v)),
        });
    }
    Some(log::join_fields(&fields))
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if text.len() > 32 || !first.is_ascii_lowercase() {
        return false;
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

fn argv_of(req: &RunRequest) -> Vec<String> {
    let mut argv = Vec::with_capacity(1 + req.args.len());
    argv.push(log::bound_command(&req.program.to_string_lossy()));
    for arg in &req.args {
        argv.push(log::bound_command(&arg.to_string_lossy()));
    }
    argv
}

fn command_line(req: &RunRequest) -> String {
    log::bound_command(&argv_of(req).join(" "))
}

fn validate(req: &RunRequest) -> io::Result<()> {
    if req
        .accept
        .as_ref()
        .is_some_and(|cmd| cmd.trim().is_empty() || cmd.contains('\0') || cmd.len() > 32768)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid acceptance command",
        ));
    }
    check_id("agent", &req.agent)?;
    check_id("task", &req.task)?;
    check_id("run-id", &req.run_id)?;
    if req.program.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing command",
        ));
    }
    if req.log_dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing log directory",
        ));
    }
    if req.error_patterns.len() > 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many error patterns",
        ));
    }
    for pattern in &req.error_patterns {
        if pattern.len() > 256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "error pattern is too long",
            ));
        }
    }
    Ok(())
}

fn check_id(name: &str, value: &str) -> io::Result<()> {
    if value.is_empty() || value.len() > 256 || value.chars().any(|ch| ch.is_control()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must be 1 to 256 characters without controls"),
        ));
    }
    Ok(())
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

enum Mirror {
    Out,
    Err,
}

impl Mirror {
    fn write(&self, bytes: &[u8]) {
        match self {
            Mirror::Out => {
                let mut out = io::stdout().lock();
                let _ = out.write_all(bytes);
                let _ = out.flush();
            }
            Mirror::Err => {
                let mut err = io::stderr().lock();
                let _ = err.write_all(bytes);
                let _ = err.flush();
            }
        }
    }
}

struct Output {
    calls: log::ModelCalls,
    window: Mutex<watchdog::LogWindow>,
    started: Instant,
    first: std::sync::OnceLock<u64>,
    bytes: AtomicU64,
    timestamp: AtomicU64,
    tui: AtomicBool,
}

fn tee(
    mut from: impl Read + Send + 'static,
    mut file: File,
    mirror: Mirror,
    last_output: Arc<Output>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0_u8; 8192];
        let mut stream = log::ModelStream::default();
        // The last bytes of the previous read, so a sequence split across reads is seen.
        let mut carry: Vec<u8> = Vec::with_capacity(16);
        loop {
            match from.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    carry.extend_from_slice(&buf[..n.min(16)]);
                    if opens_tui(&carry) || opens_tui(&buf[..n]) {
                        last_output.tui.store(true, Ordering::Relaxed);
                    }
                    carry.clear();
                    carry.extend_from_slice(&buf[n.saturating_sub(8)..n]);
                    last_output
                        .window
                        .lock()
                        .unwrap()
                        .append(matches!(mirror, Mirror::Err) as usize, &buf[..n]);
                    last_output
                        .first
                        .get_or_init(|| elapsed_ms(&last_output.started));
                    last_output.bytes.fetch_add(n as u64, Ordering::Relaxed);
                    last_output.timestamp.fetch_max(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64,
                        Ordering::Relaxed,
                    );
                    let _ = file.write_all(&buf[..n]);
                    let _ = file.flush();
                    stream.feed(&buf[..n], &last_output.calls);
                    mirror.write(&buf[..n]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        stream.feed(b"\n", &last_output.calls);
    })
}

fn join_tee(out: JoinHandle<()>, err: JoinHandle<()>) {
    let _ = out.join();
    let _ = err.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(pid: u32, ppid: u32, command: &str) -> LiveProc {
        LiveProc {
            pid,
            ppid,
            command: command.to_string(),
        }
    }

    #[test]
    fn sync_records_every_start_and_exit() {
        let mut seen = BTreeMap::new();
        let exits = BTreeMap::new();
        let started = sync(&mut seen, &[live(1, 9, "root")], 1, None, &exits);
        assert_eq!(started.len(), 1);
        assert!(matches!(started[0].kind, ChangeKind::Start));
        assert_eq!(started[0].command, "root");

        let child = sync(
            &mut seen,
            &[
                live(1, 9, "root"),
                live(2, 1, "child a"),
                live(3, 1, "child b"),
            ],
            1,
            None,
            &exits,
        );
        assert_eq!(child.len(), 2);
        assert!(child.iter().any(|change| change.pid == 2));
        assert!(child.iter().any(|change| change.pid == 3));

        let mut exits = BTreeMap::new();
        exits.insert(2, 0);
        let ended = sync(&mut seen, &[], 1, Some(3), &exits);
        assert_eq!(ended.len(), 3);
        let root = ended.iter().find(|change| change.pid == 1).unwrap();
        assert!(matches!(root.kind, ChangeKind::Exit));
        assert_eq!(root.exit_code, Some(3));
        let child_a = ended.iter().find(|change| change.pid == 2).unwrap();
        assert_eq!(child_a.exit_code, Some(0));
        assert!(seen.is_empty());

        let again = sync(&mut seen, &[], 1, Some(3), &exits);
        assert!(again.is_empty());
    }

    fn req(stdin: Input) -> RunRequest {
        RunRequest {
            agent: "a".into(),
            task: "t".into(),
            run_id: "r".into(),
            log_dir: PathBuf::from("logs"),
            prompt: None,
            accept: None,
            limits: watchdog::Limits::default(),
            timeout: None,
            program: "agent-cli".into(),
            args: vec!["--x".into()],
            error_patterns: vec![],
            stdin,
            stop_on_tui: false,
        }
    }

    #[test]
    fn dispatch_probes_the_planning_database_even_on_coder_error() {
        let root = std::env::temp_dir().join(format!("aeon-dispatch-{}", stream::generation()));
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
                let rows = crate::ledger::quota::read(&root);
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

    #[test]
    fn children_never_get_a_terminal_for_stdin() {
        // Bench and tune: the null device whatever aeon's own stdin is.
        for tty in [true, false] {
            let (_, inherit) = child_command(&req(Input::Null), Path::new("."), tty);
            assert!(!inherit);
        }
        // `aeon run`: a piped prompt passes through, a terminal never does.
        assert!(child_command(&req(Input::Piped), Path::new("."), false).1);
        assert!(!child_command(&req(Input::Piped), Path::new("."), true).1);
    }

    #[test]
    fn python_children_write_utf8_whatever_the_console_code_page() {
        let (cmd, _) = child_command(&req(Input::Null), Path::new("."), false);
        let envs: BTreeMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_owned())))
            .collect();
        assert_eq!(
            envs["PYTHONUTF8"].as_deref(),
            Some(std::ffi::OsStr::new("1"))
        );
        assert_eq!(
            envs["PYTHONIOENCODING"].as_deref(),
            Some(std::ffi::OsStr::new("utf-8"))
        );
    }

    #[test]
    fn a_child_sees_its_task_in_one_variable() {
        let mut req = req(Input::Null);
        req.task = "T1761-task".into();
        let (cmd, _) = child_command(&req, Path::new("."), false);
        let named: Vec<_> = cmd
            .get_envs()
            .filter(|(_, v)| *v == Some(std::ffi::OsStr::new("T1761-task")))
            .map(|(k, _)| k)
            .collect();
        assert_eq!(named, ["AEON_TASK"]);
    }

    #[test]
    fn children_get_no_browser_through_their_environment() {
        let (cmd, _) = child_command(&req(Input::Null), Path::new("."), false);
        let envs: BTreeMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_owned())))
            .collect();
        let noop = if cfg!(windows) {
            r"C:\Program Files\Git\usr\bin\true.exe"
        } else {
            "true"
        };
        for key in ["BROWSER", "GH_BROWSER"] {
            assert_eq!(
                envs[key].as_deref(),
                Some(std::ffi::OsStr::new(noop)),
                "{key}"
            );
            // One program, no arguments (Python 3.12 runs the whole value).
            assert!(!noop.contains(' ') || cfg!(windows) && noop.ends_with(".exe"));
        }
        if cfg!(unix) {
            assert_eq!(envs["DISPLAY"], None);
            assert_eq!(envs["WAYLAND_DISPLAY"], None);
        }
        assert_eq!(cmd.get_program(), "agent-cli");
    }

    #[test]
    fn tui_start_sequences_are_recognised() {
        assert!(opens_tui(b"\x1b]0;grok\x07\x1b[?1049h\x1b[?25l"));
        assert!(opens_tui(b"x\x1b[?47h"));
        assert!(!opens_tui(b"plain output \x1b[1m bold \x1b[?25l"));
    }

    #[test]
    fn extension_names_reject_a_broken_kind() {
        let bad = ExtensionEvent {
            kind: "file\n".into(),
            fields: vec![("path".into(), FieldValue::Str("x".into()))],
        };
        assert!(extension_fields(&bad).is_none());
        let good = ExtensionEvent::model_call("m", true, "no");
        let fields = extension_fields(&good).unwrap();
        assert!(fields.contains("\"failed\":true"));
        assert!(fields.contains("\"model\":\"m\""));
    }
}
