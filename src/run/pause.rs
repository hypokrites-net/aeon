// SPDX-License-Identifier: BSD-3-Clause
//! A local pause is a request to a wrapper, never a signal to a PID
//! discovered in a log. Each wrapper owns its tree and its resume timer.
//! Only writers lock. Readers see the old or the new complete file.
use super::{RunRequest, condition, control, host, log, slow::Id};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant},
};

const FILE: &str = "pause.json";
const MAX: u64 = 4 << 20;
const BEAT: u64 = 300_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    All,
    Agent(String),
    Task(String),
    Run(String),
}

impl Selector {
    fn matches(&self, r: &Run) -> bool {
        match self {
            Self::All => true,
            Self::Agent(a) => a.eq_ignore_ascii_case(&r.agent),
            Self::Task(t) => *t == r.task || r.task.split_once("::").is_some_and(|(id, _)| id == t),
            Self::Run(id) => *id == r.id,
        }
    }
}

pub fn duration(s: &str) -> Option<u64> {
    let (n, unit) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let scale = match unit {
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return None,
    };
    let ms = n.parse::<u64>().ok()?.checked_mul(scale)?;
    (ms > 0 && ms <= 365 * 86_400_000).then_some(ms)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub selector: Selector,
    pub resume: bool,
    pub ms: Option<u64>,
}

impl Command {
    pub fn parse(resume: bool, words: &[String]) -> Option<(Self, bool)> {
        let mut selector = Selector::All;
        let mut json = false;
        let mut ms = None;
        let mut args = words.iter();
        while let Some(w) = args.next() {
            if w == "--json" && !json {
                json = true;
                continue;
            }
            let valid = |s: &&String| super::supervise::valid_stop_id(s) && !s.starts_with('-');
            if selector != Selector::All {
                return None;
            }
            selector = match w.as_str() {
                "--agent" => Selector::Agent(args.next().filter(valid)?.clone()),
                "--task" => Selector::Task(args.next().filter(valid)?.clone()),
                _ if !resume
                    && ms.is_none()
                    && w.starts_with(|c: char| c.is_ascii_digit())
                    && w.chars()
                        .skip_while(char::is_ascii_digit)
                        .all(|c| c.is_ascii_alphabetic())
                    && w.ends_with(|c: char| c.is_ascii_alphabetic()) =>
                {
                    ms = Some(duration(w)?);
                    continue;
                }
                _ if valid(&w) => Selector::Run(w.clone()),
                _ => return None,
            }
        }
        Some((
            Self {
                selector,
                resume,
                ms,
            },
            json,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Hold {
    pub until: Option<u64>,
}
impl Hold {
    fn active(self, now: u64) -> bool {
        self.until.is_none_or(|end| now < end)
    }
    fn notice(self) -> String {
        self.until
            .and_then(|end| chrono::DateTime::from_timestamp_millis(end.try_into().ok()?))
            .map(|t| format!("paused until {}", t.format("%Y-%m-%d %H:%M:%S UTC")))
            .unwrap_or_else(|| "paused until aeon resume".into())
    }
    pub(crate) fn label(self, now: u64) -> String {
        match self.until {
            None => "PAUSED".into(),
            Some(t) => {
                let secs = t.saturating_sub(now).div_ceil(1000);
                format!("PAUSED {}m{:02}s", secs / 60, secs % 60)
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Run {
    pub id: String,
    pub agent: String,
    pub task: String,
    pub wrapper: Id,
    pub root: Option<Id>,
    pub hold: Option<Hold>,
    pub sender: Option<u32>,
    pub paused: bool,
    pub error: Option<String>,
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Board {
    boot: String,
    since: u64,
    pub all: Option<Hold>,
    pub runs: Vec<Run>,
    builds: Vec<Build>,
}

impl Board {
    fn clean(&mut self, now: u64, boot: &str, boot_ms: u64, alive: impl Fn(Id) -> bool) {
        if self.boot != boot || self.since.saturating_add(2000) < boot_ms {
            *self = Self::default();
        }
        self.boot = boot.to_owned();
        if self.since == 0 {
            self.since = now;
        }
        self.keep(|r| alive(r.wrapper) && (!r.paused || r.root.is_none_or(&alive)));
        self.expire(now);
        self.builds
            .retain(|b| b.members.iter().copied().any(&alive));
    }

    /// Drop the other runs. A pause of everything that has a time stays for
    /// it; one without goes with the last run it held, so that a forgotten
    /// one does not hold new work for ever.
    fn keep(&mut self, stays: impl Fn(&Run) -> bool) {
        let held = !self.runs.is_empty();
        self.runs.retain(stays);
        if held && self.runs.is_empty() {
            self.all = self.all.filter(|h| h.until.is_some());
        }
    }

    fn expire(&mut self, now: u64) {
        self.all = self.all.filter(|h| h.active(now));
        for r in &mut self.runs {
            if r.hold.is_some_and(|h| !h.active(now)) {
                r.hold = None;
                r.sender = None;
                r.error = None;
            }
        }
    }

    fn register(&mut self, mut run: Run) {
        run.hold = self.all;
        self.runs.push(run);
    }

    fn ask(&mut self, cmd: &Command, now: u64, sender: u32) -> Vec<Run> {
        let hold = (!cmd.resume).then(|| Hold {
            until: cmd.ms.map(|ms| now.saturating_add(ms)),
        });
        if cmd.selector == Selector::All {
            self.all = hold;
        }
        let mut selected = vec![];
        for r in self.runs.iter_mut().filter(|r| cmd.selector.matches(r)) {
            r.hold = hold;
            r.error = None;
            r.sender = Some(sender);
            selected.push(r.clone());
        }
        selected
    }

    fn answer(&self, target: &Run) -> Option<String> {
        let Some(r) = self
            .runs
            .iter()
            .find(|r| r.wrapper == target.wrapper && r.id == target.id)
        else {
            return Some("already ended".into());
        };
        if let Some(e) = &r.error {
            return Some(format!("could not: {e}"));
        }
        if r.hold != target.hold {
            return Some("could not: superseded or expired".into());
        }
        if r.paused != r.hold.is_some() {
            return None;
        }
        Some(if r.paused { "paused" } else { "resumed" }.into())
    }

    pub fn header(&self) -> Option<Hold> {
        self.all
            .or_else(|| self.runs.iter().filter(|r| r.paused).find_map(|r| r.hold))
    }
}

fn read(state: &Path) -> io::Result<Board> {
    let file = match fs::File::open(state.join(FILE)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Board::default()),
        Err(e) => return Err(e),
    };
    Ok(serde_json::from_reader(file.take(MAX))?)
}

fn edit<T>(state: &Path, f: impl FnOnce(&mut Board) -> T) -> io::Result<T> {
    fs::create_dir_all(state)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("pause.lock"))?;
    lock.lock()?;
    let mut board = read(state)?;
    let old = board.clone();
    let result = f(&mut board);
    if old != board {
        let path = state.join(FILE);
        if board.runs.is_empty() && board.all.is_none() && board.builds.is_empty() {
            if path.try_exists()? {
                fs::remove_file(path)?;
            }
        } else {
            let data = serde_json::to_vec(&board)?;
            if data.len() as u64 >= MAX {
                return Err(io::Error::other("pause file too large"));
            }
            crate::files::replace(&path, &data)?;
        }
    }
    Ok(result)
}

fn update<T>(state: &Path, f: impl FnOnce(&mut Board) -> T) -> io::Result<T> {
    edit(state, |b| {
        b.clean(
            condition::clock(),
            &host::boot_id(),
            host::boot_ms(),
            super::slow::lives,
        );
        f(b)
    })
}

pub(crate) fn snapshot(state: &Path) -> io::Result<Board> {
    if !state.join(FILE).try_exists()? {
        return Ok(Board::default());
    }
    update(state, |b| b.clone())
}

pub fn notice(state: &Path) -> io::Result<Option<String>> {
    Ok(snapshot(state)?.all.map(Hold::notice))
}

/// Registration lasts exactly as long as this particular invocation.
pub(super) struct Ticket<'a> {
    state: &'a Path,
    wrapper: Id,
    next: Option<u64>,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let _ = edit(self.state, |b| b.keep(|r| r.wrapper != self.wrapper));
    }
}

impl<'a> Ticket<'a> {
    pub fn new(state: &'a Path, req: &RunRequest) -> io::Result<Self> {
        let pid = std::process::id();
        let wrapper = (
            pid,
            host::started(pid).ok_or_else(|| io::Error::other("unknown wrapper start"))?,
        );
        update(state, |b| {
            b.register(Run {
                wrapper,
                id: req.run_id.clone(),
                task: req.task.clone(),
                agent: req.agent.clone(),
                ..Default::default()
            })
        })?;
        Ok(Self {
            state,
            wrapper,
            next: None,
        })
    }

    fn change(&self, f: impl FnOnce(&mut Run)) -> io::Result<()> {
        edit(self.state, |b| {
            if let Some(r) = b.runs.iter_mut().find(|r| r.wrapper == self.wrapper) {
                f(r);
            }
        })
    }

    pub fn root(&self, pid: u32, start: Option<u64>) -> io::Result<()> {
        self.change(|r| r.root = start.map(|t| (pid, t)))
    }

    fn mine(&self, now: u64) -> io::Result<Option<Run>> {
        let find = |b: Board| b.runs.into_iter().find(|r| r.wrapper == self.wrapper);
        let r = find(read(self.state)?);
        if r.as_ref()
            .and_then(|r| r.hold)
            .is_some_and(|h| !h.active(now))
        {
            return edit(self.state, |b| {
                b.expire(now);
                find(b.clone())
            });
        }
        Ok(r)
    }

    /// Wait while a pause holds this run; false when it was stopped
    /// meanwhile. `control` names the run to those who stop it.
    pub fn before_start(
        &mut self,
        control: u64,
        hooks: &mut dyn super::EventCollector,
        actions: &mut log::ActionLog,
        mut clock: impl FnMut() -> u64,
        mut stopped: impl FnMut() -> bool,
        mut wait: impl FnMut(),
    ) -> io::Result<bool> {
        let mut waiting = false;
        loop {
            let now = clock();
            let run = self
                .mine(now)?
                .ok_or_else(|| io::Error::other("pause registration gone"))?;
            let Some(hold) = run.hold else {
                if waiting {
                    self.change(|r| r.paused = false)?;
                    hooks.paused(false);
                    self.next = None;
                    eprintln!("Aeon: resumed, starting command");
                }
                return Ok(true);
            };
            if !waiting {
                let message = format!("Aeon: {}, waiting before starting command", hold.notice());
                eprintln!("{message}");
                actions.line(
                    "waiting",
                    &log::join_fields(&[
                        log::field_str("message", &message),
                        log::field_str("agent", &run.agent),
                        log::field_str("task", &run.task),
                        log::field_u64("control", control),
                        super::book::wrapper_fields(),
                    ]),
                )?;
                self.change(|r| r.paused = true)?;
                hooks.paused(true);
                waiting = true;
            }
            self.heartbeat(now, true, actions, io::stderr())?;
            if stopped() {
                return Ok(false);
            }
            wait();
        }
    }

    pub fn request(&self, paused: bool, now: u64) -> io::Result<Option<control::Request>> {
        let Some(r) = self.mine(now)? else {
            return Ok(None);
        };
        Ok(r.request(paused))
    }

    pub fn acknowledge(
        &self,
        req: &control::Request,
        paused: bool,
        row: &serde_json::Value,
    ) -> io::Result<()> {
        self.change(|r| {
            r.paused = paused;
            if req.via != control::Via::Marker {
                r.hold = paused.then_some(Hold { until: None });
                r.error = None;
            } else if r.sender == req.sender_pid && r.hold.is_some() != paused {
                r.error = row["outcome"].as_str().map(str::to_owned);
            }
        })
    }

    pub fn heartbeat(
        &mut self,
        now: u64,
        paused: bool,
        actions: &mut log::ActionLog,
        mut outer: impl Write,
    ) -> io::Result<()> {
        if !paused {
            self.next = None;
            return Ok(());
        }
        let next = self.next.get_or_insert(now + BEAT);
        if now >= *next {
            *next = now + BEAT;
            actions.line("pause_heartbeat", &log::field_u64("at_ms", now))?;
            // The outer dispatch watchdog watches the redirected stderr file.
            let _ = writeln!(outer, "Aeon: still paused at {now} ms");
        }
        Ok(())
    }
}

impl Run {
    fn request(&self, paused: bool) -> Option<control::Request> {
        if self.hold.is_some() == paused || self.error.is_some() && !paused {
            return None;
        }
        let signal = crate::signals::by_name(if paused { "CONT" } else { "STOP" })?;
        Some(control::Request {
            signal,
            via: control::Via::Marker,
            sender_pid: self.sender,
            sender_node: None,
            id: None,
            value: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Build {
    name: String,
    members: Vec<Id>,
    hold: Hold,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Offer {
    pub name: String,
    pub pid: u32,
    start: u64,
    session: Id,
}

#[derive(Debug, Serialize)]
struct Outside {
    name: String,
    pid: u32,
    cpu_percent: Option<f64>,
    status: &'static str,
}

#[derive(Debug, Serialize)]
struct Answer {
    run_id: String,
    status: String,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Report {
    runs: Vec<Answer>,
    sessions: Vec<Outside>,
    pub offers: Vec<Offer>,
    notice: Option<String>,
}

impl Report {
    fn add(&mut self, run_id: &str, status: String) {
        self.runs.push(Answer {
            run_id: run_id.to_owned(),
            status,
        });
    }

    pub fn text(&self) -> String {
        let mut lines: Vec<_> = self.notice.iter().cloned().collect();
        lines.extend(
            self.runs
                .iter()
                .map(|a| format!("{}: {}", a.run_id, a.status)),
        );
        for s in &self.sessions {
            let cpu = s
                .cpu_percent
                .map(|n| format!("{n:.1}%"))
                .unwrap_or_else(|| "unknown".into());
            lines.push(format!("{} #{}: {}, CPU {cpu}", s.name, s.pid, s.status));
        }
        if lines.is_empty() {
            return "No matching runs".into();
        }
        lines.join("\n")
    }

    fn outside(&mut self, m: &condition::Machine, frame: &crate::Frame) {
        use super::acts::above;
        let managed = |pid| {
            m.procs.get(&pid).is_some_and(|p| p.wrapper)
                || above(m, pid).iter().any(|p| m.procs[p].wrapper)
        };
        for (id, (agent, tree)) in &frame.trees {
            if managed(id.pid) || m.procs.get(&id.pid).is_none_or(|p| p.start != id.start) {
                continue;
            }
            self.sessions.push(Outside {
                name: format!("{agent:?}"),
                pid: id.pid,
                cpu_percent: tree.host_share.map(|s| s * 100.),
                status: "not paused, started elsewhere",
            });
            for member in &tree.members {
                let Some(p) = m.procs.get(&member.pid) else {
                    continue;
                };
                if member.pid == id.pid
                    || p.start != member.start
                    || !builder(&p.name)
                    || p.stopped
                    || managed(member.pid)
                {
                    continue;
                }
                let parents = above(m, member.pid);
                if parents.contains(&id.pid)
                    && !parents
                        .iter()
                        .take_while(|&&pid| pid != id.pid)
                        .any(|pid| builder(&m.procs[pid].name))
                {
                    self.offers.push(Offer {
                        name: p.name.clone(),
                        pid: member.pid,
                        start: p.start,
                        session: (id.pid, id.start),
                    });
                }
            }
        }
    }
}

fn builder(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.strip_suffix(".exe").unwrap_or(&name),
        "cargo"
            | "rustc"
            | "cmake"
            | "ninja"
            | "make"
            | "gmake"
            | "msbuild"
            | "gcc"
            | "g++"
            | "clang"
            | "clang++"
            | "cl"
            | "link"
            | "lld"
            | "rust-lld"
    )
}

impl Offer {
    fn check(&self, m: &condition::Machine) -> io::Result<Vec<Id>> {
        let tree = super::acts::tree(m, self.pid, self.start)?;
        if m.procs
            .get(&self.session.0)
            .is_none_or(|s| s.start != self.session.1)
            || !super::acts::above(m, self.pid).contains(&self.session.0)
            || !builder(&self.name)
            || self.name != m.procs[&self.pid].name
            || tree
                .iter()
                .any(|(pid, _)| !builder(&m.procs[pid].name) || m.procs[pid].stopped)
        {
            return Err(io::Error::other(
                "build changed or contains non-build processes",
            ));
        }
        Ok(tree)
    }

    pub fn accept(&self, state: &Path) -> io::Result<String> {
        let mut held = vec![];
        let result = update(state, |b| -> io::Result<()> {
            let hold = b.all.ok_or_else(|| io::Error::other("pause ended"))?;
            let members = self.check(&condition::machine()?)?;
            for id in members {
                host::hold(&[id], true)?;
                held.push(id);
            }
            let live = super::acts::tree(&condition::machine()?, self.pid, self.start)?;
            if live.iter().any(|p| !held.contains(p)) {
                return Err(io::Error::other("build started more processes"));
            }
            if hold.until.is_some() {
                start_timer()?;
            }
            b.builds.push(Build {
                name: self.name.clone(),
                members: held.clone(),
                hold,
            });
            Ok(())
        })
        .and_then(|r| r);
        if let Err(e) = result {
            let _ = host::hold(&held, false);
            return Err(e);
        }
        Ok(format!("{} #{} paused", self.name, self.pid))
    }
}

// An outside build has no wrapper to wake it. Only after an explicit yes,
// leave a short-lived copy of Aeon to service timed builds.
fn start_timer() -> io::Result<()> {
    let mut child = timer_command()?.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn timer_command() -> io::Result<std::process::Command> {
    let mut cmd = crate::quiet::command(std::env::current_exe()?);
    crate::settings::hand(&mut cmd);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.arg("--internal-build-timer");
    Ok(cmd)
}

fn wake(b: &mut Board, now: u64, all: bool, report: &mut Report) {
    b.builds.retain(|build| {
        if !all && build.hold.active(now) {
            return true;
        }
        let result = host::hold(&build.members, false);
        let keep = result.is_err();
        report.add(
            &build.name,
            match result {
                Ok(()) => "resumed".into(),
                Err(e) => format!("could not: {e}"),
            },
        );
        keep
    })
}

pub fn timer() -> io::Result<()> {
    let state = crate::store::root()?;
    while update(&state, |b| {
        wake(b, condition::clock(), false, &mut Report::default());
        b.builds.iter().any(|b| b.hold.until.is_some())
    })? {
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

impl Command {
    pub(crate) fn run(&self, state: &Path) -> io::Result<Report> {
        let mut report = Report::default();
        let targets = update(state, |b| {
            let now = condition::clock();
            let targets = b.ask(self, now, std::process::id());
            if self.selector == Selector::All {
                wake(b, now, self.resume, &mut report);
                report.notice = Some(b.all.map_or_else(|| "Pause cleared".into(), Hold::notice));
            }
            targets
        })?;
        if targets.is_empty()
            && let Selector::Run(id) = &self.selector
        {
            let ended = condition::folder(state, id).is_some();
            report.add(
                id,
                if ended {
                    "already ended"
                } else {
                    "could not: unknown run ID"
                }
                .into(),
            );
        }
        let start = Instant::now();
        let mut pending = targets;
        while !pending.is_empty() {
            let board = snapshot(state)?;
            pending.retain(|target| {
                let answer = board.answer(target).or_else(|| {
                    (start.elapsed() >= Duration::from_secs(5))
                        .then(|| "could not: wrapper did not answer within 5s".into())
                });
                if let Some(answer) = answer {
                    report.add(&target.id, answer);
                    false
                } else {
                    true
                }
            });
            if !pending.is_empty() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if !self.resume && self.selector == Selector::All {
            match crate::live::pause_frame().and_then(|f| Ok((condition::machine()?, f))) {
                Ok((m, f)) => report.outside(&m, &f),
                Err(e) => report.add("outside sessions", format!("could not: {e}")),
            }
        }
        Ok(report)
    }

    pub fn execute(&self, json: bool) -> io::Result<i32> {
        let state = crate::store::root()?;
        let report = self.run(&state)?;
        report.tell(json, &state, &mut io::stdout().lock())
    }
}

impl Report {
    /// Say what was done, also when nobody reads it to the end, and offer to
    /// pause the builds outside. The exit code.
    fn tell(&self, json: bool, state: &Path, out: &mut impl Write) -> io::Result<i32> {
        use std::io::{BufRead, IsTerminal};
        let mut say = |line: &str| crate::print(out, &format!("{line}\n"));
        let mut failed = self.runs.iter().any(|r| r.status.starts_with("could not"));
        if json {
            say(&serde_json::to_string(self)?)?;
            return Ok(i32::from(failed));
        }
        say(&self.text())?;
        for offer in &self.offers {
            let prompt = format!("Pause build {} #{} separately?", offer.name, offer.pid);
            if !io::stdin().is_terminal() {
                say(&format!("{prompt} Skipped (no terminal)"))?;
                continue;
            }
            eprint!("{prompt} [y/N] ");
            io::stderr().flush()?;
            let mut yes = String::new();
            io::stdin().lock().take(32).read_line(&mut yes)?;
            if matches!(yes.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                match offer.accept(state) {
                    Ok(line) => {
                        say(&line)?;
                    }
                    Err(e) => {
                        failed = true;
                        eprintln!("could not: {e}");
                    }
                }
            }
        }
        Ok(i32::from(failed))
    }
}

/// Pause everything in the state dir of a test.
#[cfg(test)]
pub(super) fn hold_all(state: &Path) {
    let pause = Command::parse(false, &[]).unwrap().0;
    update(state, |b| b.ask(&pause, condition::clock(), 1)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::test_dir;

    #[test]
    fn the_timer_gets_the_ledger_that_the_settings_name() {
        let home = crate::scratch::test_dir("pause-settings");
        let _trial = crate::settings::tests::trial(&home, "[ledger]\nfolder = ~");
        let command = timer_command().unwrap();
        let named = (crate::settings::LEDGER.as_ref(), Some(home.as_os_str()));
        assert!(command.get_envs().any(|env| env == named));
    }

    fn run(pid: u32, agent: &str, task: &str) -> Run {
        Run {
            id: format!("r{pid}"),
            wrapper: (pid, 123),
            agent: agent.into(),
            task: task.into(),
            ..Default::default()
        }
    }
    fn command(selector: Selector) -> Command {
        Command {
            selector,
            ms: Some(50 * 60_000),
            resume: false,
        }
    }

    /// `aeon pause | head -1`: what is paused stays paused, and the exit
    /// code is that of the pause.
    #[test]
    fn a_reader_that_stops_early_does_not_stop_a_pause() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut report = Report::default();
        report.add("r1", "paused".into());
        for json in [true, false] {
            assert_eq!(report.tell(json, Path::new("."), &mut Closed).unwrap(), 0);
        }
        report.add("r2", "could not: gone".into());
        for json in [true, false] {
            assert_eq!(report.tell(json, Path::new("."), &mut Closed).unwrap(), 1);
        }
    }

    #[test]
    fn all_four_selectors_and_an_exit_between_request_and_answer() {
        let mut b = Board::default();
        b.register(run(1, "Codex", "T1::P"));
        b.register(run(2, "Grok", "T1::P"));
        b.register(run(3, "Codex", "T2::P"));
        for (selector, ids) in [
            (Selector::All, vec![1, 2, 3]),
            (Selector::Agent("codex".into()), vec![1, 3]),
            (Selector::Task("T1".into()), vec![1, 2]),
            (Selector::Run("r2".into()), vec![2]),
        ] {
            let mut copy = b.clone();
            let mut cmd = command(selector);
            let selected = copy.ask(&cmd, 100, 12);
            assert_eq!(
                selected.iter().map(|r| r.wrapper.0).collect::<Vec<_>>(),
                ids
            );
            assert_eq!(
                copy.runs.iter().filter(|r| r.hold.is_some()).count(),
                ids.len()
            );
            assert_eq!(copy.answer(&selected[0]), None);
            cmd.resume = true;
            assert_eq!(copy.ask(&cmd, 200, 13).len(), ids.len());
            assert!(copy.runs.iter().all(|r| r.hold.is_none()));
            copy.runs.retain(|r| r.wrapper != selected[0].wrapper);
            assert_eq!(copy.answer(&selected[0]).as_deref(), Some("already ended"));
        }
    }

    #[derive(Default)]
    struct Tree(Vec<bool>);
    impl control::Tree for Tree {
        fn pause(&mut self) -> io::Result<&'static str> {
            self.0.push(true);
            Ok("fixture")
        }
        fn resume(&mut self) -> io::Result<&'static str> {
            self.0.push(false);
            Ok("fixture")
        }
        fn kill(&mut self) -> io::Result<()> {
            panic!("unexpected kill")
        }
    }

    #[test]
    fn two_aeons_one_pause_and_a_wrapper_wakes_alone() {
        let state = test_dir("pause-clock");
        let target = edit(&state, |b| {
            b.register(run(1, "Codex", "T1"));
            b.ask(&command(Selector::All), 10, 42).remove(0)
        })
        .unwrap();
        // The pausing Aeon has closed. Nothing it owned is kept open.
        let ticket = Ticket {
            state: &state,
            wrapper: target.wrapper,
            next: None,
        };
        let mut ctl = control::State::default();
        let mut tree = Tree::default();
        let apply = |ctl: &mut control::State, tree: &mut Tree, now| {
            let request = ticket.request(ctl.paused(), now).unwrap().unwrap();
            let (_, row) = ctl.handle(&request, tree, |_| false, now);
            ticket.acknowledge(&request, ctl.paused(), &row).unwrap();
            row
        };
        assert_eq!(apply(&mut ctl, &mut tree, 10)["outcome"], "paused");
        let second = edit(&state, |b| b.ask(&command(Selector::All), 20, 43).remove(0)).unwrap();
        assert_eq!(
            read(&state).unwrap().answer(&second).as_deref(),
            Some("paused")
        );
        assert!(ticket.request(true, 3_000_019).unwrap().is_none());
        assert_eq!(apply(&mut ctl, &mut tree, 3_000_020)["outcome"], "resumed");
        assert_eq!(tree.0, [true, false]);
        assert_eq!(ctl.paused_ms(4_000_000), 3_000_010);
        assert!(read(&state).unwrap().all.is_none());
        drop(ticket);
        assert!(!state.join(FILE).exists());
    }

    #[test]
    fn the_start_gate_waits_for_expiry_and_heartbeat_grows_the_watched_log() {
        let state = test_dir("pause-gate");
        edit(&state, |b| {
            b.ask(&command(Selector::All), 1, 10);
            b.register(run(2, "Codex", "T1"));
        })
        .unwrap();
        let mut ticket = Ticket {
            state: &state,
            wrapper: (2, 123),
            next: None,
        };
        let path = state.join("actions.jsonl");
        let mut log = log::ActionLog::create(&path, "r2").unwrap();
        let mut times = [1, 3_000_000, 3_000_001].into_iter();
        let mut waits = 0;
        let goes_on = ticket
            .before_start(
                7,
                &mut (),
                &mut log,
                || times.next().unwrap(),
                || false,
                || {
                    let b = read(&state).unwrap();
                    assert!(b.runs[0].paused && b.runs[0].root.is_none());
                    waits += 1;
                },
            )
            .unwrap();
        assert!(goes_on);
        assert_eq!(waits, 2);
        assert!(!read(&state).unwrap().runs[0].paused);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("waiting before starting command")
        );
        let mut outer = Vec::new();
        for i in 0..=12 {
            let before = fs::metadata(&path).unwrap().len();
            let size = outer.len();
            ticket
                .heartbeat(i * 300_000, true, &mut log, &mut outer)
                .unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len() > before, i > 0);
            assert_eq!(outer.len() > size, i > 0);
            let size = outer.len();
            ticket
                .heartbeat(i * 300_000 + 299_999, true, &mut log, &mut outer)
                .unwrap();
            assert_eq!(outer.len(), size);
        }
    }

    #[test]
    fn a_later_request_replaces_the_answer_to_an_earlier_one() {
        let mut b = Board::default();
        b.register(run(1, "Codex", "T1"));
        let first = b.ask(&command(Selector::All), 10, 42).remove(0);
        let second = b.ask(&command(Selector::All), 20, 43).remove(0);
        b.runs[0].paused = true;
        assert_eq!(
            b.answer(&first).as_deref(),
            Some("could not: superseded or expired")
        );
        assert_eq!(b.answer(&second).as_deref(), Some("paused"));
    }

    #[test]
    fn a_timed_pause_outlasts_the_last_run_and_holds_the_next() {
        let state = test_dir("pause-last");
        for (ms, stays) in [(Some(50 * 60_000), true), (None, false)] {
            let pause = Command {
                ms,
                ..command(Selector::All)
            };
            edit(&state, |b| {
                b.register(run(1, "Codex", "T1"));
                b.ask(&pause, 10, 42);
            })
            .unwrap();
            // The only run ends; by itself or, as `clean` sees it, killed.
            let mut killed = read(&state).unwrap();
            killed.clean(20, "", 0, |_| false);
            drop(Ticket {
                state: &state,
                wrapper: (1, 123),
                next: None,
            });
            for mut b in [killed, read(&state).unwrap()] {
                b.register(run(2, "Codex", "T2"));
                assert_eq!(b.runs.len(), 1);
                assert_eq!(b.runs[0].hold.is_some(), stays, "{ms:?}");
            }
        }
    }

    #[test]
    fn stale_markers_end_on_reboot_or_wrapper_exit() {
        let mut b = Board::default();
        b.clean(100, "boot", 10, |_| true);
        b.register(run(9, "Grok", "T2"));
        let untimed = Command {
            ms: None,
            ..command(Selector::All)
        };
        b.ask(&untimed, 100, 42);
        let mut missing = b.clone();
        missing.runs[0].root = Some((5, 2));
        missing.runs[0].paused = true;
        missing.clean(200, "boot", 10, |id| id == (9, 123));
        assert!(missing.runs.is_empty() && missing.all.is_none());
        for (boot, at, live) in [
            ("other", 10, true),
            ("boot", 5000, true),
            ("boot", 10, false),
        ] {
            let mut next = b.clone();
            next.clean(5100, boot, at, |_| live);
            assert!(next.runs.is_empty() && next.all.is_none());
        }
    }

    #[test]
    fn mcp_and_dispatch_see_the_same_deadline() {
        let state = test_dir("pause-dispatch");
        update(&state, |b| {
            b.ask(&command(Selector::All), condition::clock(), 55)
        })
        .unwrap();
        let why = notice(&state).unwrap().unwrap();
        assert!(why.starts_with("paused until ") && why.ends_with("UTC"));
        for (method, params) in [
            ("initialize", serde_json::json!({})),
            (
                "tools/call",
                serde_json::json!({"name":"dispatch","arguments":{}}),
            ),
        ] {
            let req = serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
            let reply = crate::mcp::handle(&state, &req.to_string()).unwrap();
            assert!(reply.to_string().contains(&why), "{reply}");
        }
        assert!(
            crate::mcp::protocol::dispatch_known(&state, &state, &Default::default())
                .unwrap_err()
                .contains(&why)
        );
        update(&state, |b| {
            b.ask(
                &Command {
                    resume: true,
                    ..command(Selector::All)
                },
                condition::clock(),
                42,
            )
        })
        .unwrap();
        assert_eq!(notice(&state).unwrap(), None);
    }

    #[test]
    fn only_named_builds_below_outside_sessions_are_offered() {
        let mut m = condition::Machine {
            own: 99,
            ..Default::default()
        };
        let mut frame = crate::Frame::default();
        let id = |pid| crate::Lifetime {
            pid,
            start: pid as u64,
            ..Default::default()
        };
        for (pid, parent, name) in [
            (1, 0, "Claude.exe"),
            (2, 1, "cargo.exe"),
            (3, 2, "rustc.exe"),
            (4, 0, "aeon.exe"),
            (5, 4, "codex.exe"),
            (6, 5, "cargo.exe"),
        ] {
            m.procs.insert(
                pid,
                condition::Proc {
                    parent,
                    start: pid as u64,
                    name: name.into(),
                    wrapper: pid == 4,
                    ..Default::default()
                },
            );
        }
        for (root, agent, ids) in [
            (1, crate::Agent::ClaudeCode, vec![1, 2, 3]),
            (5, crate::Agent::Codex, vec![5, 6]),
        ] {
            frame.trees.insert(
                id(root),
                (
                    agent,
                    crate::Tree {
                        members: ids.into_iter().map(id).collect(),
                        host_share: Some(0.12),
                        ..Default::default()
                    },
                ),
            );
        }
        let mut report = Report::default();
        report.outside(&m, &frame);
        assert_eq!(report.sessions.len(), 1);
        assert!(
            report
                .text()
                .contains("not paused, started elsewhere, CPU 12.0%")
        );
        assert_eq!(report.offers.len(), 1);
        let offer = &report.offers[0];
        assert_eq!(offer.name, "cargo.exe");
        assert_eq!(offer.check(&m).unwrap(), [(2, 2), (3, 3)]);
        m.procs.get_mut(&3).unwrap().name = "codex.exe".into();
        assert!(offer.check(&m).is_err());
        m.procs.get_mut(&2).unwrap().start = 9;
        assert!(offer.check(&m).is_err());
    }
}
