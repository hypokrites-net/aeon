// SPDX-License-Identifier: BSD-3-Clause
//! The helper of admin mode (docs/proposals/admin-mode.md): this same
//! program under an internal command, started with the rights of the system
//! through the system's own question, so that Aeon itself stays a normal
//! program.
//!
//! The helper only reads, and it writes what it read to one pipe that goes
//! one way: records of one fixed length that hold numbers and nothing else.
//! It takes no argument, no input and no variable of the environment, reads
//! no setting and no file of a user, and starts no program. What it looks at
//! besides the events: its own rights, and on Windows which program its
//! parent is. Who may read the pipe is checked by the
//! system at both ends (`windows.rs`, `linux.rs`), never by a word in a
//! record.
use super::{
    Feed,
    admin::{Counters, Figure, MAX_PIDS, Reads, Source},
};
use crate::Event;
use std::{
    io::{self, Read, Write},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// The one word that makes this program the helper. Nothing follows it.
pub const COMMAND: &str = "--internal-admin-helper";
/// What the events' line names while the helper reads.
pub const NAME: &str = "admin helper";
/// Every record is this long.
pub const RECORD: usize = 16;
/// How often the helper writes when nothing happens, so that a pipe nobody
/// reads any more ends it within seconds.
pub const BEAT: Duration = Duration::from_secs(1);
/// Events written between two looks at the clock.
const BURST: usize = 256;
/// What the first record says: `AEONADM`, and the version of the records.
const MAGIC: u64 = 0x4145_4f4e_4144_4d01;
/// Bytes of the processes that were not counted apart.
const REST: u32 = u32::MAX;

/// Why a helper ended before it read anything: its exit code.
pub mod code {
    pub const NO_RIGHTS: u8 = 2;
    pub const ANOTHER: u8 = 3;
    pub const NO_ASKER: u8 = 4;
    pub const NO_SESSION: u8 = 5;
    pub const WRONG_CLIENT: u8 = 6;
    pub const NO_PIPE: u8 = 7;
}

/// The sentence for a helper that ended with this code.
pub fn ended(code: Option<i32>) -> String {
    let known = |c: u8| code == Some(i32::from(c));
    let why = if known(code::NO_RIGHTS) {
        "the helper was started without the rights"
    } else if known(code::ANOTHER) {
        "another Aeon has admin mode (one at a time), or another program holds its name"
    } else if known(code::NO_ASKER) {
        "the helper did not find the Aeon that asked for it (rights of another account do not see it)"
    } else if known(code::NO_SESSION) {
        "the helper could not start reading the system's events"
    } else if known(code::WRONG_CLIENT) {
        "another program was at the helper's pipe"
    } else if known(code::NO_PIPE) {
        "the helper could not make its pipe"
    } else {
        return match code {
            Some(code) => format!("the helper ended before it read anything (code {code})"),
            None => "the helper ended before it read anything".into(),
        };
    };
    why.into()
}

fn refusal(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why.into())
}

/// One record of the pipe. The list is fixed, and so is what each holds:
/// numbers of processes and counts of bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    /// The first one: the helper has the rights and reads; whether it
    /// counts the bytes of the network, and those of the disks.
    Hello {
        network: bool,
        disk: bool,
    },
    /// A process started. Parent 0: the helper's system does not say.
    Start {
        pid: u32,
        parent: u32,
    },
    Exit(u32),
    /// So many bytes more by this process.
    Bytes(u32, Figure, u64),
    /// Events were lost: look at all processes again.
    Lost,
    /// Events of this figure came in a layout nobody checked.
    Unknown(Figure),
    /// Nothing happened, and the helper lives.
    Beat,
}

const FIGURES: [Figure; 4] = [
    Figure::Sent,
    Figure::Received,
    Figure::Read,
    Figure::Written,
];

fn figure_at(at: u8) -> Option<Figure> {
    FIGURES.get(usize::from(at)).copied()
}

fn at_figure(figure: Figure) -> u8 {
    FIGURES.iter().position(|f| *f == figure).unwrap_or(0) as u8
}

impl Record {
    /// Kind, flags, two zeros, the process, a number: sixteen bytes.
    pub fn bytes(self) -> [u8; RECORD] {
        let (kind, flags, pid, value) = match self {
            Record::Hello { network, disk } => {
                (1, u8::from(network) | u8::from(disk) << 1, 0, MAGIC)
            }
            Record::Start { pid, parent } => (2, 0, pid, parent.into()),
            Record::Exit(pid) => (3, 0, pid, 0),
            Record::Bytes(pid, figure, bytes) => (4, at_figure(figure), pid, bytes),
            Record::Lost => (5, 0, 0, 0),
            Record::Unknown(figure) => (6, at_figure(figure), 0, 0),
            Record::Beat => (7, 0, 0, 0),
        };
        let mut raw = [0; RECORD];
        (raw[0], raw[1]) = (kind, flags);
        raw[4..8].copy_from_slice(&pid.to_le_bytes());
        raw[8..].copy_from_slice(&value.to_le_bytes());
        raw
    }

    /// None: not a record of this helper. Every part that a kind does not
    /// use must be zero, so nothing rides along.
    pub fn read(raw: &[u8; RECORD]) -> Option<Record> {
        let (kind, flags) = (raw[0], raw[1]);
        let pid = u32::from_le_bytes(raw[4..8].try_into().ok()?);
        let value = u64::from_le_bytes(raw[8..].try_into().ok()?);
        if raw[2..4] != [0, 0] {
            return None;
        }
        let record = match (kind, flags, pid, value) {
            (1, 0..=3, 0, MAGIC) => Record::Hello {
                network: flags & 1 != 0,
                disk: flags & 2 != 0,
            },
            (2, 0, pid, parent) => Record::Start {
                pid,
                parent: u32::try_from(parent).ok()?,
            },
            (3, 0, pid, 0) => Record::Exit(pid),
            (4, at, pid, bytes) => Record::Bytes(pid, figure_at(at)?, bytes),
            (5, 0, 0, 0) => Record::Lost,
            (6, at, 0, 0) => Record::Unknown(figure_at(at)?),
            (7, 0, 0, 0) => Record::Beat,
            _ => return None,
        };
        Some(record)
    }
}

/// A start or an end, as the helper's system tells it: numbers only. What
/// the process is, Aeon reads itself, with its own rights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Start { pid: u32, parent: u32 },
    Exit(u32),
}

/// What the helper reads with the rights.
pub struct Reading {
    pub events: Receiver<Seen>,
    /// Set where events were lost.
    pub lost: Arc<AtomicBool>,
    pub counters: Arc<Counters>,
    pub network: bool,
    pub disk: bool,
}

/// The helper's whole work: the first record, then starts and ends as they
/// come, and at every beat what was counted. It ends with an error when the
/// pipe is closed (Aeon turned the mode off, ended or was killed) or the
/// events end.
pub fn serve(reading: &Reading, out: &mut impl Write, beat: Duration) -> io::Result<()> {
    let hello = Record::Hello {
        network: reading.network,
        disk: reading.disk,
    };
    out.write_all(&hello.bytes())?;
    out.flush()?;
    let mut told = [false; 2];
    let mut next = Instant::now() + beat;
    loop {
        let wait = next.saturating_duration_since(Instant::now());
        match reading.events.recv_timeout(wait) {
            Ok(first) => {
                let mut one = first;
                for left in (0..BURST).rev() {
                    let record = match one {
                        Seen::Start { pid, parent } => Record::Start { pid, parent },
                        Seen::Exit(pid) => Record::Exit(pid),
                    };
                    out.write_all(&record.bytes())?;
                    if left == 0 {
                        break;
                    }
                    one = match reading.events.try_recv() {
                        Ok(more) => more,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return Err(over()),
                    };
                }
                out.flush()?;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(over()),
        }
        if Instant::now() >= next {
            next = Instant::now() + beat;
            counted(reading, out, &mut told)?;
        }
    }
}

fn over() -> io::Error {
    io::Error::other("the system's events ended")
}

/// What a beat writes: at most four records for each of [`MAX_PIDS`]
/// processes, four for the rest, and four more.
fn counted(reading: &Reading, out: &mut impl Write, told: &mut [bool; 2]) -> io::Result<()> {
    if reading.lost.swap(false, Ordering::AcqRel) {
        out.write_all(&Record::Lost.bytes())?;
    }
    let known = reading.counters.known();
    for (at, figure) in [(0, Figure::Sent), (1, Figure::Read)] {
        if !known[at] && !told[at] {
            told[at] = true;
            out.write_all(&Record::Unknown(figure).bytes())?;
        }
    }
    let (all, by_pid) = reading.counters.take();
    let mut rest = all;
    let parts = |b: &super::admin::Bytes| [b.sent, b.received, b.read, b.written];
    for (pid, bytes) in by_pid.iter().take(MAX_PIDS) {
        for (figure, bytes) in FIGURES.into_iter().zip(parts(bytes)) {
            if bytes != 0 {
                out.write_all(&Record::Bytes(*pid, figure, bytes).bytes())?;
            }
        }
        rest.sent = rest.sent.saturating_sub(bytes.sent);
        rest.received = rest.received.saturating_sub(bytes.received);
        rest.read = rest.read.saturating_sub(bytes.read);
        rest.written = rest.written.saturating_sub(bytes.written);
    }
    for (figure, bytes) in FIGURES.into_iter().zip(parts(&rest)) {
        if bytes != 0 {
            out.write_all(&Record::Bytes(REST, figure, bytes).bytes())?;
        }
    }
    out.write_all(&Record::Beat.bytes())?;
    out.flush()
}

/// The line from a helper: the system has said who is at its other end, and
/// its first record was read.
pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub network: bool,
    pub disk: bool,
    /// Dropped after the reading end is closed.
    pub guard: Option<Box<dyn Send>>,
}

/// Read the first record: what the helper counts. Anything else is not a
/// helper of this Aeon.
pub fn hello(read: &mut impl Read) -> io::Result<(bool, bool)> {
    let mut raw = [0; RECORD];
    read.read_exact(&mut raw)?;
    match Record::read(&raw) {
        Some(Record::Hello { network, disk }) => Ok((network, disk)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "what answered was not the helper",
        )),
    }
}

/// Ends the reading when the feed is dropped.
struct Closer(Arc<AtomicBool>);

impl Drop for Closer {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// The helper's records as a feed. `started` reads what a process is, with
/// this Aeon's own rights. A record that is none ends the feed: nothing is
/// guessed from a line that cannot be believed.
pub fn feed(line: Line, started: impl Fn(u32, u32) -> Event + Send + 'static) -> io::Result<Feed> {
    let (tx, events) = mpsc::sync_channel(4096);
    let lost = Arc::new(AtomicBool::new(false));
    let counters = Arc::<Counters>::default();
    let closed = Arc::new(AtomicBool::new(false));
    let (flag, bytes, over) = (lost.clone(), counters.clone(), closed.clone());
    let Line {
        mut read,
        network,
        disk,
        guard,
    } = line;
    thread::Builder::new()
        .name("admin-helper".into())
        .spawn(move || {
            let mut raw = [0; RECORD];
            // A beat comes every second, so a closed feed is seen in time.
            while !over.load(Ordering::Acquire) && read.read_exact(&mut raw).is_ok() {
                let event = match Record::read(&raw) {
                    Some(Record::Start { pid, parent }) => started(pid, parent),
                    Some(Record::Exit(pid)) => Event::Exit(pid),
                    Some(Record::Bytes(pid, figure, n)) => {
                        bytes.add(pid, figure, n);
                        continue;
                    }
                    Some(Record::Lost) => {
                        flag.store(true, Ordering::Release);
                        continue;
                    }
                    Some(Record::Unknown(figure)) => {
                        bytes.unknown(figure);
                        continue;
                    }
                    Some(Record::Beat) => continue,
                    // A second first record, or none of the list.
                    Some(Record::Hello { .. }) | None => break,
                };
                match tx.try_send(event) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => flag.store(true, Ordering::Release),
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
            // The pipe first: that ends the helper. Then what waits for it.
            drop(read);
            drop(guard);
        })?;
    Ok(Feed {
        name: NAME,
        events,
        lost,
        guard: Some(Box::new(Closer(closed))),
        reads: Some(Reads {
            counters,
            network,
            disk,
        }),
    })
}

/// What a start record's process is, read by this Aeon itself.
fn started(pid: u32, parent: u32) -> Event {
    #[cfg(windows)]
    return crate::run::deep::started(pid, parent);
    #[cfg(target_os = "linux")]
    return {
        let _ = parent;
        super::linux::observed(pid).map_or(Event::Exit(pid), |p| Event::Start(Some(p)))
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (pid, parent);
        Event::Start(None)
    }
}

/// The system's own question for the rights.
pub trait Prompt: Send + Sync {
    /// Why the question is not put on this computer; None when it can be.
    fn refuses(&self) -> Option<String>;
    /// It is asked on the terminal, which the view gives up meanwhile.
    fn on_terminal(&self) -> bool;
    /// Put the question and wait for the answer: the line of the helper,
    /// or why there is none.
    fn ask(&self) -> io::Result<Line>;
}

/// The question as this system puts it: the prompt of Windows, or sudo.
pub struct System;

impl Prompt for System {
    fn refuses(&self) -> Option<String> {
        checked().err()
    }

    fn on_terminal(&self) -> bool {
        cfg!(not(windows))
    }

    /// The check stands in front of the question itself, whoever calls:
    /// it is made again now, and the file that was checked is the one that
    /// is started.
    fn ask(&self) -> io::Result<Line> {
        #[cfg(windows)]
        return put(checked, windows::ask);
        #[cfg(target_os = "linux")]
        return put(checked, linux::ask);
        #[cfg(not(any(windows, target_os = "linux")))]
        put(checked, |_| Err(io::ErrorKind::Unsupported.into()))
    }
}

/// This program's file, by its resolved path, when the system may be asked
/// for the rights of a helper that is it: see `place`. Else the sentence
/// that says why not.
fn checked() -> Result<std::path::PathBuf, String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        let program = super::place::of_this_program()?;
        #[cfg(target_os = "linux")]
        if linux::sudo().is_none() {
            return Err(linux::NO_SUDO.into());
        }
        Ok(program)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    Err("Admin mode cannot ask for the rights on this system".into())
}

/// What stands before every question, whoever puts it. The program is
/// checked now, and the file that was checked is the one that `start` is
/// given to start. A helper is a program that is started, and an Aeon that
/// has the rights starts none: the one place that decides it is asked.
fn put(
    check: impl FnOnce() -> Result<std::path::PathBuf, String>,
    start: impl FnOnce(&std::path::Path) -> io::Result<Line>,
) -> io::Result<Line> {
    let program = check().map_err(refusal)?;
    crate::rights::may_start()?;
    start(&program)
}

enum State {
    Idle,
    Asking,
    Answered(io::Result<Line>),
}

/// One question at a time, shared by the key that asks (the view's thread)
/// and the readings that take the answer (the look's thread).
pub struct Asker {
    prompt: Box<dyn Prompt>,
    state: Mutex<State>,
}

impl Asker {
    pub fn new(prompt: Box<dyn Prompt>) -> Arc<Self> {
        Arc::new(Self {
            prompt,
            state: Mutex::new(State::Idle),
        })
    }

    /// The one of this process.
    pub fn system() -> &'static Arc<Asker> {
        static ASKER: OnceLock<Arc<Asker>> = OnceLock::new();
        ASKER.get_or_init(|| Self::new(Box::new(System)))
    }

    pub fn on_terminal(&self) -> bool {
        self.prompt.on_terminal()
    }

    fn set(&self, state: State) {
        if let Ok(mut held) = self.state.lock() {
            *held = state;
        }
    }

    /// Put the question, unless one is open. On the terminal this waits
    /// for the answer; elsewhere a thread of its own does, and the screen
    /// goes on. The answer is taken by [`Helper`].
    pub fn ask(self: &Arc<Self>) {
        match self.state.lock() {
            Ok(mut state) if matches!(*state, State::Idle) => *state = State::Asking,
            _ => return,
        }
        if self.on_terminal() {
            return self.set(State::Answered(self.prompt.ask()));
        }
        let asker = self.clone();
        let work = move || asker.set(State::Answered(asker.prompt.ask()));
        if let Err(e) = thread::Builder::new().name("admin-ask".into()).spawn(work) {
            self.set(State::Answered(Err(e)));
        }
    }

    /// The question could not be put: say why in place of an answer.
    pub fn fail(&self, why: &str) {
        self.set(State::Answered(Err(refusal(why))));
    }

    /// The answer, once. None while the question is open; `idle` when
    /// none was put.
    fn take(&self, idle: Option<io::Result<Line>>) -> Option<io::Result<Line>> {
        let mut state = self.state.lock().ok()?;
        match std::mem::replace(&mut *state, State::Idle) {
            State::Idle => idle,
            State::Asking => {
                *state = State::Asking;
                None
            }
            State::Answered(answer) => Some(answer),
        }
    }
}

/// The helper as the second [`Source`]: this Aeon has no rights, and the
/// readings come from a helper once the system's question was answered.
pub struct Helper(pub Arc<Asker>);

impl Source for Helper {
    fn held(&self) -> bool {
        false
    }

    /// The answer when it is there. WouldBlock: the question is open, and
    /// [`Source::answer`] says later. Nothing is asked here.
    fn open(&mut self) -> io::Result<Feed> {
        let unasked = Err(io::ErrorKind::PermissionDenied.into());
        match self.0.take(Some(unasked)) {
            Some(line) => feed(line?, started),
            None => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    fn answer(&mut self) -> Option<io::Result<Feed>> {
        Some(self.0.take(None)?.and_then(|line| feed(line, started)))
    }

    fn question(&mut self) -> Option<Result<(), String>> {
        Some(self.0.prompt.refuses().map_or(Ok(()), Err))
    }
}

/// What the admin mode of this process reads from: itself when it has the
/// rights, else a helper that is asked for.
pub fn source() -> Box<dyn Source> {
    match crate::rights::held() {
        true => Box::new(super::admin::Own),
        false => Box::new(Helper(Asker::system().clone())),
    }
}

/// The helper itself: the whole of what this program does under
/// [`COMMAND`]. The exit code says why it ended before it read.
pub fn run() -> u8 {
    // Nothing of it goes to a terminal, a panic neither.
    std::panic::set_hook(Box::new(|_| {}));
    #[cfg(windows)]
    return windows::run();
    #[cfg(target_os = "linux")]
    return linux::run();
    #[cfg(not(any(windows, target_os = "linux")))]
    code::NO_RIGHTS
}

#[cfg(test)]
mod tests;
