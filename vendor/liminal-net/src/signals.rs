//! POSIX signals for Liminal (docs/SIGNALS.md): one client API, two backends.
//!
//! - **POSIX** (Linux and other Unix): processes and process groups are signalled by `kill(2)` and `killpg(3)`, a
//!   nearly transparent pass-through. The receiver keeps its own `sigaction` handlers; nothing is queued here.
//! - **Network** (Windows, and Liminal objects everywhere): every registered process, and each Liminal object, is a
//!   node on the network (`sig-pid-<pid>`, `sig-obj-<name>`), and a signal is a `fire` request to it. A process
//!   group is the set of registered processes naming that pgid.
//!
//! The client is synchronous: it runs its own runtime on background threads, so the caller needs no tokio. Callers
//! must not call it from inside a tokio runtime.

use crate::address;
use crate::axon::Reached;
use crate::errors::{NetError, NodeError};
use crate::hillock::{Call, Hillock};
use crate::idl::Interface;
use crate::key::{self, Key};
use crate::lifecycle::Timing;
use crate::message::Target;
use crate::node::{Node, NodeConfig, scope_text};
use crate::{Map, Value};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Remote delivery (another machine) is designed in (`SignalTarget` would gain a host) but stays off: only the local
/// transport is used.
pub const REMOTE_DELIVERY: bool = false;

/// The POSIX signal names, with Linux's numbers, which are the numbers on the wire.
const TABLE: &[(&str, i32)] = &[
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ILL", 4),
    ("TRAP", 5),
    ("ABRT", 6),
    ("BUS", 7),
    ("FPE", 8),
    ("KILL", 9),
    ("USR1", 10),
    ("SEGV", 11),
    ("USR2", 12),
    ("PIPE", 13),
    ("ALRM", 14),
    ("TERM", 15),
    ("STKFLT", 16),
    ("CHLD", 17),
    ("CONT", 18),
    ("STOP", 19),
    ("TSTP", 20),
    ("TTIN", 21),
    ("TTOU", 22),
    ("URG", 23),
    ("XCPU", 24),
    ("XFSZ", 25),
    ("VTALRM", 26),
    ("PROF", 27),
    ("WINCH", 28),
    ("IO", 29),
    ("PWR", 30),
    ("SYS", 31),
];
/// Aliases accepted by name.
const ALIASES: &[(&str, i32)] = &[("IOT", 6), ("POLL", 29), ("CLD", 17), ("UNUSED", 31)];
const RTMIN: i32 = 34;
const RTMAX: i32 = 64;

/// A signal, by its Linux number. Signal 0 is POSIX's existence check: delivered to nobody's queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Signal(i32);

impl Signal {
    pub const HUP: Signal = Signal(1);
    pub const INT: Signal = Signal(2);
    pub const QUIT: Signal = Signal(3);
    pub const KILL: Signal = Signal(9);
    pub const USR1: Signal = Signal(10);
    pub const USR2: Signal = Signal(12);
    pub const TERM: Signal = Signal(15);
    pub const CHLD: Signal = Signal(17);
    pub const CONT: Signal = Signal(18);
    pub const STOP: Signal = Signal(19);
    pub const TSTP: Signal = Signal(20);
    pub const WINCH: Signal = Signal(28);

    /// By number: 0, 1..=31 or RTMIN..=RTMAX (34..=64).
    pub fn from_number(n: i32) -> Option<Signal> {
        (n == 0 || (1..=31).contains(&n) || (RTMIN..=RTMAX).contains(&n)).then_some(Signal(n))
    }

    /// By name, as `kill -l` and `kill -s` take it: `TERM`, `SIGTERM`, `sigterm`, `RTMIN+3`, `RTMAX-1`, or a number.
    pub fn from_name(name: &str) -> Option<Signal> {
        let upper = name.trim().to_ascii_uppercase();
        let bare = upper.strip_prefix("SIG").unwrap_or(&upper);
        if let Ok(n) = bare.parse::<i32>() {
            return Signal::from_number(n);
        }
        if let Some(&(_, n)) = TABLE.iter().chain(ALIASES).find(|(s, _)| *s == bare) {
            return Some(Signal(n));
        }
        let rt = |rest: &str, base: i32, sign: i32| -> Option<Signal> {
            let mark = if sign > 0 { '+' } else { '-' };
            let off = match rest.strip_prefix(mark) {
                _ if rest.is_empty() => 0,
                Some(digits) if digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse::<i32>().ok()?,
                _ => return None,
            };
            Signal::from_number(base + sign * off).filter(|s| s.0 >= RTMIN)
        };
        if let Some(rest) = bare.strip_prefix("RTMIN") {
            return rt(rest, RTMIN, 1);
        }
        if let Some(rest) = bare.strip_prefix("RTMAX") {
            return rt(rest, RTMAX, -1);
        }
        None
    }

    pub fn number(self) -> i32 {
        self.0
    }

    /// Its name without `SIG`: `TERM`, `RTMIN+2`, `0`.
    pub fn name(self) -> String {
        if let Some(&(s, _)) = TABLE.iter().find(|(_, n)| *n == self.0) {
            return s.to_string();
        }
        match self.0 {
            0 => "0".to_string(),
            RTMIN => "RTMIN".to_string(),
            n => format!("RTMIN+{}", n - RTMIN),
        }
    }

    /// Every signal, in number order, without 0.
    pub fn all() -> impl Iterator<Item = Signal> {
        (1..=31).chain(RTMIN..=RTMAX).map(Signal)
    }

    /// This system's own number for it, for `kill(2)`.
    #[cfg(unix)]
    pub fn native(self) -> Option<i32> {
        let n = match self.0 {
            0 => 0,
            1 => libc::SIGHUP,
            2 => libc::SIGINT,
            3 => libc::SIGQUIT,
            4 => libc::SIGILL,
            5 => libc::SIGTRAP,
            6 => libc::SIGABRT,
            7 => libc::SIGBUS,
            8 => libc::SIGFPE,
            9 => libc::SIGKILL,
            10 => libc::SIGUSR1,
            11 => libc::SIGSEGV,
            12 => libc::SIGUSR2,
            13 => libc::SIGPIPE,
            14 => libc::SIGALRM,
            15 => libc::SIGTERM,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            16 => libc::SIGSTKFLT,
            17 => libc::SIGCHLD,
            18 => libc::SIGCONT,
            19 => libc::SIGSTOP,
            20 => libc::SIGTSTP,
            21 => libc::SIGTTIN,
            22 => libc::SIGTTOU,
            23 => libc::SIGURG,
            24 => libc::SIGXCPU,
            25 => libc::SIGXFSZ,
            26 => libc::SIGVTALRM,
            27 => libc::SIGPROF,
            28 => libc::SIGWINCH,
            29 => libc::SIGIO,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            30 => libc::SIGPWR,
            31 => libc::SIGSYS,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            n if (RTMIN..=RTMAX).contains(&n) => {
                let m = libc::SIGRTMIN() + (n - RTMIN);
                if m > libc::SIGRTMAX() {
                    return None;
                }
                m
            }
            _ => return None,
        };
        Some(n)
    }
}

impl std::fmt::Display for Signal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            0 => f.write_str("0"),
            _ => write!(f, "SIG{}", self.name()),
        }
    }
}

/// Whom a signal is for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SignalTarget {
    /// One process.
    Pid(u32),
    /// Every member of a process group.
    Group(u32),
    /// A Liminal object, by its registered name: always over the network.
    Object(String),
}

impl SignalTarget {
    /// As it travels: `pid:42`, `group:42`, `object:name`.
    pub fn to_text(&self) -> String {
        match self {
            SignalTarget::Pid(p) => format!("pid:{p}"),
            SignalTarget::Group(g) => format!("group:{g}"),
            SignalTarget::Object(o) => format!("object:{o}"),
        }
    }

    pub fn from_text(text: &str) -> Option<SignalTarget> {
        let (kind, rest) = text.split_once(':')?;
        match kind {
            "pid" => rest.parse().ok().map(SignalTarget::Pid),
            "group" => rest.parse().ok().map(SignalTarget::Group),
            "object" if !rest.is_empty() => Some(SignalTarget::Object(rest.to_string())),
            _ => None,
        }
    }
}

/// What a send may carry besides the signal (`Signals::send_with`). The default carries nothing: as `send`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendOptions {
    /// A request id: a receiver drops a second fire with an id it has seen (at-least-once delivery may repeat one).
    pub id: Option<String>,
    /// A value carried with the signal, as `sigqueue(3)`'s: over the network on every system, and by `sigqueue` to a
    /// process under POSIX on Linux (groups and other Unix refuse it).
    pub value: Option<i64>,
}

impl SendOptions {
    /// A fresh random request id.
    pub fn new_id() -> String {
        crate::handshake::nonce()
    }
}

/// How many request ids a receiver remembers to drop repeats.
const SEEN_IDS: usize = 1024;

/// A receiver's check on each signal before it is queued (`Handle::admit_with`): `Err(why)` reaches the sender as
/// `Outcome::Refused(why)`.
pub type Admit = Arc<dyn Fn(&Fire) -> Result<(), String> + Send + Sync>;

/// One signal as the receiver gets it: `Fire{signal, sender, target}`, and the sender's `id` and `value` if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fire {
    pub signal: Signal,
    /// The sending process's pid, as its authenticated hello gave it.
    pub sender: u32,
    /// The sending node's name.
    pub sender_node: String,
    /// What the sender addressed: the receiver's pid, its group, or its object name.
    pub target: SignalTarget,
    /// The sender's request id (`SendOptions::id`).
    pub id: Option<String>,
    /// The value sent with it (`SendOptions::value`).
    pub value: Option<i64>,
}

impl Fire {
    /// As a record: `{signal, name, sender: {pid, node}, target}`, with `id` and `value` when present.
    pub fn to_value(&self) -> Value {
        let mut v = serde_json::json!({
            "signal": self.signal.number(),
            "name": self.signal.name(),
            "sender": {"pid": self.sender, "node": self.sender_node},
            "target": self.target.to_text(),
        });
        if let Some(id) = &self.id {
            v["id"] = Value::from(id.clone());
        }
        if let Some(value) = self.value {
            v["value"] = Value::from(value);
        }
        v
    }
}

/// What `send` came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Delivered: to the process, or to every reachable member of the group (and their count).
    Delivered(usize),
    /// No such process, group or object.
    NoSuchTarget,
    /// The target exists and refused, or the system did (another user's process: EPERM).
    Refused(String),
}

/// Which way process and group targets go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// `kill(2)`/`killpg(3)`. Unix only.
    Posix,
    /// The node network.
    Network,
}

impl Backend {
    /// POSIX on Unix, the network on Windows.
    pub fn native() -> Backend {
        if cfg!(unix) { Backend::Posix } else { Backend::Network }
    }
}

/// A signal node lives as long as its handle: it never ends for want of synapses.
const FOREVER: Duration = Duration::from_secs(86_400 * 365 * 10);

/// The signal client.
pub struct Signals {
    // Built on first network use: a POSIX-only client starts no threads, so a caller that forks stays safe.
    runtime: std::sync::OnceLock<tokio::runtime::Runtime>,
    config: NodeConfig,
    sender: Node,
    backend: Backend,
}

impl Signals {
    /// The user's key and folder (LIMINAL_IPC_DIR), the native backend.
    pub fn from_env() -> io::Result<Signals> {
        let ipc_dir = key::ipc_dir();
        let key = match key::load_or_create(&ipc_dir) {
            Ok(key) => key,
            // Under POSIX, pids and groups need no key: a folder that can't hold one leaves only objects unreachable.
            Err(_) if Backend::native() == Backend::Posix => {
                let mut raw = [0u8; 32];
                getrandom::fill(&mut raw).map_err(|e| io::Error::other(e.to_string()))?;
                Key::from_bytes(crate::handshake::hex(&raw).into_bytes())
            }
            Err(e) => return Err(e),
        };
        let scope = ipc_dir.join("signals");
        Signals::with(ipc_dir, key, scope, Timing::from_env(), Backend::native())
    }

    /// A client on this folder, key and scope. Every process that signals the others must use the same three.
    pub fn with(ipc_dir: PathBuf, key: Key, scope: PathBuf, timing: Timing, backend: Backend) -> io::Result<Signals> {
        if backend == Backend::Posix && !cfg!(unix) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "POSIX signals need Unix"));
        }
        let config = NodeConfig {
            name: String::new(),
            kind: "signals".to_string(),
            scope,
            ipc_dir,
            key,
            timing,
        };
        let mut sender_config = config.clone();
        sender_config.name = format!("sig-send-{}-{}", std::process::id(), &crate::handshake::nonce()[..8]);
        let sender = Node::new(sender_config, Arc::new(Receiver::default()));
        Ok(Signals {
            runtime: std::sync::OnceLock::new(),
            config,
            sender,
            backend,
        })
    }

    fn runtime(&self) -> &tokio::runtime::Runtime {
        self.runtime.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("liminal-signals")
                .enable_all()
                .build()
                .expect("the signal client's runtime")
        })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Registers a process and its group. Under the POSIX backend nothing is served: the process keeps its own
    /// `sigaction` handlers, and the handle's queue stays empty (`Handle::is_native`).
    pub fn register(&self, pid: u32, pgid: u32) -> io::Result<Handle> {
        if self.backend == Backend::Posix {
            return Ok(Handle::native());
        }
        let mut handle = self.serve(format!("sig-pid-{pid}"))?;
        let member = self.group_dir(pgid).join(pid.to_string());
        std::fs::create_dir_all(member.parent().unwrap())?;
        std::fs::write(&member, b"")?;
        handle.member = Some(member);
        Ok(handle)
    }

    /// Registers a Liminal object by name; it receives over the network on every system.
    pub fn register_object(&self, name: &str) -> io::Result<Handle> {
        if name.is_empty() || name.contains(['/', '\\', ':']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an object's name has no / \\ or :",
            ));
        }
        self.serve(format!("sig-obj-{name}"))
    }

    /// Sends a signal. It blocks until delivered or refused.
    pub fn send(&self, target: &SignalTarget, signal: Signal) -> Outcome {
        self.send_with(target, signal, &SendOptions::default())
    }

    /// Opens a guard on a process for later sends (`send_pinned`): on Linux a pidfd, so a pid reused by another
    /// process after this one ended is never signalled. Pin right after the process is known to be the right one.
    pub fn pin(&self, pid: u32) -> io::Result<Pinned> {
        Pinned::open(pid)
    }

    /// Sends to a pinned process under POSIX, through its pidfd on Linux. A process that ended is `NoSuchTarget`,
    /// even if its pid now names another. Under the network backend it goes as `send` to the pid.
    pub fn send_pinned(&self, pinned: &Pinned, signal: Signal, options: &SendOptions) -> Outcome {
        if self.backend == Backend::Network {
            return self.send_with(&SignalTarget::Pid(pinned.pid), signal, options);
        }
        pinned.send(signal, options.value)
    }

    /// As `send`, with a request id and a value (`SendOptions`).
    pub fn send_with(&self, target: &SignalTarget, signal: Signal, options: &SendOptions) -> Outcome {
        match (target, self.backend) {
            (SignalTarget::Pid(p), Backend::Posix) => posix_kill(*p, signal, false, options.value),
            (SignalTarget::Group(g), Backend::Posix) => posix_kill(*g, signal, true, options.value),
            (SignalTarget::Pid(p), Backend::Network) => self.deliver(&format!("sig-pid-{p}"), target, signal, options),
            (SignalTarget::Object(o), _) => self.deliver(&format!("sig-obj-{o}"), target, signal, options),
            (SignalTarget::Group(g), Backend::Network) => {
                let dir = self.group_dir(*g);
                let mut members: Vec<u32> = std::fs::read_dir(&dir)
                    .map(|entries| {
                        entries
                            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
                            .collect()
                    })
                    .unwrap_or_default();
                members.sort_unstable();
                let (mut delivered, mut refused) = (0, None);
                for pid in members {
                    match self.deliver(&format!("sig-pid-{pid}"), target, signal, options) {
                        Outcome::Delivered(n) => delivered += n,
                        Outcome::NoSuchTarget => {
                            // a member that ended without dropping its handle
                            let _ = std::fs::remove_file(dir.join(pid.to_string()));
                        }
                        Outcome::Refused(why) => refused = Some(why),
                    }
                }
                match (delivered, refused) {
                    (0, Some(why)) => Outcome::Refused(why),
                    (0, None) => Outcome::NoSuchTarget,
                    (n, _) => Outcome::Delivered(n),
                }
            }
        }
    }

    /// How a registered process or object ended, as its registrant reported it (`Handle::report_exit`): `Ok(None)`
    /// while it runs or nothing was reported. Network registrations only; under POSIX use waitpid.
    pub fn status(&self, target: &SignalTarget) -> Result<Option<Exit>, Outcome> {
        let node = match target {
            SignalTarget::Pid(p) => format!("sig-pid-{p}"),
            SignalTarget::Object(o) => format!("sig-obj-{o}"),
            SignalTarget::Group(_) => return Err(Outcome::Refused("a group has no single status".into())),
        };
        let to = Target::new(&node, scope_text(&self.config.scope));
        let ask = || self.ask(&to, "status", vec![]).0;
        // a synapse found closed is opened again, once
        let answer = match ask() {
            Err(NetError::Closed) => ask(),
            answer => answer,
        };
        match answer {
            Ok(Asked::Answered(v)) => Ok(Exit::from_value(&v)),
            Ok(Asked::Nobody | Asked::Leaving) => Err(Outcome::NoSuchTarget),
            Err(e) => Err(Outcome::Refused(e.to_string())),
        }
    }

    fn group_dir(&self, pgid: u32) -> PathBuf {
        self.config
            .ipc_dir
            .join("signal-groups")
            .join(address::digest(&self.config.scope))
            .join(pgid.to_string())
    }

    fn serve(&self, name: String) -> io::Result<Handle> {
        let mut config = self.config.clone();
        config.name = name.clone();
        config.timing.start_wait = FOREVER;
        config.timing.grace = FOREVER;
        let queue = Arc::new(Queue::default());
        let node = Node::new(
            config,
            Arc::new(Receiver {
                queue: Some(queue.clone()),
            }),
        );
        let serving = self.runtime().spawn({
            let node = node.clone();
            async move { node.serve().await }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !node.is_listening() {
            if serving.is_finished() {
                let why = self.runtime().block_on(serving).unwrap_or_else(|e| e.to_string());
                return Err(io::Error::new(io::ErrorKind::AddrInUse, why));
            }
            if Instant::now() >= deadline {
                node.stop("never bound");
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{name} did not bind")));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(Handle {
            queue,
            node: Some(node),
            member: None,
        })
    }

    fn deliver(&self, node: &str, target: &SignalTarget, signal: Signal, options: &SendOptions) -> Outcome {
        let to = Target::new(node, scope_text(&self.config.scope));
        let mut record = serde_json::json!({"signal": signal.number(), "target": target.to_text()});
        // only when given: a record without them is the same as before
        if let Some(id) = &options.id {
            record["id"] = Value::from(id.clone());
        }
        if let Some(value) = options.value {
            record["value"] = Value::from(value);
        }
        // At least once: a synapse found closed is opened again and the signal sent again.
        let mut last = Outcome::NoSuchTarget;
        // The target had a request and closed without answering it. A node that unregisters answers everything it took
        // before it ends, so this one died of it: most often the signal ended it (its default action).
        let mut taken = false;
        for _ in 0..2 {
            let (answer, had_it) = self.ask(&to, "fire", vec![record.clone()]);
            last = match answer {
                Ok(Asked::Answered(_)) => return Outcome::Delivered(1),
                Ok(Asked::Nobody) if taken => return Outcome::Delivered(1),
                // one that can still say it is leaving did not die of the signal: its check outlived the drain
                Ok(Asked::Nobody | Asked::Leaving) => return Outcome::NoSuchTarget,
                Err(NetError::Refused(why)) => return Outcome::Refused(why),
                Err(NetError::Remote(e)) => return Outcome::Refused(e.message),
                Err(e) => {
                    taken |= had_it;
                    Outcome::Refused(e.to_string())
                }
            };
        }
        last
    }

    /// Asks a registration, over the synapse already open to it if there is one: its answer, and whether it may have
    /// taken the request. One that has unregistered and only drains its earlier work is never waited for.
    fn ask(&self, to: &Target, method: &str, args: Vec<Value>) -> (Result<Asked, NetError>, bool) {
        self.runtime().block_on(async {
            let remote = match self.sender.reach_once(to).await {
                Ok(Reached::Open(remote)) => remote,
                Ok(Reached::Securing(_)) => return (Ok(Asked::Leaving), false),
                Ok(Reached::Nobody) => return (Ok(Asked::Nobody), false),
                Err(e) => return (Err(e), false),
            };
            let (answer, taken) = remote.request_noting(method, args, Map::new()).await;
            let answer = match answer {
                Ok(value) => Ok(Asked::Answered(value)),
                Err(NetError::Remote(e)) if leaving(&e) => Ok(Asked::Leaving),
                // its own check refused: the synapse is as good as before
                Err(NetError::Remote(e)) => Err(NetError::Remote(e)),
                Err(e) => {
                    self.sender.inner.forget_remote(to, remote.inner.id);
                    Err(e)
                }
            };
            (answer, taken)
        })
    }
}

/// What asking a registration came to.
enum Asked {
    Answered(Value),
    /// It has unregistered, and is still there to say so.
    Leaving,
    Nobody,
}

/// The answer of a target that has unregistered and is draining its earlier work: this signal was not taken, and the
/// target is as good as gone. The runtime refuses new work with status 503 (`Node::stop`); a signal already past that
/// point finds the queue closed. A receiver's own check refuses with no status.
fn leaving(e: &NodeError) -> bool {
    e.status == Some(503) || e.kind == CLOSED
}

/// The kind of the refusal of a signal whose receiver unregistered while it was on its way.
const CLOSED: &str = "Closed";

#[cfg(unix)]
fn posix_kill(id: u32, signal: Signal, group: bool, value: Option<i64>) -> Outcome {
    let Some(n) = signal.native() else {
        return Outcome::Refused(format!("{signal} has no number on this system"));
    };
    let Ok(id) = libc::pid_t::try_from(id) else {
        return Outcome::NoSuchTarget;
    };
    if id <= 0 {
        // 0 and -1 mean "my group" and "everyone" to kill(2): never by accident here
        return Outcome::NoSuchTarget;
    }
    let rc = match value {
        // SAFETY: kill and killpg take plain integers.
        None => unsafe { if group { libc::killpg(id, n) } else { libc::kill(id, n) } },
        Some(_) if group => return Outcome::Refused("a value goes to one process, not a group".to_string()),
        Some(v) => match posix_sigqueue(id, n, v) {
            Some(rc) => rc,
            None => return Outcome::Refused("a value needs sigqueue (Linux)".to_string()),
        },
    };
    posix_result(rc)
}

#[cfg(unix)]
fn posix_result(rc: libc::c_int) -> Outcome {
    if rc == 0 {
        return Outcome::Delivered(1);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::ESRCH) => Outcome::NoSuchTarget,
        _ => Outcome::Refused(e.to_string()),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn sigval_of(value: i64) -> libc::sigval {
    // the value travels in sival_ptr's bits, as sigqueue's sival_int and sival_ptr share them
    libc::sigval {
        sival_ptr: value as usize as *mut libc::c_void,
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn posix_sigqueue(pid: libc::pid_t, n: libc::c_int, value: i64) -> Option<libc::c_int> {
    // SAFETY: sigqueue takes integers and a plain union.
    Some(unsafe { libc::sigqueue(pid, n, sigval_of(value)) })
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn posix_sigqueue(_: libc::pid_t, _: libc::c_int, _: i64) -> Option<libc::c_int> {
    None
}

#[cfg(not(unix))]
fn posix_kill(_: u32, _: Signal, _: bool, _: Option<i64>) -> Outcome {
    Outcome::Refused("POSIX signals need Unix".to_string())
}

/// A process pinned for sending (`Signals::pin`): on Linux an open pidfd, which keeps naming that process only.
pub struct Pinned {
    pid: u32,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fd: Option<std::os::fd::OwnedFd>,
}

impl Pinned {
    fn open(pid: u32) -> io::Result<Pinned> {
        let Ok(raw) = i32::try_from(pid) else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such process"));
        };
        if raw <= 0 {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such process"));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::fd::FromRawFd;
            // SAFETY: pidfd_open takes a pid and flags and returns a new descriptor or -1.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw, 0) };
            if fd >= 0 {
                // SAFETY: the descriptor is new and ours alone.
                let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as libc::c_int) };
                return Ok(Pinned { pid, fd: Some(fd) });
            }
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::ESRCH) => return Err(io::Error::new(io::ErrorKind::NotFound, "no such process")),
                // an older kernel: no guard, the pid alone
                Some(libc::ENOSYS) => return Ok(Pinned { pid, fd: None }),
                _ => return Err(e),
            }
        }
        #[allow(unreachable_code)]
        Ok(Pinned {
            pid,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            fd: None,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// True when sends go through a pidfd, so a reused pid is never reached.
    pub fn is_guarded(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            self.fd.is_some()
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            false
        }
    }

    fn send(&self, signal: Signal, value: Option<i64>) -> Outcome {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let Some(fd) = &self.fd {
            use std::os::fd::AsRawFd;
            let Some(n) = signal.native() else {
                return Outcome::Refused(format!("{signal} has no number on this system"));
            };
            let rc = match value {
                // SAFETY: pidfd_send_signal with a null siginfo acts as kill(2) on the pidfd's process.
                None => unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd.as_raw_fd(),
                        n,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    )
                },
                Some(v) => {
                    // SAFETY: a zeroed siginfo filled as sigqueue(3) fills it: SI_QUEUE, our pid and uid, the value.
                    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                    info.si_signo = n;
                    info.si_code = -1; // SI_QUEUE
                    let fields = &mut info as *mut libc::siginfo_t as *mut QueueInfo;
                    // SAFETY: QueueInfo is the kernel's layout of a SI_QUEUE siginfo's head; siginfo_t is larger.
                    unsafe {
                        (*fields).pid = libc::getpid();
                        (*fields).uid = libc::getuid();
                        (*fields).value = sigval_of(v);
                    }
                    // SAFETY: the siginfo lives across the call.
                    unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), n, &info, 0) }
                }
            };
            return posix_result(rc as libc::c_int);
        }
        #[cfg(unix)]
        {
            posix_kill(self.pid, signal, false, value)
        }
        #[cfg(not(unix))]
        {
            let _ = (signal, value);
            Outcome::Refused("POSIX signals need Unix".to_string())
        }
    }
}

/// The head of the kernel's siginfo for SI_QUEUE: signo, errno, code, then pid, uid and the value.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[repr(C)]
struct QueueInfo {
    signo: libc::c_int,
    errno: libc::c_int,
    code: libc::c_int,
    #[cfg(target_pointer_width = "64")]
    _pad: libc::c_int,
    pid: libc::pid_t,
    uid: libc::uid_t,
    value: libc::sigval,
}

/// How a registered process ended, as its registrant reports it (a wrapper that waited on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// It exited with this code.
    Code(i32),
    /// It was killed by this signal.
    Signaled(Signal),
}

impl Exit {
    fn to_value(self) -> Value {
        match self {
            Exit::Code(c) => serde_json::json!({"code": c}),
            Exit::Signaled(s) => serde_json::json!({"signal": s.number()}),
        }
    }

    fn from_value(v: &Value) -> Option<Exit> {
        if let Some(c) = v.get("code").and_then(Value::as_i64) {
            return i32::try_from(c).ok().map(Exit::Code);
        }
        let n = v.get("signal").and_then(Value::as_i64)?;
        Signal::from_number(i32::try_from(n).ok()?).map(Exit::Signaled)
    }
}

#[derive(Default)]
struct QueueState {
    exit: Option<Exit>,
    admit: Option<Admit>,
    seen: VecDeque<String>,
    fires: VecDeque<Fire>,
    woken: bool,
    closed: bool,
}

#[derive(Default)]
struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

/// A registered process's or object's node: it puts each signal on the queue, in arrival order.
#[derive(Default)]
struct Receiver {
    queue: Option<Arc<Queue>>,
}

impl Hillock for Receiver {
    fn interface(&self) -> Interface {
        Interface::new("liminal.Signals")
            .method("fire", &[("fire", "map")], "bool")
            .method("status", &[], "any")
    }

    fn request(&self, call: &Call<'_>, method: &str, args: Vec<Value>, _kwargs: Map) -> Result<Value, NodeError> {
        let Some(queue) = &self.queue else {
            return Err(NodeError::new("NotInInterface", method));
        };
        if method == "status" {
            let exit = queue.state.lock().unwrap().exit;
            return Ok(exit.map(Exit::to_value).unwrap_or(Value::Null));
        }
        let record = args.first().cloned().unwrap_or(Value::Null);
        let signal = record
            .get("signal")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .and_then(Signal::from_number)
            .ok_or_else(|| NodeError::new("BadSignal", "no such signal"))?;
        let target = record
            .get("target")
            .and_then(Value::as_str)
            .and_then(SignalTarget::from_text)
            .ok_or_else(|| NodeError::new("BadSignal", "no target"))?;
        let id = record.get("id").and_then(Value::as_str).map(str::to_string);
        let value = record.get("value").and_then(Value::as_i64);
        let fire = Fire {
            signal,
            sender: call.peer.pid,
            sender_node: call.peer.name.clone(),
            target,
            id,
            value,
        };
        let admit = queue.state.lock().unwrap().admit.clone();
        // the receiver's own check, outside the lock: its refusal goes back to the sender
        if let Some(admit) = admit {
            admit(&fire).map_err(|why| NodeError::new("Refused", why))?;
        }
        if signal.number() == 0 {
            return Ok(Value::Bool(true));
        }
        let mut state = queue.state.lock().unwrap();
        if state.exit.is_some() {
            return Err(NodeError::new("Exited", "the process has ended"));
        }
        if state.closed {
            return Err(NodeError::new(CLOSED, "the receiver unregistered"));
        }
        if let Some(id) = &fire.id {
            if state.seen.contains(id) {
                // a repeat of one already queued: delivered once
                return Ok(Value::Bool(true));
            }
            if state.seen.len() >= SEEN_IDS {
                state.seen.pop_front();
            }
            state.seen.push_back(id.clone());
        }
        state.fires.push_back(fire);
        drop(state);
        queue.ready.notify_all();
        Ok(Value::Bool(true))
    }

    /// Same user only: the handshake already proved the user's key, and the pipe or socket admits only this user.
    fn admits(&self, _peer: &crate::message::Peer) -> Result<(), String> {
        Ok(())
    }
}

/// A registration: its queue of signals. Dropping it unregisters.
pub struct Handle {
    queue: Arc<Queue>,
    node: Option<Node>,
    member: Option<PathBuf>,
}

/// Wakes a blocking `recv` from any thread.
#[derive(Clone)]
pub struct Waker(Arc<Queue>);

impl Waker {
    pub fn wake(&self) {
        self.0.state.lock().unwrap().woken = true;
        self.0.ready.notify_all();
    }
}

impl Handle {
    fn native() -> Handle {
        Handle {
            queue: Arc::new(Queue::default()),
            node: None,
            member: None,
        }
    }

    /// Under the POSIX backend: signals arrive by the process's own `sigaction`, never on this queue.
    pub fn is_native(&self) -> bool {
        self.node.is_none()
    }

    /// The node it is served as (`sig-pid-<pid>`, `sig-obj-<name>`), none under POSIX.
    pub fn node_name(&self) -> Option<&str> {
        self.node.as_ref().map(|n| n.name())
    }

    /// Reports how the registered process ended (a wrapper that registered it on its behalf and waited on it).
    /// Signals sent after this are refused; `Signals::status` reads it.
    pub fn report_exit(&self, exit: Exit) {
        self.queue.state.lock().unwrap().exit = Some(exit);
    }

    /// Sets the check each signal passes before it is queued; `Err(why)` refuses it and the sender gets
    /// `Outcome::Refused(why)`. Signal 0 is checked too. Under POSIX it has no effect (`is_native`).
    pub fn admit_with(&self, admit: impl Fn(&Fire) -> Result<(), String> + Send + Sync + 'static) {
        self.queue.state.lock().unwrap().admit = Some(Arc::new(admit));
    }

    /// The next signal, if one waits.
    pub fn try_recv(&self) -> Option<Fire> {
        self.queue.state.lock().unwrap().fires.pop_front()
    }

    /// Waits for the next signal. `None` when woken (`Waker::wake`) with nothing waiting.
    pub fn recv(&self) -> Option<Fire> {
        self.wait(None)
    }

    /// As `recv`, for at most `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Fire> {
        self.wait(Some(Instant::now() + timeout))
    }

    pub fn waker(&self) -> Waker {
        Waker(self.queue.clone())
    }

    fn wait(&self, deadline: Option<Instant>) -> Option<Fire> {
        let mut state = self.queue.state.lock().unwrap();
        loop {
            if let Some(fire) = state.fires.pop_front() {
                return Some(fire);
            }
            if state.woken || state.closed {
                state.woken = false;
                return None;
            }
            state = match deadline {
                None => self.queue.ready.wait(state).unwrap(),
                Some(d) => {
                    let now = Instant::now();
                    if now >= d {
                        return None;
                    }
                    self.queue.ready.wait_timeout(state, d - now).unwrap().0
                }
            };
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(member) = &self.member {
            let _ = std::fs::remove_file(member);
        }
        self.queue.state.lock().unwrap().closed = true;
        self.queue.ready.notify_all();
        if let Some(node) = &self.node {
            node.stop("unregistered");
        }
    }
}

#[cfg(all(test, unix))]
mod posix_tests {
    use super::*;

    #[test]
    fn a_posix_client_starts_no_runtime() {
        let s = Signals::with(
            std::env::temp_dir(),
            Key::from_bytes(vec![b'0'; 64]),
            std::env::temp_dir().join("signals"),
            Timing::from_env(),
            Backend::Posix,
        )
        .unwrap();
        let me = std::process::id();
        assert_eq!(
            s.send(&SignalTarget::Pid(me), Signal::from_number(0).unwrap()),
            Outcome::Delivered(1)
        );
        assert!(s.register(me, me).unwrap().is_native());
        // a caller that forks after this has no runtime threads to lose
        assert!(s.runtime.get().is_none());
    }

    fn posix() -> Signals {
        Signals::with(
            std::env::temp_dir(),
            Key::from_bytes(vec![b'0'; 64]),
            std::env::temp_dir().join("signals"),
            Timing::from_env(),
            Backend::Posix,
        )
        .unwrap()
    }

    #[test]
    fn a_value_goes_to_one_process_only() {
        let s = posix();
        let me = std::process::id();
        let zero = Signal::from_number(0).unwrap();
        let with = SendOptions {
            id: None,
            value: Some(7),
        };
        let expected = if cfg!(any(target_os = "linux", target_os = "android")) {
            Outcome::Delivered(1)
        } else {
            Outcome::Refused("a value needs sigqueue (Linux)".into())
        };
        assert_eq!(s.send_with(&SignalTarget::Pid(me), zero, &with), expected);
        assert!(matches!(
            s.send_with(&SignalTarget::Group(me), zero, &with),
            Outcome::Refused(_)
        ));
        assert!(s.runtime.get().is_none());
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_pinned_process_goes_through_its_pidfd() {
        let s = posix();
        let me = std::process::id();
        let pinned = s.pin(me).unwrap();
        assert!(pinned.is_guarded());
        let zero = Signal::from_number(0).unwrap();
        assert_eq!(
            s.send_pinned(&pinned, zero, &SendOptions::default()),
            Outcome::Delivered(1)
        );
        let with = SendOptions {
            id: None,
            value: Some(-3),
        };
        assert_eq!(s.send_pinned(&pinned, zero, &with), Outcome::Delivered(1));
        assert_eq!(s.pin(0).err().map(|e| e.kind()), Some(io::ErrorKind::NotFound));
        assert!(s.runtime.get().is_none());
    }

    #[test]
    fn sigval_keeps_the_value() {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        assert_eq!(sigval_of(-3).sival_ptr as usize as i64, -3);
    }
}
