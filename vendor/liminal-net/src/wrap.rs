//! Wrapping any utility as a POSIX signal node (docs/SIGNALS.md "Wrappers").
//!
//! A wrapper spawns the utility, registers it on liminal-net under its pid and pgid, and turns each signal into what
//! the utility understands:
//! - **Unix**: real signals, passed straight through (`kill(2)`); under the POSIX backend senders signal the child
//!   directly and the wrapper only waits.
//! - **Windows**: INT -> Ctrl+C on the utility's console, QUIT -> Ctrl+Break, TERM/HUP -> a graceful close then
//!   termination after the grace period, KILL -> termination, STOP/TSTP/TTIN/TTOU -> suspend the whole job,
//!   CONT -> resume it, anything else -> the utility's signal map (run a command, write to stdin, or ignore;
//!   default: ignore and report).
//!
//! The utility and its descendants share one Windows job object: group signals reach all of them and nothing is
//! orphaned. Every action is taken at a safe point, between waits of the wrapper's loop, never inside a handler.
//! stdin, stdout and stderr are inherited; the exit code passes through, and death by signal N is reported over
//! liminal-net as `Exit::Signaled(N)` (`Signals::status`).

use crate::signals::{Exit, Handle, Signal, Signals};
use std::io;
use std::time::{Duration, Instant};

/// What the wrapper does with one signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Deliver the real signal (Unix).
    Native(Signal),
    /// Ctrl+C on the utility's console.
    CtrlC,
    /// Ctrl+Break on the utility's console.
    CtrlBreak,
    /// Ask it to close; terminate it if it is still running after the grace period.
    Graceful,
    /// Terminate it and its descendants now.
    Kill,
    /// Suspend the whole job.
    Suspend,
    /// Resume the whole job.
    Resume,
    /// Run this command line (not waited on).
    Run(String),
    /// Write these bytes to the utility's stdin.
    Stdin(Vec<u8>),
    /// Nothing; the wrapper reports it.
    Ignore,
}

/// A per-utility signal map (the format is in docs/SIGNALS.md):
///
/// ```text
/// # comment
/// grace = 5s            # or 250ms, or a bare number of milliseconds
/// USR1 = run some command line
/// USR2 = stdin reload\n # \n \t \\ escapes
/// WINCH = ignore
/// HUP = term            # any of: int, break, term, kill, stop, cont, ignore, default
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalMap {
    pub grace: Duration,
    entries: Vec<(Signal, Action)>,
}

impl Default for SignalMap {
    fn default() -> Self {
        SignalMap {
            grace: Duration::from_secs(5),
            entries: Vec::new(),
        }
    }
}

/// Signals no map may remap: POSIX does not let a program catch them either.
const FIXED: [Signal; 3] = [Signal::KILL, Signal::STOP, Signal::CONT];

impl SignalMap {
    pub fn parse(text: &str) -> Result<SignalMap, String> {
        let mut map = SignalMap::default();
        for (i, raw) in text.lines().enumerate() {
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            let at = |why: &str| format!("line {}: {why}", i + 1);
            let (key, value) = line.split_once('=').ok_or_else(|| at("expected KEY = VALUE"))?;
            let (key, value) = (key.trim(), value.trim());
            if key.eq_ignore_ascii_case("grace") {
                map.grace = parse_duration(value).ok_or_else(|| at("bad grace"))?;
                continue;
            }
            let signal = Signal::from_name(key).ok_or_else(|| at("no such signal"))?;
            if signal.number() == 0 || FIXED.contains(&signal) {
                return Err(at("KILL, STOP, CONT and 0 cannot be mapped"));
            }
            let (word, rest) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
            let rest = rest.trim();
            let action = match word.to_ascii_lowercase().as_str() {
                "run" if !rest.is_empty() => Action::Run(rest.to_string()),
                "stdin" => Action::Stdin(unescape(rest).into_bytes()),
                "ignore" => Action::Ignore,
                "int" => Action::CtrlC,
                "break" => Action::CtrlBreak,
                "term" => Action::Graceful,
                "kill" => Action::Kill,
                "stop" => Action::Suspend,
                "cont" => Action::Resume,
                "default" => {
                    map.entries.retain(|(s, _)| *s != signal);
                    continue;
                }
                _ => return Err(at("unknown action")),
            };
            map.entries.retain(|(s, _)| *s != signal);
            map.entries.push((signal, action));
        }
        Ok(map)
    }

    /// Does any entry write to the utility's stdin? Then its stdin is piped through the wrapper.
    pub fn wants_stdin(&self) -> bool {
        self.entries.iter().any(|(_, a)| matches!(a, Action::Stdin(_)))
    }

    /// What this signal does on Windows (and to any utility that is not a Unix process).
    pub fn plan(&self, signal: Signal) -> Action {
        if !FIXED.contains(&signal)
            && let Some((_, a)) = self.entries.iter().find(|(s, _)| *s == signal)
        {
            return a.clone();
        }
        match signal.number() {
            2 => Action::CtrlC,
            3 => Action::CtrlBreak,
            1 | 15 => Action::Graceful,
            9 => Action::Kill,
            19..=22 => Action::Suspend,
            18 => Action::Resume,
            _ => Action::Ignore,
        }
    }
}

fn strip_comment(line: &str) -> &str {
    // a # starts a comment only at the line's start or after whitespace, so `stdin a#b` keeps its #
    let b = line.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()) {
            return &line[..i];
        }
    }
    line
}

fn parse_duration(v: &str) -> Option<Duration> {
    if let Some(ms) = v.strip_suffix("ms") {
        return ms.trim().parse().ok().map(Duration::from_millis);
    }
    if let Some(s) = v.strip_suffix('s') {
        return s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|s| *s >= 0.0)
            .map(Duration::from_secs_f64);
    }
    v.parse().ok().map(Duration::from_millis)
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// A spawned utility, as the wrapper drives it. The real one is [`spawn`]'s; tests use a fake.
pub trait Child {
    fn pid(&self) -> u32;
    fn pgid(&self) -> u32;
    /// Has it ended? `Some(code)` once it has; the raw exit code (on Unix, `Exit` already decoded).
    fn try_wait(&mut self) -> io::Result<Option<Exit>>;
    /// Carry out one action. `Graceful` here is only the close request; the wrapper times the grace.
    fn act(&mut self, action: &Action) -> io::Result<()>;
    /// Does this child take real signals (Unix)? Then every signal is `Action::Native`.
    fn native_signals(&self) -> bool;
}

/// What happened to each signal, for the caller to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub signal: Signal,
    pub action: Action,
    pub result: Result<(), String>,
}

/// Windows' exit status of a console program ended by Ctrl+C.
pub const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;

/// The wrapper's loop: the child's registration, its pending termination, and its log.
pub struct Wrapper<C: Child> {
    child: C,
    handle: Handle,
    map: SignalMap,
    poll: Duration,
    /// The signal whose action ended (or will end) it, and when grace runs out.
    ending: Option<(Signal, Option<Instant>)>,
    pub log: Vec<Delivery>,
}

impl<C: Child> Wrapper<C> {
    /// Registers `child` on `signals` under its pid and pgid.
    pub fn new(signals: &Signals, child: C, map: SignalMap) -> io::Result<Wrapper<C>> {
        let handle = signals.register(child.pid(), child.pgid())?;
        Ok(Wrapper {
            child,
            handle,
            map,
            poll: Duration::from_millis(50),
            ending: None,
            log: Vec::new(),
        })
    }

    /// How often the child is checked while no signal arrives.
    pub fn poll(mut self, every: Duration) -> Self {
        self.poll = every;
        self
    }

    pub fn child(&self) -> &C {
        &self.child
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// Carries out one signal now (the loop calls this at its safe points).
    pub fn deliver(&mut self, signal: Signal) {
        let action = if self.child.native_signals() {
            Action::Native(signal)
        } else {
            self.map.plan(signal)
        };
        let result = self.child.act(&action).map_err(|e| e.to_string());
        if result.is_ok() {
            match action {
                Action::Kill => self.ending = Some((signal, None)),
                Action::Graceful if self.ending.is_none() => {
                    self.ending = Some((signal, Some(Instant::now() + self.map.grace)))
                }
                _ => {}
            }
        }
        self.log.push(Delivery { signal, action, result });
    }

    /// Terminates it if a graceful close has run out of grace. True when it did.
    pub fn check_grace(&mut self, now: Instant) -> bool {
        if let Some((signal, Some(deadline))) = self.ending
            && now >= deadline
        {
            self.ending = Some((signal, None));
            let result = self.child.act(&Action::Kill).map_err(|e| e.to_string());
            self.log.push(Delivery {
                signal,
                action: Action::Kill,
                result,
            });
            return true;
        }
        false
    }

    /// What its raw end means in POSIX terms.
    pub fn decode(&self, raw: Exit) -> Exit {
        match raw {
            Exit::Signaled(_) => raw,
            // terminated by us for a signal: killed by that signal
            Exit::Code(_) if matches!(self.ending, Some((_, None))) => Exit::Signaled(self.ending.unwrap().0),
            Exit::Code(c) if c as u32 == STATUS_CONTROL_C_EXIT => Exit::Signaled(Signal::INT),
            Exit::Code(_) => raw,
        }
    }

    /// Runs until the child ends; reports and returns how it ended. The registration lives on in the result, so
    /// `Signals::status` reads the exit until the caller drops it.
    pub fn run(mut self) -> io::Result<Finished> {
        loop {
            if let Some(raw) = self.child.try_wait()? {
                // signals that came in its last moment are still logged, not lost silently
                while let Some(fire) = self.handle.try_recv() {
                    self.log.push(Delivery {
                        signal: fire.signal,
                        action: Action::Ignore,
                        result: Err("the utility had ended".into()),
                    });
                }
                let exit = self.decode(raw);
                self.handle.report_exit(exit);
                return Ok(Finished {
                    exit,
                    log: self.log,
                    handle: self.handle,
                });
            }
            if let Some(fire) = self.handle.recv_timeout(self.poll) {
                self.deliver(fire.signal);
            }
            self.check_grace(Instant::now());
        }
    }
}

/// How a wrapped utility ended, the log of its signals, and its registration (drop it to unregister).
pub struct Finished {
    pub exit: Exit,
    pub log: Vec<Delivery>,
    pub handle: Handle,
}

/// The exit code a wrapper process itself ends with: the code, or 128+N for death by signal N (the shells' rule).
pub fn exit_code(exit: Exit) -> i32 {
    match exit {
        Exit::Code(c) => c,
        Exit::Signaled(s) => 128 + s.number(),
    }
}

/// Spawns `program args` as a wrapped utility, its stdio inherited. When the map writes to stdin, stdin is piped
/// instead and the wrapper copies its own stdin through, so both reach the utility.
pub fn spawn(program: &str, args: &[String], map: &SignalMap) -> io::Result<RealChild> {
    RealChild::spawn(program, args, map.wants_stdin())
}

type SharedStdin = std::sync::Arc<std::sync::Mutex<Option<std::process::ChildStdin>>>;

/// Pipes the wrapper's stdin into the child's; the map's writes share the same pipe.
fn pipe_stdin(child: &mut std::process::Child) -> SharedStdin {
    let shared: SharedStdin = std::sync::Arc::new(std::sync::Mutex::new(child.stdin.take()));
    let to = shared.clone();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut buf = [0u8; 8192];
        let mut input = io::stdin();
        while let Ok(n) = input.read(&mut buf) {
            let mut guard = to.lock().unwrap();
            let Some(pipe) = guard.as_mut() else { return };
            if n == 0 {
                *guard = None; // EOF passes through
                return;
            }
            if pipe.write_all(&buf[..n]).is_err() {
                return;
            }
        }
    });
    shared
}

fn write_stdin(stdin: &Option<SharedStdin>, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let Some(shared) = stdin else {
        return Err(io::Error::other("stdin is not piped"));
    };
    match shared.lock().unwrap().as_mut() {
        Some(pipe) => pipe.write_all(bytes).and_then(|_| pipe.flush()),
        None => Err(io::Error::other("the utility's stdin is closed")),
    }
}

#[cfg(unix)]
pub use unix::RealChild;
#[cfg(windows)]
pub use windows::RealChild;

#[cfg(unix)]
mod unix {
    use super::{Action, Child, SharedStdin};
    use crate::signals::{Exit, Signal};
    use std::io;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};

    /// A Unix child: it stays in the wrapper's process group, so the terminal's own signals reach it too.
    pub struct RealChild {
        child: std::process::Child,
        pgid: u32,
        stdin: Option<SharedStdin>,
    }

    impl RealChild {
        pub(super) fn spawn(program: &str, args: &[String], piped: bool) -> io::Result<RealChild> {
            let input = if piped { Stdio::piped() } else { Stdio::inherit() };
            let mut child = Command::new(program).args(args).stdin(input).spawn()?;
            let stdin = piped.then(|| super::pipe_stdin(&mut child));
            // SAFETY: getpgrp has no preconditions.
            let pgid = unsafe { libc::getpgrp() } as u32;
            Ok(RealChild { child, pgid, stdin })
        }
    }

    impl Child for RealChild {
        fn pid(&self) -> u32 {
            self.child.id()
        }
        fn pgid(&self) -> u32 {
            self.pgid
        }
        fn try_wait(&mut self) -> io::Result<Option<Exit>> {
            Ok(self.child.try_wait()?.map(|st| match (st.code(), st.signal()) {
                (Some(c), _) => Exit::Code(c),
                (None, Some(n)) => from_native(n).map(Exit::Signaled).unwrap_or(Exit::Code(128 + n)),
                (None, None) => Exit::Code(-1),
            }))
        }
        fn act(&mut self, action: &Action) -> io::Result<()> {
            match action {
                Action::Native(s) => {
                    let n = s.native().ok_or_else(|| io::Error::other("no such signal here"))?;
                    // SAFETY: kill with a positive pid of our own child.
                    if unsafe { libc::kill(self.child.id() as libc::pid_t, n) } == 0 {
                        Ok(())
                    } else {
                        Err(io::Error::last_os_error())
                    }
                }
                Action::Stdin(b) => super::write_stdin(&self.stdin, b),
                Action::Run(line) => Command::new("sh").args(["-c", line]).spawn().map(drop),
                Action::Ignore => Ok(()),
                _ => Err(io::Error::other("Unix children take real signals")),
            }
        }
        fn native_signals(&self) -> bool {
            true
        }
    }

    fn from_native(n: i32) -> Option<Signal> {
        Signal::all()
            .chain(std::iter::once(Signal::from_number(0)?))
            .find(|s| s.native() == Some(n))
    }
}

#[cfg(windows)]
mod windows {
    use super::{Action, Child, SharedStdin};
    use crate::signals::Exit;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, HWND, LPARAM, TRUE};
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    };

    /// The code a terminated job ends with; the wrapper reports it as death by the signal that ended it.
    const TERMINATED: u32 = 0x4000_0000;

    /// A Windows child in its own job object; it shares the wrapper's console, so Ctrl events reach it.
    pub struct RealChild {
        child: std::process::Child,
        job: HANDLE,
        stdin: Option<SharedStdin>,
    }

    // SAFETY: the job handle is only used through &mut self or &self calls that Windows makes thread-safe.
    unsafe impl Send for RealChild {}

    unsafe extern "system" fn swallow(_ctrl: u32) -> i32 {
        TRUE // the wrapper survives the Ctrl events it sends its own console
    }

    impl RealChild {
        pub(super) fn spawn(program: &str, args: &[String], piped: bool) -> io::Result<RealChild> {
            // SAFETY: plain Win32 calls on handles this function owns.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const _,
                    std::mem::size_of_val(&limits) as u32,
                );
                SetConsoleCtrlHandler(Some(swallow), TRUE);
                let child = match Command::new(program)
                    .args(args)
                    .stdin(if piped { Stdio::piped() } else { Stdio::inherit() })
                    .creation_flags(CREATE_SUSPENDED)
                    .spawn()
                {
                    Ok(c) => c,
                    Err(e) => {
                        CloseHandle(job);
                        return Err(e);
                    }
                };
                let mut me = RealChild {
                    child,
                    job,
                    stdin: None,
                };
                if piped {
                    me.stdin = Some(super::pipe_stdin(&mut me.child));
                }
                // in the job before its first instruction: every descendant is born inside it
                if AssignProcessToJobObject(job, me.child.as_raw_handle() as HANDLE) == FALSE {
                    let e = io::Error::last_os_error();
                    let _ = me.child.kill();
                    return Err(e);
                }
                me.threads(false)?;
                Ok(me)
            }
        }

        fn pids(&self) -> Vec<u32> {
            // SAFETY: a fixed-size buffer the call fills up to its length.
            unsafe {
                #[repr(C)]
                struct List {
                    head: JOBOBJECT_BASIC_PROCESS_ID_LIST,
                    more: [usize; 1023],
                }
                let mut list: List = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.job,
                    JobObjectBasicProcessIdList,
                    &mut list as *mut _ as *mut _,
                    std::mem::size_of::<List>() as u32,
                    std::ptr::null_mut(),
                );
                if ok == FALSE {
                    return vec![self.child.id()];
                }
                let n = list.head.NumberOfProcessIdsInList as usize;
                let base = list.head.ProcessIdList.as_ptr();
                (0..n.min(1024)).map(|i| *base.add(i) as u32).collect()
            }
        }

        /// Suspends (true) or resumes (false) every thread of every process in the job.
        fn threads(&self, suspend: bool) -> io::Result<()> {
            let pids = self.pids();
            // SAFETY: a snapshot walked by the documented protocol; each thread handle closed.
            unsafe {
                let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snap as isize == -1 {
                    return Err(io::Error::last_os_error());
                }
                let mut entry: THREADENTRY32 = std::mem::zeroed();
                entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
                let mut more = Thread32First(snap, &mut entry) != FALSE;
                while more {
                    if pids.contains(&entry.th32OwnerProcessID) {
                        let t = OpenThread(THREAD_SUSPEND_RESUME, FALSE, entry.th32ThreadID);
                        if !t.is_null() {
                            if suspend {
                                SuspendThread(t);
                            } else {
                                ResumeThread(t);
                            }
                            CloseHandle(t);
                        }
                    }
                    more = Thread32Next(snap, &mut entry) != FALSE;
                }
                CloseHandle(snap);
            }
            Ok(())
        }

        /// WM_CLOSE to every visible top-level window of the job's processes; how many got one.
        fn close_windows(&self) -> usize {
            struct Walk {
                pids: Vec<u32>,
                sent: usize,
            }
            unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> i32 {
                // SAFETY: data is the &mut Walk passed below, alive for the whole EnumWindows call.
                let walk = unsafe { &mut *(data as *mut Walk) };
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
                if walk.pids.contains(&pid) && unsafe { IsWindowVisible(hwnd) } != FALSE {
                    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
                    walk.sent += 1;
                }
                TRUE
            }
            let mut walk = Walk {
                pids: self.pids(),
                sent: 0,
            };
            // SAFETY: the callback only touches `walk` through the pointer given.
            unsafe { EnumWindows(Some(each), &mut walk as *mut Walk as LPARAM) };
            walk.sent
        }

        fn ctrl(&self, event: u32) -> io::Result<()> {
            // SAFETY: group 0 is every process on this console; the wrapper swallows its own copy.
            if unsafe { GenerateConsoleCtrlEvent(event, 0) } == FALSE {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for RealChild {
        fn drop(&mut self) {
            // SAFETY: the job is ours; closing it kills whatever is left in it (KILL_ON_JOB_CLOSE): no orphans.
            unsafe { CloseHandle(self.job) };
        }
    }

    impl Child for RealChild {
        fn pid(&self) -> u32 {
            self.child.id()
        }
        /// The job is the group: its leader's pid names it.
        fn pgid(&self) -> u32 {
            self.child.id()
        }
        fn try_wait(&mut self) -> io::Result<Option<Exit>> {
            Ok(self.child.try_wait()?.map(|st| Exit::Code(st.code().unwrap_or(-1))))
        }
        fn act(&mut self, action: &Action) -> io::Result<()> {
            match action {
                Action::CtrlC => self.ctrl(CTRL_C_EVENT),
                Action::CtrlBreak => self.ctrl(CTRL_BREAK_EVENT),
                // a console program has no window: Ctrl+Break is its nearest close request
                Action::Graceful => {
                    if self.close_windows() == 0 {
                        self.ctrl(CTRL_BREAK_EVENT)?;
                    }
                    Ok(())
                }
                Action::Kill => {
                    // SAFETY: our job handle.
                    if unsafe { TerminateJobObject(self.job, TERMINATED) } == FALSE {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                }
                Action::Suspend => self.threads(true),
                Action::Resume => self.threads(false),
                Action::Run(line) => Command::new("cmd").args(["/C", line]).spawn().map(drop),
                Action::Stdin(b) => super::write_stdin(&self.stdin, b),
                Action::Ignore => Ok(()),
                Action::Native(_) => Err(io::Error::other("Windows has no real signals")),
            }
        }
        fn native_signals(&self) -> bool {
            false
        }
    }
}
