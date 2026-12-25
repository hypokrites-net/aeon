// SPDX-License-Identifier: BSD-3-Clause
//! Hibernate: the third way to stop a task. Freeze and pause keep its memory;
//! this ends its processes and keeps in the state folder what it takes to go
//! on: the session of its tool, the folder, the command, the limits and the
//! time already used. `aeon wake` starts the same command again on that
//! session. The file belongs to no start of the machine, so a task sleeps
//! through a restart.
//!
//! Only the `aeon run` that carries a task puts it to sleep; it is asked
//! through the file the pause uses. What cannot go on from a session is not
//! stopped.
pub(crate) mod tools;

use super::condition::{self, Living, Machine, Member};
use super::slow::Id;
use super::{GRACE, RunRequest, acts, host, pause};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tools::{TOOLS, Tool};

/// What an `aeon run` ends with when its task went to sleep: not done, not
/// failed, to be gone on with later.
pub const EXIT: i32 = 75;

const FILE: &str = "hibernate.json";
const MAX: u64 = 4 << 20;
/// How much of each end of an output is searched for the session.
const LOOK: u64 = 256 * 1024;

/// A task that sleeps.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sleeper {
    pub run: String,
    pub task: String,
    pub agent: String,
    /// The tool by its name in the table, and the session it goes on with.
    pub tool: String,
    pub session: String,
    /// The folder it works in and the one of its log.
    pub cwd: PathBuf,
    pub log: PathBuf,
    /// The command as it ran.
    pub program: String,
    pub args: Vec<String>,
    pub role: String,
    pub size: String,
    /// What is left of the time it was given, if it was given one.
    pub timeout_left_ms: Option<u64>,
    pub error_patterns: Vec<String>,
    pub accept: Option<String>,
    /// It is stopped when it opens a screen of its own.
    pub stop_on_tui: bool,
    /// The task as it was given.
    pub a2a: Value,
    /// The time it ran so far, its pauses in it, and those alone.
    pub used_ms: u64,
    pub paused_ms: u64,
    pub cpu_ms: u64,
    pub peak_memory: u64,
    pub io_bytes: u64,
    /// When it first started: its place among the tasks.
    pub place: u64,
    /// Since when it sleeps, and until when if a time was given.
    pub since: u64,
    pub until: Option<u64>,
    /// How often it slept, this time included.
    pub sleeps: u32,
    /// The commands that were stopped half-way.
    pub running: Vec<String>,
    /// The Aeon that wakes it now, and the start of the machine it runs in.
    pub waking: Option<Id>,
    pub boot: String,
    /// Why the last wake did not come about.
    pub error: Option<String>,
}

impl Sleeper {
    /// What does not change while it runs.
    pub(super) fn of(req: &RunRequest, cwd: &Path, logs: &Path, plan: &Plan, a2a: &Value) -> Self {
        let text = |s: &std::ffi::OsString| s.to_string_lossy().into_owned();
        Self {
            run: req.run_id.clone(),
            task: req.task.clone(),
            agent: req.agent.clone(),
            tool: plan.tool.name.to_owned(),
            session: plan.session.clone(),
            cwd: cwd.to_owned(),
            log: logs.to_owned(),
            program: text(&req.program),
            args: req.args.iter().map(text).collect(),
            role: req.limits.role.to_owned(),
            size: req.limits.size.to_owned(),
            error_patterns: req.error_patterns.clone(),
            accept: req.accept.clone(),
            stop_on_tui: req.stop_on_tui,
            a2a: a2a.clone(),
            ..Self::default()
        }
    }

    pub fn called(&self) -> String {
        format!("{} by {}", self.task, self.agent)
    }

    /// How long it ran, without its pauses.
    pub fn ran(&self) -> u64 {
        self.used_ms.saturating_sub(self.paused_ms)
    }

    /// One line of the list.
    fn line(&self, now: u64) -> String {
        let slept = condition::span(now.saturating_sub(self.since));
        let mut line = format!(
            "{}: {}, asleep for {slept}, ran {} before; {} session {} in {}",
            self.run,
            self.called(),
            condition::span(self.ran()),
            self.tool,
            self.session,
            self.cwd.display()
        );
        match self.until {
            Some(t) if t <= now => line.push_str("; due, wake it with `aeon wake`"),
            Some(t) => line.push_str(&format!("; wakes at {}", clock(t))),
            None => {}
        }
        line
    }

    fn json(&self, now: u64) -> Value {
        json!({"run_id": self.run, "task": self.task, "agent": self.agent, "tool": self.tool,
            "session": self.session, "cwd": self.cwd, "log": self.log,
            "asleep_ms": now.saturating_sub(self.since), "used_ms": self.used_ms,
            "paused_ms": self.paused_ms, "since": super::log::stamp(self.since),
            "until": self.until.map(super::log::stamp), "running": self.running,
            "state": "hibernated"})
    }
}

/// A time of today or another day, for a person.
fn clock(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms.min(i64::MAX as u64) as i64)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

fn read(state: &Path) -> io::Result<Vec<Sleeper>> {
    let file = match fs::File::open(state.join(FILE)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(serde_json::from_reader(file.take(MAX))?)
}

/// Change the list under its lock. Readers see the old or the new file.
fn edit<T>(state: &Path, f: impl FnOnce(&mut Vec<Sleeper>) -> T) -> io::Result<T> {
    fs::create_dir_all(state)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("hibernate.lock"))?;
    lock.lock()?;
    let mut all = read(state)?;
    let old = all.clone();
    let result = f(&mut all);
    if old != all {
        let path = state.join(FILE);
        if all.is_empty() {
            if path.try_exists()? {
                fs::remove_file(path)?;
            }
        } else {
            let data = serde_json::to_vec_pretty(&all)?;
            if data.len() as u64 >= MAX {
                return Err(io::Error::other("too many sleeping tasks"));
            }
            crate::files::replace(&path, &data)?;
        }
    }
    Ok(result)
}

/// The tasks that sleep, in the order they first started.
pub(crate) fn all(state: &Path) -> io::Result<Vec<Sleeper>> {
    let mut all = read(state)?;
    all.sort_by(|a, b| (a.place, &a.run).cmp(&(b.place, &b.run)));
    Ok(all)
}

/// Keep a task that just went to sleep; an older sleep of the run goes.
pub(super) fn keep(state: &Path, sleeper: Sleeper) -> io::Result<()> {
    edit(state, |all| {
        all.retain(|s| s.run != sleeper.run);
        all.push(sleeper);
    })
}

/// The run goes on, or is closed: it sleeps no more.
pub(super) fn forget(state: &Path, run: &str) -> io::Result<()> {
    edit(state, |all| all.retain(|s| s.run != run))
}

/// Whether a sleep can be kept: the list can be read and locked.
pub(super) fn ready(state: &Path) -> io::Result<()> {
    edit(state, |_| ())
}

/// Take the task to wake it, as the process `own`. None when there is no such
/// sleeper, or another Aeon of this start of the machine wakes it already.
fn claim(
    state: &Path,
    run: &str,
    own: Id,
    boot: &str,
    lives: impl Fn(Id) -> bool,
) -> io::Result<Option<Sleeper>> {
    edit(state, |all| {
        let s = all.iter_mut().find(|s| s.run == run)?;
        if s.waking
            .is_some_and(|by| by != own && s.boot == boot && lives(by))
        {
            return None;
        }
        s.waking = Some(own);
        s.error = None;
        boot.clone_into(&mut s.boot);
        Some(s.clone())
    })
}

/// The wake by `own` did not come about, and why: it sleeps on, for whoever
/// wakes it next.
fn release(state: &Path, run: &str, own: Id, why: &str) -> io::Result<()> {
    edit(state, |all| {
        let mut held = all.iter_mut();
        if let Some(s) = held.find(|s| s.run == run && s.waking == Some(own)) {
            s.waking = None;
            s.error = Some(why.to_owned());
            // A time that is over is served by nobody now.
            s.until = None;
        }
    })
}

/// The one sleeper of this run.
fn sleeper(state: &Path, run: &str) -> Option<Sleeper> {
    read(state).ok()?.into_iter().find(|s| s.run == run)
}

/// Whether the run sleeps.
pub fn sleeps(state: &Path, run: &str) -> bool {
    sleeper(state, run).is_some()
}

/// What `aeon run` is given beside the request.
#[derive(Clone, Debug, Default)]
pub struct Carried {
    /// The task as it came: what a wake needs to say whose run it is.
    pub a2a: Value,
    pub woken: Option<Woken>,
}

/// What a run that slept goes on from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Woken {
    pub used_ms: u64,
    pub paused_ms: u64,
    pub slept_ms: u64,
    pub cpu_ms: u64,
    pub peak_memory: u64,
    pub io_bytes: u64,
    pub place: u64,
    pub sleeps: u32,
    pub tool: String,
    pub session: String,
    /// Since when it slept.
    pub since: u64,
}

impl Woken {
    /// How long it ran before, without its pauses.
    pub(super) fn ran(&self) -> u64 {
        self.used_ms.saturating_sub(self.paused_ms)
    }
}

/// How a run can go on later.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    pub tool: &'static Tool,
    pub session: String,
}

/// Whether the run of this command can sleep. Why not, in words that follow
/// "it".
pub(crate) fn plan(
    program: &str,
    args: &[String],
    output: &str,
    tools: &'static [Tool],
    home: &mut dyn FnMut(&Tool) -> Option<PathBuf>,
) -> Result<Plan, String> {
    let tool = tools::of(program, tools).ok_or_else(|| {
        let names: Vec<_> = tools.iter().map(|t| t.name).collect();
        format!(
            "runs {program}, and Aeon knows how to go on with a session only for {}",
            names.join(" and ")
        )
    })?;
    // No secret is kept in a file, and the log has none to compare with.
    let secret = crate::secrets::args(args) != args || args.iter().any(|a| a.contains(REDACTED));
    if secret {
        return Err("has a secret on its command line, and Aeon keeps none in a file".into());
    }
    let line = tool.read(args)?;
    let session = tool.session(&line, output).ok_or_else(|| {
        format!(
            "has not said which {} session it runs on, neither on its command line nor in its output",
            tool.name
        )
    })?;
    tool.again(&line, &session, "x")?;
    // A session the tool did not keep is none to go on with: the wake would
    // find nothing.
    if tool.knows(home(tool).as_deref(), &session) == Some(false) {
        return Err(format!(
            "runs on the session {session}, which {} has not kept on this computer",
            tool.name
        ));
    }
    Ok(Plan { tool, session })
}

/// Where a tool keeps its sessions on this computer.
pub(super) fn home_of(tool: &Tool) -> Option<PathBuf> {
    let agent = crate::agents::session_client(tool.programs.first()?)?;
    agent.home().ok()
}

/// The files of the folder as they were before the run began, kept beside
/// its log while it sleeps: what it changed before a sleep is change of the
/// run.
const FILES: &str = "hibernate-files.json";

pub(super) fn keep_files(logs: &Path, before: &BTreeMap<u64, u64>) -> io::Result<()> {
    crate::files::replace(&logs.join(FILES), &serde_json::to_vec(before)?)
}

pub(super) fn files(logs: &Path) -> Option<BTreeMap<u64, u64>> {
    let file = fs::File::open(logs.join(FILES)).ok()?;
    serde_json::from_reader(io::BufReader::new(file)).ok()
}

const REDACTED: &str = "[redacted]";

/// Both ends of what the run printed so far.
pub(crate) fn output(logs: &Path) -> String {
    let mut text = String::new();
    for name in ["stderr.log", "stdout.log"] {
        text.push_str(&ends(&logs.join(name), 0));
        text.push('\n');
    }
    text
}

/// The first and the last of a file from `from` on, as text.
fn ends(path: &Path, from: u64) -> String {
    let read = || -> io::Result<String> {
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(from.min(len)))?;
        (&mut file).take(LOOK).read_to_end(&mut bytes)?;
        let tail = len.saturating_sub(LOOK).max(from.saturating_add(LOOK));
        if tail < len {
            file.seek(SeekFrom::Start(tail))?;
            bytes.push(b'\n');
            file.take(LOOK).read_to_end(&mut bytes)?;
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    read().unwrap_or_default()
}

/// What a woken run printed since: its outputs from these lengths on.
pub(super) fn output_since(logs: &Path, from: [u64; 2]) -> String {
    let names = ["stdout.log", "stderr.log"];
    let parts = names
        .iter()
        .zip(from)
        .map(|(n, at)| ends(&logs.join(n), at));
    parts.collect::<Vec<_>>().join("\n")
}

/// The word a woken tool is given to go on.
pub(crate) fn word(running: &[String]) -> String {
    let mut word = String::from(
        "Aeon put this task to sleep to free memory and has now woken it. The files in the folder are as you left them. Every program you had started was ended.",
    );
    let named: Vec<_> = running.iter().map(|c| format!("`{c}`")).collect();
    match named.len() {
        0 => {}
        1 => word.push_str(&format!(
            " This command was running and was stopped half-way: {}. Start it again if you still need its result.",
            named[0]
        )),
        _ => word.push_str(&format!(
            " These commands were running and were stopped half-way: {}. Start them again if you still need their results.",
            named.join("; ")
        )),
    }
    word.push_str(" Go on with the task where you were.");
    word
}

/// The name of the program a command line starts, in small letters.
fn program(command: &str) -> String {
    let first = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or_default(),
        None => command.split_whitespace().next().unwrap_or_default(),
    };
    let name = first.replace('\\', "/");
    name.rsplit('/').next().unwrap_or_default().to_lowercase()
}

/// The builds among these processes (number, parent, command): each build
/// tool that no other build tool started, as the command it was started with.
pub(super) fn running(procs: &[(u32, u32, String)], root: u32) -> Vec<String> {
    let builds = |pid: u32| {
        let found = procs.iter().find(|p| p.0 == pid);
        found.is_some_and(|p| pause::builder(&program(&p.2)))
    };
    let parent = |pid: u32| procs.iter().find(|p| p.0 == pid).map(|p| p.1);
    let mut out = Vec::new();
    for (pid, _, command) in procs {
        if *pid == root || !builds(*pid) {
            continue;
        }
        let mut above = parent(*pid);
        let mut seen = BTreeSet::new();
        let mut inner = false;
        while let Some(up) = above.filter(|up| *up != root && seen.insert(*up)) {
            inner |= builds(up);
            above = parent(up);
        }
        let line = crate::secrets::blank(command).replace('`', "'");
        let line: String = line.chars().take(200).collect();
        if !inner && !line.contains(REDACTED) && !out.contains(&line) {
            out.push(line);
        }
    }
    out.truncate(3);
    out
}

/// The memory a task holds, as the system measures it for each process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Held {
    /// The agent with what it started that is no build.
    pub agent: u64,
    /// Build tools and compilers, with all they started.
    pub builds: u64,
    /// The `aeon run` that carries it.
    pub own: u64,
    pub processes: usize,
}

impl Held {
    pub fn of(members: &[Member], own: u64) -> Self {
        let named = |pid: u32| members.iter().find(|p| p.pid == pid);
        let mut held = Self {
            own,
            processes: members.len(),
            ..Self::default()
        };
        for member in members {
            let mut at = Some(member);
            let mut seen = BTreeSet::new();
            let mut build = false;
            while let Some(p) = at.filter(|p| seen.insert(p.pid)) {
                build |= pause::builder(&p.name);
                at = named(p.parent);
            }
            match build {
                true => held.builds += member.bytes,
                false => held.agent += member.bytes,
            }
        }
        held
    }

    pub fn all(&self) -> u64 {
        self.agent + self.builds + self.own
    }

    /// `1.2 GB: the agent 800 MB, its builds 400 MB, its aeon run 6 MB`.
    pub fn text(&self) -> String {
        let mut parts = vec![format!("the agent {}", size(self.agent))];
        if self.builds > 0 {
            parts.push(format!("its builds {}", size(self.builds)));
        }
        if self.own > 0 {
            parts.push(format!("its aeon run {}", size(self.own)));
        }
        format!("{}: {}", size(self.all()), parts.join(", "))
    }
}

/// `340 MB` or `1.2 GB`.
pub(crate) fn size(bytes: u64) -> String {
    const MB: f64 = 1024. * 1024.;
    let mb = bytes as f64 / MB;
    match mb {
        mb if mb >= 1024. => format!("{:.1} GB", mb / 1024.),
        mb if mb >= 10. => format!("{mb:.0} MB"),
        _ => format!("{mb:.1} MB"),
    }
}

/// Which tasks are meant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    All,
    Agent(String),
    /// A run ID, or a task with or without its project.
    Name(String),
}

impl Who {
    fn matches(&self, run: &str, task: &str, agent: &str) -> bool {
        match self {
            Self::All => true,
            Self::Agent(a) => a.eq_ignore_ascii_case(agent),
            Self::Name(n) => {
                n == run || n == task || task.split_once("::").is_some_and(|(id, _)| id == n)
            }
        }
    }

    fn text(&self) -> String {
        match self {
            Self::All => "task".into(),
            Self::Agent(a) => format!("task of {a}"),
            Self::Name(n) => format!("run or task {n}"),
        }
    }
}

/// What is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// For so long, or until it is woken; only say what would come free.
    Sleep(Option<u64>, bool),
    /// Move the memory of a frozen task out of RAM.
    Trim,
    List,
    /// The tools that can go on with a session, and what each was tried on.
    Tools,
    Wake,
}

/// `aeon hibernate` and `aeon wake`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub who: Who,
    pub ask: Ask,
    pub json: bool,
}

/// What the commands take from the system; the tests have a made-up one.
pub(crate) trait Hands {
    /// The table of the tools that can go on with a session.
    fn tools(&self) -> &'static [Tool] {
        TOOLS
    }
    fn machine(&mut self) -> io::Result<Machine>;
    /// The runs whose `aeon run` lives.
    fn living(&mut self, state: &Path, m: &Machine) -> io::Result<Vec<Living>>;
    /// Start the Aeon that wakes this run, at once or when its time has come.
    fn waker(&mut self, run: &str, due: bool) -> io::Result<()>;
    /// Whether the Aeon that took this task to wake it lives.
    fn wakes(&mut self, s: &Sleeper) -> bool;
    /// Which of these processes the system holds stopped in a way their
    /// state does not show: frozen with their group.
    fn frozen(&mut self, pids: &[u32]) -> BTreeSet<u32>;
    /// Ask the system to move the memory of these processes out of RAM; how.
    fn trim(&mut self, procs: &[Id]) -> io::Result<&'static str>;
    /// Where this tool keeps its sessions.
    fn home(&mut self, tool: &Tool) -> Option<PathBuf>;
    /// Tell the event log that the run of this sleeper was closed, and why.
    fn publish(&mut self, state: &Path, s: &Sleeper, record: &Value, why: &str);
    fn now(&mut self) -> u64;
    /// Wait a moment; how long it has waited in all.
    fn wait(&mut self) -> Duration;
}

/// The system's own.
#[derive(Default)]
pub(crate) struct Os {
    since: Option<Instant>,
}

impl Hands for Os {
    fn machine(&mut self) -> io::Result<Machine> {
        host::machine()
    }
    fn living(&mut self, state: &Path, m: &Machine) -> io::Result<Vec<Living>> {
        condition::all_living(state, m)
    }
    fn waker(&mut self, run: &str, due: bool) -> io::Result<()> {
        crate::rights::may_start()?;
        let mut cmd = crate::quiet::command(std::env::current_exe()?);
        crate::settings::hand(&mut cmd);
        // It has no window, whatever the run had before its sleep.
        cmd.args(["run", super::background::WORD, "--wake", run]);
        if due {
            cmd.arg("--when-due");
        }
        // Who allowed this command to start a program allowed this one.
        if crate::rights::held() {
            cmd.arg(crate::rights::FLAG);
        }
        // As every run in the background: outside what holds this command.
        let (mut child, _) = crate::resident::begin(&mut cmd)?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
    fn wakes(&mut self, s: &Sleeper) -> bool {
        s.waking
            .is_some_and(|by| s.boot == host::boot_id() && super::slow::lives(by))
    }
    fn frozen(&mut self, pids: &[u32]) -> BTreeSet<u32> {
        let all = host::standing(pids).into_iter();
        all.filter(|(_, is)| is.frozen)
            .map(|(pid, _)| pid)
            .collect()
    }
    fn trim(&mut self, procs: &[Id]) -> io::Result<&'static str> {
        host::trim(procs)
    }
    fn home(&mut self, tool: &Tool) -> Option<PathBuf> {
        home_of(tool)
    }
    fn publish(&mut self, state: &Path, s: &Sleeper, record: &Value, why: &str) {
        let of = (s.agent.as_str(), s.run.as_str(), s.since);
        crate::protocol::dispatch::closed(state, &s.a2a, of, record, why);
    }
    fn now(&mut self) -> u64 {
        condition::clock()
    }
    fn wait(&mut self) -> Duration {
        std::thread::sleep(Duration::from_millis(100));
        self.since.get_or_insert_with(Instant::now).elapsed()
    }
}

/// Whether the log of a run says that it has ended. A log that cannot be read
/// says nothing.
fn ended(dir: &Path) -> bool {
    let mut ended = false;
    let read = super::evaluate::inspect(dir, |row| match row["type"].as_str() {
        Some("end") => ended = true,
        Some("start" | "woken") => ended = false,
        _ => {}
    });
    read.is_ok() && ended
}

/// The command a run's log says it started with.
fn started(dir: &Path) -> Option<(String, Vec<String>)> {
    let mut found = None;
    super::evaluate::inspect(dir, |row| {
        if row["type"] == "start" || row["type"] == "woken" {
            let mut argv = super::log::texts(&row["argv"]).into_iter();
            found = argv.next().map(|program| (program, argv.collect()));
        }
    })
    .ok()?;
    found
}

/// What a line says of something that did not come about: with it, or with
/// the word that a task was not hibernated, the exit code is 1.
const NOT: &str = "could not";

impl Command {
    /// Read the words after `hibernate` or `wake`. None: they are wrong.
    pub fn parse(wake: bool, words: &[String]) -> Option<Self> {
        let (mut who, mut ms) = (None, None);
        let (mut json, mut trim, mut dry, mut list) = (false, false, false, false);
        let mut table = false;
        let mut args = words.iter();
        let valid = |s: &&String| super::supervise::valid_stop_id(s) && !s.starts_with('-');
        while let Some(w) = args.next() {
            let flag = match w.as_str() {
                "--json" => &mut json,
                "--trim" if !wake => &mut trim,
                "--dry-run" if !wake => &mut dry,
                "--list" if !wake => &mut list,
                "--tools" if !wake => &mut table,
                _ => {
                    let timed = !wake
                        && ms.is_none()
                        && w.starts_with(|c: char| c.is_ascii_digit())
                        && pause::duration(w).is_some();
                    if timed {
                        ms = pause::duration(w);
                        continue;
                    }
                    let named = match w.as_str() {
                        "--all" => Who::All,
                        "--agent" => Who::Agent(args.next().filter(valid)?.clone()),
                        _ if valid(&w) => Who::Name(w.clone()),
                        _ => return None,
                    };
                    if who.replace(named).is_some() {
                        return None;
                    }
                    continue;
                }
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        let alone = who.is_none() && ms.is_none() && !dry;
        let ask = match (wake, list, table, trim) {
            (true, ..) => Ask::Wake,
            (_, true, false, false) if alone => Ask::List,
            (_, false, true, false) if alone => Ask::Tools,
            // One task at a time: its memory comes back when it goes on.
            (_, false, false, true) if ms.is_none() && !dry => match who {
                Some(Who::Name(_)) => Ask::Trim,
                _ => return None,
            },
            (_, false, false, false) => Ask::Sleep(ms, dry),
            _ => return None,
        };
        // Nothing is stopped or started without a word on what.
        let who = match ask {
            Ask::List | Ask::Tools => Who::All,
            _ => who?,
        };
        Some(Self { who, ask, json })
    }

    /// Whether it only reads, which it may while the actions are off.
    pub fn reads(&self) -> bool {
        matches!(self.ask, Ask::List | Ask::Tools | Ask::Sleep(_, true))
    }

    pub fn execute(&self) -> io::Result<(String, i32)> {
        let state = crate::store::root()?;
        let mut shown = 0;
        let mut say = |line: &str| {
            // What is told before anything stops is on the terminal by then.
            if !self.json {
                let _ = crate::print(&mut io::stdout().lock(), &format!("{line}\n"));
                shown += 1;
            }
        };
        let lines = self.run(&state, &mut Os::default(), &mut say)?;
        let failed = lines.iter().any(|l| l.contains(NOT) || l.contains(AWAKE));
        let text = match self.json {
            true => json!({"lines": lines, "sleeping": listed(&state)?}).to_string() + "\n",
            false => lines[shown.min(lines.len())..]
                .iter()
                .map(|l| format!("{l}\n"))
                .collect(),
        };
        Ok((text, i32::from(failed)))
    }

    /// Carry it out. Every line that is said, in order; `say` hears each as it
    /// comes.
    pub(crate) fn run(
        &self,
        state: &Path,
        hands: &mut impl Hands,
        say: &mut dyn FnMut(&str),
    ) -> io::Result<Vec<String>> {
        let mut lines = Vec::new();
        let mut tell = |line: String, lines: &mut Vec<String>| {
            say(&line);
            lines.push(line);
        };
        match &self.ask {
            Ask::List => {
                let now = hands.now();
                let all = all(state)?;
                if all.is_empty() {
                    tell("No task sleeps".into(), &mut lines);
                }
                for s in all {
                    tell(s.line(now), &mut lines);
                }
            }
            Ask::Tools => {
                for row in tools::table(hands.tools()) {
                    tell(row, &mut lines);
                }
            }
            Ask::Wake => {
                let mine = |s: &Sleeper| self.who.matches(&s.run, &s.task, &s.agent);
                let found: Vec<_> = all(state)?.into_iter().filter(mine).collect();
                if found.is_empty() {
                    let none = format!("{NOT}: no {} sleeps", self.who.text());
                    tell(none, &mut lines);
                }
                for s in found {
                    tell(wake(state, &s, hands), &mut lines);
                }
            }
            Ask::Sleep(ms, dry) => {
                let m = hands.machine()?;
                let mine = |l: &Living| self.who.matches(&l.run, &l.task, &l.agent);
                let found: Vec<_> = hands.living(state, &m)?.into_iter().filter(mine).collect();
                if found.is_empty() {
                    let asleep = all(state)?;
                    let sleeps = asleep
                        .iter()
                        .any(|s| self.who.matches(&s.run, &s.task, &s.agent));
                    let none = match sleeps {
                        true => format!("The {} sleeps already", self.who.text()),
                        false => format!(
                            "{NOT}: no {} runs under `aeon run`; a task that Aeon did not start cannot sleep, as nothing would wake it",
                            self.who.text()
                        ),
                    };
                    tell(none, &mut lines);
                }
                for run in found {
                    let called = format!("{} by {}", run.task, run.agent);
                    let mut said = |line: &str| tell(format!("{called}: {line}"), &mut lines);
                    sleep(state, &run, &m, *ms, *dry, hands, &mut said);
                }
            }
            Ask::Trim => {
                let m = hands.machine()?;
                let mine = |l: &Living| self.who.matches(&l.run, &l.task, &l.agent);
                let found: Vec<_> = hands.living(state, &m)?.into_iter().filter(mine).collect();
                let line = match &found[..] {
                    [] => format!("{NOT}: no {} runs under `aeon run`", self.who.text()),
                    [run] => {
                        let line = trim(run, hands);
                        format!("{} by {}: {line}", run.task, run.agent)
                    }
                    several => {
                        let ids: Vec<_> = several.iter().map(|r| r.run.as_str()).collect();
                        format!("{NOT}: it has several runs: name one of {}", ids.join(", "))
                    }
                };
                tell(line, &mut lines);
            }
        }
        Ok(lines)
    }
}

/// `Hibernate` of the Actions line: put this run to sleep, and what came of
/// it in one line.
pub(crate) fn put_to_sleep(state: &Path, run: &str) -> io::Result<String> {
    let mut hands = Os::default();
    let m = hands.machine()?;
    let living = hands.living(state, &m)?;
    let Some(run) = living.into_iter().find(|l| l.run == run) else {
        return Err(io::Error::other("its `aeon run` has ended"));
    };
    let mut last = String::new();
    sleep(state, &run, &m, None, false, &mut hands, &mut |line| {
        line.clone_into(&mut last);
    });
    // Who asked says already that it does not sleep.
    let why = last.strip_prefix(AWAKE).unwrap_or(&last);
    match last.starts_with(ASLEEP) {
        true => Ok(last),
        false => Err(io::Error::other(why.trim_start_matches([',', ':', ' ']))),
    }
}

/// The sleeping tasks as `--json` lists them.
fn listed(state: &Path) -> io::Result<Vec<Value>> {
    let now = condition::clock();
    Ok(all(state)?.iter().map(|s| s.json(now)).collect())
}

/// How the line begins that says a task sleeps now.
const ASLEEP: &str = "asleep";
/// And the one that says it could not, with nothing of it stopped.
const AWAKE: &str = "not hibernated";

/// What is said of a task that cannot sleep: it is not stopped, and what else
/// can be done.
fn stays(run: &str, why: &str) -> String {
    format!(
        "{AWAKE}, nothing of it was stopped: it {why}. `aeon freeze {run}` stops it and keeps its memory; `aeon hibernate {run} --trim` then asks the system to move that memory out of RAM"
    )
}

/// Put one run to sleep. `say` hears each line as it comes, without the name
/// of the task: first what it holds, and after its end what came free.
fn sleep(
    state: &Path,
    run: &Living,
    m: &Machine,
    ms: Option<u64>,
    dry: bool,
    hands: &mut impl Hands,
    say: &mut dyn FnMut(&str),
) {
    if acts::above(m, m.own).contains(&run.wrapper) {
        return say(&format!("{NOT} hibernate it: this Aeon runs inside it"));
    }
    let known = started(&run.dir).ok_or_else(|| "has a log that names no command".to_owned());
    let table = hands.tools();
    let planned = known.and_then(|(program, args)| {
        let mut home = |tool: &Tool| hands.home(tool);
        plan(&program, &args, &output(&run.dir), table, &mut home)
    });
    let plan = match planned {
        Ok(plan) => plan,
        Err(why) => return say(&stays(&run.run, &why)),
    };
    let own = m.procs.get(&run.wrapper);
    let held = Held::of(&run.members, own.map_or(0, |p| p.bytes));
    let mut before: Vec<Id> = run.members.iter().map(|p| (p.pid, p.start)).collect();
    before.extend(own.map(|p| (run.wrapper, p.start)));
    say(&format!(
        "holds {} in {} processes. It can go on later with {} session {}",
        held.text(),
        before.len(),
        plan.tool.name,
        plan.session
    ));
    if dry {
        return say("nothing was stopped (--dry-run)");
    }
    let asked = hands.now();
    let hold = pause::Hold {
        until: ms.map(|ms| asked.saturating_add(ms)),
        since: asked,
    };
    let wrapper = match pause::ask_sleep(state, &run.run, run.wrapper, hold) {
        Ok(Some(wrapper)) => wrapper,
        Ok(None) => {
            let why = "is carried by an `aeon run` that takes no such request";
            return say(&stays(&run.run, why));
        }
        Err(e) => return say(&format!("{NOT} hibernate it: {e}")),
    };
    // Its `aeon run` asks the tree to end, and ends it by force after a time.
    let most = GRACE
        .saturating_mul(2)
        .saturating_add(Duration::from_secs(15));
    let slept = || sleeper(state, &run.run).filter(|s| s.since >= asked);
    // Each task has its own time, whatever the ones before it took.
    let from = hands.wait();
    let sleeper = loop {
        if let Some(s) = slept() {
            break s;
        }
        let answer = match pause::sleep_answer(state, wrapper) {
            Ok(pause::Slept::Refused(why)) => return say(&stays(&run.run, &why)),
            Ok(answer) => answer,
            Err(e) => return say(&format!("{NOT} hibernate it: {e}")),
        };
        // Its `aeon run` takes no more requests: it keeps what the task goes
        // on from, or the command ended by itself, which only its log says.
        let gone = answer == pause::Slept::Gone;
        if gone && ended(&run.dir) {
            match slept() {
                Some(s) => break s,
                None => return say(&format!("{AWAKE}: it ended by itself meanwhile")),
            }
        }
        if hands.wait().saturating_sub(from) >= most {
            let _ = pause::unask_sleep(state, wrapper);
            let why = match gone {
                true => "its `aeon run` ended without a word on what came of the task",
                false => "its `aeon run` did not answer (an older Aeon may have started it)",
            };
            return say(&format!("{NOT} hibernate it: {why}"));
        }
    };
    // Its `aeon run` is the last of its processes to end.
    let last = hands.wait().saturating_add(Duration::from_secs(5));
    let gone = |state: &Path| matches!(pause::sleep_answer(state, wrapper), Ok(pause::Slept::Gone));
    while !gone(state) && hands.wait() < last {}
    // What did come free: what the same processes hold now.
    let left = hands.machine().map(|m| {
        let lives = |id: &&Id| m.procs.get(&id.0).is_some_and(|p| p.start == id.1);
        let left: Vec<_> = before.iter().filter(lives).collect();
        let bytes: u64 = left.iter().map(|id| m.procs[&id.0].bytes).sum();
        (left.len(), bytes)
    });
    let freed = match left {
        Ok((0, _)) => format!("{} came free: no process of it is left", size(held.all())),
        Ok((n, bytes)) => format!(
            "{} came free: {n} of its processes still run and hold {}",
            size(held.all().saturating_sub(bytes)),
            size(bytes)
        ),
        Err(e) => format!("what came free was not measured ({e})"),
    };
    let mut line = format!("{ASLEEP}. {freed}. `aeon wake {}` lets it go on", run.run);
    if let Some(until) = sleeper.until {
        match hands.waker(&run.run, true) {
            Ok(()) => line.push_str(&format!(
                "; an Aeon that waits wakes it at {}, unless the computer restarts before",
                clock(until)
            )),
            Err(e) => line.push_str(&format!("; nothing wakes it at {} ({e})", clock(until))),
        }
    }
    say(&line);
}

/// How long `aeon wake` waits for the Aeon it started to take the task, and
/// then to see whether the tool knew its session.
const TAKES: Duration = Duration::from_secs(20);
const TELLS: Duration = Duration::from_secs(2);

/// Wake one task; the line that says what came of it.
fn wake(state: &Path, s: &Sleeper, hands: &mut impl Hands) -> String {
    let called = s.called();
    if hands.wakes(s) {
        return format!("{called}: another Aeon wakes it already");
    }
    // A run that got its end meanwhile, as one that was given up for lost,
    // has nothing to go on with.
    if ended(&s.log) {
        return match forget(state, &s.run) {
            Ok(()) => format!(
                "{called}: {NOT} wake it: the log of its run {} says that it has ended. It is listed no more",
                s.run
            ),
            Err(e) => format!("{called}: {NOT} wake it: {e}"),
        };
    }
    let tool = hands.tools().iter().find(|t| t.name == s.tool);
    let gone = tool.is_some_and(|tool| {
        let home = hands.home(tool);
        tool.knows(home.as_deref(), &s.session) == Some(false)
    });
    if gone {
        let why = gone_line(&s.tool, &s.session);
        return match close(state, s, ("aeon wake", "session_gone"), &why, hands) {
            Ok(true) => needs_new_start(s),
            Ok(false) => format!("{called}: sleeps no more"),
            Err(e) => format!("{called}: {NOT} close it: {e}"),
        };
    }
    // Why an earlier wake did not come about is not said of this one.
    let forgiven = edit(state, |all| {
        for old in all.iter_mut().filter(|old| old.run == s.run) {
            old.error = None;
        }
    });
    if let Err(e) = forgiven.and_then(|()| hands.waker(&s.run, false)) {
        return format!("{called}: {NOT} wake it: {e}");
    }
    // Each task has its own time, whatever the ones before it took.
    let from = hands.wait();
    loop {
        let waited = hands.wait().saturating_sub(from);
        let Some(now) = sleeper(state, &s.run) else {
            // Its `aeon run` wrote that it goes on.
            break;
        };
        match (&now.error, now.waking) {
            _ if now.since != s.since => return format!("{called}: sleeps again"),
            (Some(why), None) => {
                return format!("{called}: {NOT} wake it: {why}. It sleeps on");
            }
            (None, None) if waited >= TAKES => {
                return format!(
                    "{called}: {NOT} wake it: the Aeon that was to wake it did not start. It sleeps on"
                );
            }
            _ if waited >= TAKES.saturating_mul(3) => {
                return format!(
                    "{called}: {NOT} tell whether it woke: its `aeon run` waits, as for a pause to end"
                );
            }
            _ => {}
        }
    }
    // A tool that does not know the session says so at once.
    let until = hands.wait().saturating_add(TELLS);
    loop {
        let row = super::evaluate::inspect(&s.log, |_| ()).ok().flatten();
        if row.is_some_and(|row| row["stop_outcome"] == "session_gone") {
            return needs_new_start(s);
        }
        if hands.wait() >= until {
            break;
        }
    }
    let slept = condition::span(hands.now().saturating_sub(s.since));
    format!(
        "{called}: woken after {slept}; it goes on in {} with {} session {}",
        s.cwd.display(),
        s.tool,
        s.session
    )
}

/// What is said of a task whose session its tool no longer has.
fn needs_new_start(s: &Sleeper) -> String {
    format!(
        "{}: {NOT} wake it: {} no longer knows its session {}. It needs a new start; the run {} is closed as stopped, not as failed",
        s.called(),
        s.tool,
        s.session,
        s.run
    )
}

/// The reason kept with a run that was closed for its session.
pub(super) fn gone_line(tool: &str, session: &str) -> String {
    format!("{tool} no longer knows the session {session}: the task needs a new start")
}

/// Close the run of a sleeper that will not go on, as stopped by `by` (who,
/// and what came of it): its log gets its end, the event log the same, and it
/// sleeps no more. False when it sleeps no more already, or is being woken.
fn close(
    state: &Path,
    s: &Sleeper,
    by: (&str, &str),
    why: &str,
    hands: &mut impl Hands,
) -> io::Result<bool> {
    let rows = [
        json!({"type": "stop", "run_id": s.run, "requested_by": by.0, "outcome": by.1}),
        json!({"type": "end", "run_id": s.run, "exit_code": null, "duration_ms": s.used_ms,
            "timed_out": false, "stopped": true}),
    ];
    // Under the lock of the list: one of two that close it writes its end,
    // and an Aeon that took it meanwhile to wake it is the one to ask.
    let closed = edit(state, |all| -> io::Result<bool> {
        let same = |old: &Sleeper| old.run == s.run && old.since == s.since;
        let Some(at) = all.iter().position(same) else {
            return Ok(false);
        };
        if hands.wakes(&all[at]) {
            return Ok(false);
        }
        condition::append(&s.log, &rows)?;
        all.remove(at);
        Ok(true)
    })??;
    if closed {
        let record = json!({"run_id": s.run, "agent": s.agent, "task": s.task, "role": s.role,
            "cause": "stopped", "cause_line": why});
        super::record::save(&s.log, &record);
        hands.publish(state, s, &record, why);
    }
    Ok(closed)
}

/// `aeon stop` of a run that sleeps: there is nothing to end, so its run is
/// closed as stopped. None when it does not sleep, or is being woken, in
/// which case its `aeon run` is the one to ask.
pub(super) fn stop(state: &Path, run: &str, by: &str) -> io::Result<Option<String>> {
    let Some(s) = sleeper(state, run) else {
        return Ok(None);
    };
    let why = "stopped while it slept";
    let closed = close(state, &s, (by, "asleep"), why, &mut Os::default())?;
    Ok(closed.then(|| format!("{}: was asleep; its run is closed as stopped", s.called())))
}

/// `--trim`: move the memory of a frozen or paused run out of RAM. One line,
/// without the name of the task.
fn trim(run: &Living, hands: &mut impl Hands) -> String {
    let read = |hands: &mut dyn FnMut() -> io::Result<Machine>| -> io::Result<_> {
        let m = hands()?;
        if acts::above(&m, m.own).contains(&run.wrapper) {
            return Err(io::Error::other("this Aeon runs inside it"));
        }
        let lives =
            |p: &&condition::Member| m.procs.get(&p.pid).is_some_and(|is| is.start == p.start);
        let procs: Vec<Id> = run
            .members
            .iter()
            .filter(lives)
            .map(|p| (p.pid, p.start))
            .collect();
        let awake: Vec<u32> = procs.iter().map(|p| p.0).collect();
        let awake: Vec<u32> = awake.into_iter().filter(|p| !m.procs[p].stopped).collect();
        let bytes: u64 = procs.iter().map(|p| m.procs[&p.0].bytes).sum();
        Ok((procs, awake, bytes))
    };
    let (procs, awake, before) = match read(&mut || hands.machine()) {
        Ok(found) => found,
        Err(e) => return format!("{NOT} trim it: {e}"),
    };
    if procs.is_empty() {
        return format!("{NOT} trim it: no process of it is left");
    }
    // A group that is frozen as a whole leaves its processes looking asleep,
    // not stopped.
    let frozen = hands.frozen(&awake);
    let awake = awake.iter().filter(|pid| !frozen.contains(pid)).count();
    if awake > 0 {
        return format!(
            "{NOT} trim it: it runs, and would take its memory back at once. Freeze it first (`aeon freeze {}`), or pause it",
            run.run
        );
    }
    let how = match hands.trim(&procs) {
        Ok(how) => how,
        Err(e) => return format!("{NOT} trim it: {e}"),
    };
    let after = read(&mut || hands.machine()).map_or(before, |found| found.2);
    format!(
        "{how}. Its {} processes held {} in RAM before and hold {} now. This only moves the memory to disk (the page file or swap): nothing is given back for good, and it comes back into RAM when the task goes on",
        procs.len(),
        size(before),
        size(after)
    )
}

/// `aeon run --wake RUN`: go on with a sleeping run in this process. With
/// `due`, wait first until its time has come; a wake by hand ends the wait.
pub fn go_on(
    run: &str,
    due: bool,
    hooks: &mut dyn super::EventCollector,
) -> io::Result<super::RunOutcome> {
    let state = crate::store::root()?;
    let pid = std::process::id();
    let own = (
        pid,
        host::started(pid).ok_or_else(|| io::Error::other("unknown start of this Aeon"))?,
    );
    let none = || io::Error::other(format!("no run {run} sleeps"));
    if due {
        // Until its time has come; who wakes it by hand ends the wait.
        loop {
            let all = read(&state)?;
            let s = all.iter().find(|s| s.run == run).ok_or_else(none)?;
            let until = s.until.filter(|_| s.waking.is_none());
            match until.ok_or_else(|| io::Error::other("it is woken by hand"))? {
                t if t <= condition::clock() => break,
                _ => std::thread::sleep(Duration::from_secs(1)),
            }
        }
    }
    let lives = super::slow::lives;
    let sleeper = claim(&state, run, own, &host::boot_id(), lives)?.ok_or_else(none)?;
    let started = (|| {
        // A run that got its end meanwhile has nothing to go on with.
        if ended(&sleeper.log) {
            forget(&state, run)?;
            let why = format!("the log of run {run} says that it has ended");
            return Err(io::Error::other(why));
        }
        std::env::set_current_dir(&sleeper.cwd).map_err(|e| {
            let dir = sleeper.cwd.display();
            io::Error::new(e.kind(), format!("its folder {dir} cannot be entered: {e}"))
        })?;
        let (task, req, woken) = request(&sleeper, condition::clock(), TOOLS)?;
        crate::protocol::dispatch::execute_woken(task, req, hooks, woken)
    })();
    // A run that did not come to go on sleeps on, and says why.
    if let Err(e) = &started {
        release(&state, run, own, &e.to_string())?;
    }
    started
}

/// The task, the request and what it goes on from, for a sleeper that is
/// woken at `now`.
pub(crate) fn request(
    s: &Sleeper,
    now: u64,
    tools: &'static [Tool],
) -> io::Result<(crate::protocol::a2a::Task, RunRequest, Woken)> {
    let bad = |why: String| io::Error::other(format!("{} cannot go on: {why}", s.run));
    let task = crate::protocol::a2a::Task::from_value(&s.a2a).map_err(bad)?;
    let tool = tools.iter().find(|t| t.name == s.tool);
    let tool = tool.ok_or_else(|| bad(format!("this Aeon knows no tool {}", s.tool)))?;
    let line = tool.read(&s.args).map_err(|why| bad(format!("it {why}")))?;
    let args = tool.again(&line, &s.session, &word(&s.running));
    let args = args.map_err(|why| bad(format!("it {why}")))?;
    let limits = super::watchdog::Limits::lookup(&s.role, &s.size);
    let limits = limits.ok_or_else(|| bad("its role or size is not known".into()))?;
    // The clock of its timeout stood still while it slept, as in a pause.
    let left = |ms: u64| Duration::from_millis(ms.max(1000));
    let req = RunRequest {
        agent: s.agent.clone(),
        task: s.task.clone(),
        run_id: s.run.clone(),
        log_dir: s.log.clone(),
        prompt: None,
        accept: s.accept.clone(),
        limits,
        timeout: s.timeout_left_ms.map(left),
        program: s.program.clone().into(),
        args: args.into_iter().map(Into::into).collect(),
        error_patterns: s.error_patterns.clone(),
        // The word is an argument: nothing is read from who started Aeon.
        stdin: super::Input::Null,
        stop_on_tui: s.stop_on_tui,
    };
    let woken = Woken {
        used_ms: s.used_ms,
        paused_ms: s.paused_ms,
        slept_ms: now.saturating_sub(s.since),
        cpu_ms: s.cpu_ms,
        peak_memory: s.peak_memory,
        io_bytes: s.io_bytes,
        place: s.place,
        sleeps: s.sleeps,
        tool: s.tool.clone(),
        session: s.session.clone(),
        since: s.since,
    };
    Ok((task, req, woken))
}

#[cfg(test)]
#[path = "hibernate/tests.rs"]
mod tests;
