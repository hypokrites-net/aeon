// SPDX-License-Identifier: BSD-3-Clause
//! Aeon without a window: the live view runs in a process that stays when its
//! window closes, and what the user starts is a relay between that process and
//! the terminal. Here are the messages between the two, the window that the
//! resident holds, and how a relay finds, starts and ends a resident.
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
#[path = "resident/linux.rs"]
mod os;
#[cfg(windows)]
#[path = "resident/windows.rs"]
mod os;
#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    //! No resident on this system: the view runs in one process.
    use std::{io, path::Path};
    pub struct Conn;
    impl super::Line for Conn {
        fn read(&self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn write_all(&self, _: &[u8]) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn close(&self) {}
    }
    pub struct Door;
    impl Door {
        pub fn open(_: &Path) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn accept(&mut self) -> io::Result<Conn> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
    pub fn connect(_: &Path) -> io::Result<Conn> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn start(_: &Path, _: &[&str], _: Option<&Path>) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn begin(_: &mut std::process::Command) -> io::Result<(std::process::Child, bool)> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn hush() -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn keep_ends() {}
    pub fn clear(_: &Path) {}
}

pub use os::{Conn, Door, connect};
pub(crate) use os::{begin, hush, keep_ends};

/// What the program is started with to be the resident.
pub const RESIDENT: &str = "--internal-resident";
/// The most that a message holds; a longer one ends the connection.
pub const LIMIT: usize = 1 << 20;
/// How long a relay waits for a resident before the view runs in its own
/// process.
const REACH: Duration = Duration::from_secs(3);
/// How long one that was started has to listen before another is started.
const AGAIN: Duration = Duration::from_millis(700);
/// How long a write to a window may take before the resident lets it go.
const WRITES: Duration = Duration::from_secs(10);
/// While no window has it the figures are read this often, or less.
pub(crate) const AWAY: Duration = Duration::from_secs(10);

pub const TAKEN: &str = "Aeon goes on in another window";
pub const BACKGROUND: &str =
    "Aeon goes on in the background: `aeon top` brings it back, `aeon top --quit` ends it";
pub const LOST: &str = "Aeon in the background ended or let go of this window";
const OTHER_VERSION: &str =
    "Aeon in the background was another version: it was ended and a new one started";
const OTHER_LOOK: &str =
    "Aeon in the background had the other look: it was ended and a new one started";
/// `aeon serve` is somebody's service: no window ends it for being another.
const SERVES_OTHER: &str =
    "`aeon serve` runs another version of Aeon here: start it anew to connect to it";
const SERVES_LOOK: &str =
    "this is the look `aeon serve` was started with: `look` in the settings chooses it";

/// Why a resident lets a window go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bye {
    /// It was quit, and is no more.
    Quit,
    /// Another window has it now.
    Taken,
    /// The user left it in the background.
    Background,
    /// It ended by an error.
    Fault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// The resident's first word: what it is.
    Welcome {
        version: String,
        program: String,
        panels: bool,
        /// It is `aeon serve`.
        serves: bool,
    },
    /// What the terminal shall show.
    Output(Vec<u8>),
    Bye(Bye),
    /// This window takes the view: its size, and the delay that was asked for
    /// in milliseconds (0: none).
    Take {
        size: (u16, u16),
        delay: u32,
    },
    /// What was typed.
    Input(Vec<u8>),
    Size(u16, u16),
    /// End the resident.
    Quit,
    /// What this terminal can show, before it takes the view.
    Face(Face),
}

/// What a terminal can show. The resident may have started without one, or in
/// another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Face {
    /// 0: not the panels. 1: them without colours, 2: with many, 3: with all.
    pub colours: u8,
    /// The colours of the classic view, 0 to 2.
    pub shade: u8,
    /// Characters beyond ASCII.
    pub signs: bool,
}

fn broken(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl Message {
    /// A kind, a length and so many bytes.
    pub fn bytes(&self) -> Vec<u8> {
        let (kind, body): (u8, Vec<u8>) = match self {
            Self::Welcome {
                version,
                program,
                panels,
                serves,
            } => {
                let mut body = vec![u8::from(*panels) | u8::from(*serves) << 1];
                let version = &version.as_bytes()[..version.len().min(255)];
                body.push(version.len() as u8);
                body.extend(version);
                body.extend(program.as_bytes());
                (1, body)
            }
            Self::Output(bytes) => (2, bytes.clone()),
            Self::Bye(bye) => (3, vec![*bye as u8]),
            Self::Take { size, delay } => {
                let mut body = Vec::from(size.0.to_le_bytes());
                body.extend(size.1.to_le_bytes());
                body.extend(delay.to_le_bytes());
                (4, body)
            }
            Self::Input(bytes) => (5, bytes.clone()),
            Self::Size(columns, rows) => {
                let mut body = Vec::from(columns.to_le_bytes());
                body.extend(rows.to_le_bytes());
                (6, body)
            }
            Self::Quit => (7, Vec::new()),
            Self::Face(face) => (8, vec![face.colours, face.shade, u8::from(face.signs)]),
        };
        let mut all = vec![kind];
        all.extend((body.len() as u32).to_le_bytes());
        all.extend(body);
        all
    }

    fn of(kind: u8, body: Vec<u8>) -> io::Result<Self> {
        let pair = |at: usize| -> io::Result<u16> {
            let two = body
                .get(at..at + 2)
                .ok_or_else(|| broken("a short message"))?;
            Ok(u16::from_le_bytes([two[0], two[1]]))
        };
        let text = |bytes: &[u8]| {
            String::from_utf8(bytes.to_vec()).map_err(|_| broken("a message that is no text"))
        };
        Ok(match kind {
            1 => {
                let (&about, rest) = body.split_first().ok_or_else(|| broken("no look"))?;
                let (&len, rest) = rest.split_first().ok_or_else(|| broken("no version"))?;
                let cut = usize::from(len);
                if about > 3 || rest.len() < cut {
                    return Err(broken("a welcome that is none"));
                }
                Self::Welcome {
                    version: text(&rest[..cut])?,
                    program: text(&rest[cut..])?,
                    panels: about & 1 != 0,
                    serves: about & 2 != 0,
                }
            }
            2 => Self::Output(body),
            3 => Self::Bye(match body[..] {
                [0] => Bye::Quit,
                [1] => Bye::Taken,
                [2] => Bye::Background,
                [3] => Bye::Fault,
                _ => return Err(broken("an unknown goodbye")),
            }),
            4 if body.len() == 8 => Self::Take {
                size: (pair(0)?, pair(2)?),
                delay: u32::from_le_bytes([body[4], body[5], body[6], body[7]]),
            },
            5 => Self::Input(body),
            6 if body.len() == 4 => Self::Size(pair(0)?, pair(2)?),
            7 if body.is_empty() => Self::Quit,
            8 => match body[..] {
                [colours @ 0..=3, shade @ 0..=2, signs @ 0..=1] => Self::Face(Face {
                    colours,
                    shade,
                    signs: signs == 1,
                }),
                _ => return Err(broken("an unknown terminal")),
            },
            _ => return Err(broken("an unknown message")),
        })
    }

    /// The next one of `from`. One that is cut, too long or unknown is an
    /// error, and whoever reads ends the connection then.
    pub fn read(from: &mut impl Read) -> io::Result<Self> {
        let mut head = [0; 5];
        from.read_exact(&mut head)?;
        let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > LIMIT {
            return Err(broken("a message that is too long"));
        }
        let mut body = vec![0; len];
        from.read_exact(&mut body)?;
        Self::of(head[0], body)
    }
}

/// A connection between a resident and a relay.
pub trait Line: Send + Sync {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;
    /// All of it, and not mixed with what another thread writes.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// Nothing more comes or goes; who waits on it here stops waiting.
    fn close(&self);
}

/// What comes over a line, to be read as messages.
pub struct Ear<'a>(pub &'a dyn Line);

impl Read for Ear<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

pub fn send(line: &dyn Line, message: &Message) -> io::Result<()> {
    line.write_all(&message.bytes())
}

/// What tells one resident's connection from another's: this user's and this
/// state folder's, so two state folders have two residents.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn mark(user: &str, state: &Path) -> String {
    use sha2::{Digest, Sha256};
    let state = std::fs::canonicalize(state).unwrap_or_else(|_| state.to_owned());
    let mut hash = Sha256::new();
    hash.update(user.as_bytes());
    hash.update([0]);
    hash.update(state.as_os_str().as_encoded_bytes());
    let hash = hash.finalize();
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// What the view of a resident sees of its window.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    /// The one that had it has it still.
    Here,
    /// Nobody has it: nothing is drawn.
    Away,
    /// Another terminal took it, with this delay in milliseconds (0: none):
    /// nothing is known of what it shows.
    New(u32),
}

type Held = Option<(u64, Arc<dyn Line>)>;

/// The window of a resident: at most one relay has it at a time.
pub(crate) struct Window {
    held: Mutex<Held>,
    ids: AtomicU64,
    /// Columns in the upper half, rows in the lower.
    size: AtomicU32,
    fresh: Mutex<Option<u32>>,
    /// What the terminal of the window can show, where it said so.
    face: Mutex<Option<Face>>,
    quit: AtomicBool,
    /// The view is no more: no window is taken from now on.
    over: AtomicBool,
    /// It ended by an error.
    fault: AtomicBool,
    /// Who asked it to end hears of the end by their line's.
    askers: Mutex<Vec<Arc<dyn Line>>>,
    panels: bool,
    serves: bool,
    program: String,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The program file of this process, as a resident and a relay compare it: a
/// new file in the same place is another one.
pub(crate) fn program() -> String {
    let own = std::env::current_exe().unwrap_or_default();
    let about = std::fs::metadata(&own).ok();
    let made = about.as_ref().and_then(|about| about.modified().ok());
    let made = made.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    let len = about.map_or(0, |about| about.len());
    let made = made.unwrap_or_default().as_nanos();
    format!("{} {len} {made}", own.to_string_lossy())
}

impl Window {
    pub fn new(panels: bool, serves: bool, program: String) -> Self {
        Self {
            held: Mutex::default(),
            ids: AtomicU64::new(1),
            size: AtomicU32::new(0),
            fresh: Mutex::default(),
            face: Mutex::default(),
            quit: AtomicBool::new(false),
            over: AtomicBool::new(false),
            fault: AtomicBool::new(false),
            askers: Mutex::default(),
            panels,
            serves,
            program,
        }
    }

    pub fn size(&self) -> (u16, u16) {
        let both = self.size.load(Ordering::SeqCst);
        ((both >> 16) as u16, both as u16)
    }

    pub fn face(&self) -> Option<Face> {
        *locked(&self.face)
    }

    /// The size of a view that begins before any window has taken it.
    pub fn begin(&self, size: (u16, u16)) {
        let none = self.size.load(Ordering::SeqCst) == 0;
        if none {
            self.resize(size);
        }
    }

    fn resize(&self, (columns, rows): (u16, u16)) {
        let both = u32::from(columns) << 16 | u32::from(rows);
        self.size.store(both, Ordering::SeqCst);
    }

    /// Whether it was asked to end.
    pub fn quitting(&self) -> bool {
        self.quit.load(Ordering::SeqCst)
    }

    pub fn ending(&self) -> bool {
        self.quitting() || self.over.load(Ordering::SeqCst)
    }

    /// Whether the view ended by an error.
    pub fn faulted(&self) -> bool {
        self.fault.load(Ordering::SeqCst)
    }

    pub fn seen(&self) -> Seen {
        // In this order: `take` sets them the other way round, so news of a
        // window is never taken for that of one that has gone.
        let fresh = locked(&self.fresh).take();
        let held = locked(&self.held).is_some();
        match fresh {
            Some(delay) if held => Seen::New(delay),
            _ if held => Seen::Here,
            _ => Seen::Away,
        }
    }

    fn holds(&self, id: u64) -> bool {
        locked(&self.held)
            .as_ref()
            .is_some_and(|(held, _)| *held == id)
    }

    /// The window is this line's from now on; who had it is told and let go.
    fn take(&self, id: u64, line: Arc<dyn Line>, size: (u16, u16), delay: u32) {
        let mut held = locked(&self.held);
        if self.ending() {
            return line.close();
        }
        let old = held.replace((id, line));
        drop(held);
        if let Some((_, old)) = old {
            let _ = send(&*old, &Message::Bye(Bye::Taken));
            old.close();
        }
        self.resize(size);
        *locked(&self.fresh) = Some(delay);
    }

    /// Nobody has it any more, when `id` had it.
    fn let_go(&self, id: u64) -> Option<Arc<dyn Line>> {
        let mut held = locked(&self.held);
        match &*held {
            Some((holder, _)) if *holder == id => held.take().map(|(_, line)| line),
            _ => None,
        }
    }

    /// One connection, from its first word to its end. Whatever is wrong with
    /// it ends the connection and nothing else. `typed` takes what the window
    /// types; false: the view is no more.
    pub fn serve(&self, line: Arc<dyn Line>, typed: &dyn Fn(u8) -> bool) {
        let id = self.ids.fetch_add(1, Ordering::SeqCst);
        let welcome = Message::Welcome {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            program: self.program.clone(),
            panels: self.panels,
            serves: self.serves,
        };
        // One that ends welcomes nobody: the caller waits for the next one.
        if !self.ending() && send(&*line, &welcome).is_ok() {
            let mut face = None;
            loop {
                match Message::read(&mut Ear(&*line)) {
                    Ok(Message::Face(said)) => face = Some(said),
                    Ok(Message::Take { size, delay }) => {
                        *locked(&self.face) = face;
                        self.take(id, line.clone(), size, delay);
                    }
                    Ok(Message::Input(bytes)) if self.holds(id) => {
                        if !bytes.into_iter().all(typed) {
                            break;
                        }
                    }
                    Ok(Message::Size(columns, rows)) if self.holds(id) => {
                        self.resize((columns, rows));
                    }
                    Ok(Message::Quit) => {
                        locked(&self.askers).push(line);
                        self.quit.store(true, Ordering::SeqCst);
                        return;
                    }
                    // Broken, too long, unknown, or not a relay's to say.
                    Ok(_) | Err(_) => break,
                }
            }
        }
        self.let_go(id);
        line.close();
    }

    /// Show these bytes in the window, when there is one. A window that does
    /// not take them is let go.
    pub fn show(&self, bytes: &[u8]) {
        let Some((id, line)) = locked(&self.held).clone() else {
            return;
        };
        for part in bytes.chunks(LIMIT / 4) {
            if send(&*line, &Message::Output(part.to_vec())).is_err() {
                if let Some(line) = self.let_go(id) {
                    line.close();
                }
                return;
            }
        }
    }

    /// Let the window go because the user said so. False: there is none.
    pub fn part(&self) -> bool {
        let Some((_, line)) = locked(&self.held).take() else {
            return false;
        };
        let _ = send(&*line, &Message::Bye(Bye::Background));
        line.close();
        true
    }

    /// The resident ends: the window hears why.
    pub fn end(&self, bye: Bye) {
        // Before the end itself: who sees that asks for this next.
        self.fault.fetch_or(bye == Bye::Fault, Ordering::SeqCst);
        self.over.store(true, Ordering::SeqCst);
        if let Some((_, line)) = locked(&self.held).take() {
            let _ = send(&*line, &Message::Bye(bye));
            line.close();
        }
    }
}

/// Why the view runs in the caller's own process.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Alone {
    /// Nothing is said: a replay, or no terminal.
    Silent,
    Said(&'static str),
}

pub(crate) const WITH_RIGHTS: &str =
    "with administrator rights Aeon does not stay in the background";
pub(crate) const NO_SERVICE: &str =
    "with administrator rights Aeon does not serve: start it as the account whose runs it shows";
pub(crate) const NEVER: &str = "the settings say background = never: Aeon ends with this window";

/// Whether the view may run in a resident; else why not.
pub(crate) fn choice(replay: bool, terminal: bool, rights: bool, never: bool) -> Result<(), Alone> {
    match () {
        () if replay || !terminal => Err(Alone::Silent),
        () if rights => Err(Alone::Said(WITH_RIGHTS)),
        () if never => Err(Alone::Said(NEVER)),
        () => Ok(()),
    }
}

/// A resident that a relay reached.
pub(crate) struct Reached {
    pub line: Arc<dyn Line>,
    pub panels: bool,
    /// What happened on the way, for the user.
    pub note: Option<&'static str>,
}

fn hello(state: &Path) -> io::Result<(Arc<dyn Line>, Message)> {
    let line: Arc<dyn Line> = Arc::new(connect(state)?);
    match Message::read(&mut Ear(&*line))? {
        welcome @ Message::Welcome { .. } => Ok((line, welcome)),
        _ => Err(broken("no welcome")),
    }
}

fn args(look: Option<bool>) -> Vec<&'static str> {
    let look = match look {
        Some(true) => "panels",
        Some(false) => "classic",
        None => "usual",
    };
    vec![RESIDENT, look]
}

/// The look that a resident was started with.
pub fn look(word: Option<&str>) -> Option<bool> {
    match word {
        Some("panels") => Some(true),
        Some("classic") => Some(false),
        _ => None,
    }
}

/// The resident of this user and state folder; one is started when there is
/// none, and one of another version, program file or look is asked to end
/// first. An error: why the view runs in this process instead.
pub(crate) fn reach(state: &Path, look: Option<bool>) -> Result<Reached, String> {
    let (tell, told) = std::sync::mpsc::channel();
    let end = Instant::now() + REACH;
    let state = state.to_owned();
    let work = move || {
        // Too late: what was found is closed again, and no window was taken.
        let _ = tell.send(find(&state, look, end));
    };
    let late = || "Aeon in the background did not answer within 3 seconds".to_owned();
    if std::thread::Builder::new().spawn(work).is_err() {
        return Err(late());
    }
    told.recv_timeout(REACH + Duration::from_millis(200))
        .unwrap_or_else(|_| Err(late()))
}

/// What a window does with the resident that it found, and what it says.
#[derive(Debug, PartialEq, Eq)]
enum Met {
    Take(Option<&'static str>),
    /// End it and start another.
    Replace(&'static str),
    /// Neither: the view runs in the window alone.
    Leave(&'static str),
}

/// `same`: it is this program. `looks`: it has the look that was asked for.
fn met(same: bool, looks: bool, serves: bool) -> Met {
    match (same, looks, serves) {
        (true, true, _) => Met::Take(None),
        (true, false, true) => Met::Take(Some(SERVES_LOOK)),
        (true, false, false) => Met::Replace(OTHER_LOOK),
        (false, _, true) => Met::Leave(SERVES_OTHER),
        (false, _, false) => Met::Replace(OTHER_VERSION),
    }
}

fn find(state: &Path, look: Option<bool>, end: Instant) -> Result<Reached, String> {
    let own = program();
    let (mut started, mut note) = (None::<Instant>, None);
    loop {
        match hello(state) {
            Ok((
                line,
                Message::Welcome {
                    version,
                    program,
                    panels,
                    serves,
                },
            )) => {
                let same = version == env!("CARGO_PKG_VERSION") && program == own;
                let looks = look.is_none_or(|look| look == panels);
                match met(same, looks, serves) {
                    Met::Take(said) => {
                        let note = note.or(said);
                        return Ok(Reached { line, panels, note });
                    }
                    Met::Leave(why) => return Err(why.to_owned()),
                    Met::Replace(why) => note = Some(why),
                }
                let _ = send(&*line, &Message::Quit);
                // Its end is the end of this line.
                while Message::read(&mut Ear(&*line)).is_ok() {}
            }
            Err(why) if why.kind() == io::ErrorKind::PermissionDenied => {
                return Err("Aeon's background connection is not this account's".to_owned());
            }
            // Once more after a while: the first one may have found one that
            // was about to end.
            Err(why) if gone(&why) && started.is_none_or(|at| at.elapsed() >= AGAIN) => {
                let program = std::env::current_exe();
                // Not in the caller's folder, which it would keep in use.
                let home = Some(state).filter(|s| s.is_absolute() && s.is_dir());
                let begun = program.and_then(|program| os::start(&program, &args(look), home));
                begun.map_err(|why| format!("Aeon could not start in the background: {why}"))?;
                started = Some(Instant::now());
            }
            Ok(_) | Err(_) => {}
        }
        if Instant::now() >= end {
            return Err("Aeon in the background did not answer within 3 seconds".to_owned());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Ask the resident of this state folder to end, and wait for it. False:
/// there is none. None is started.
pub(crate) fn quit(state: &Path) -> io::Result<bool> {
    let state = state.to_owned();
    let (tell, told) = std::sync::mpsc::channel();
    // On a thread of its own, as one that hangs never answers.
    std::thread::Builder::new().spawn(move || tell.send(ask_to_end(&state)))?;
    let late = "Aeon in the background was asked to end and has not yet";
    told.recv_timeout(Duration::from_secs(15))
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, late)))
}

fn ask_to_end(state: &Path) -> io::Result<bool> {
    let line = loop {
        match hello(state) {
            Ok((line, _)) => break line,
            Err(why) if why.kind() == io::ErrorKind::PermissionDenied => return Err(why),
            Err(why) if gone(&why) => return Ok(false),
            // Busy, or it ends already.
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
    };
    send(&*line, &Message::Quit)?;
    while Message::read(&mut Ear(&*line)).is_ok() {}
    Ok(true)
}

/// Whether a resident of this state folder lives, whatever it answers.
pub(crate) fn lives(state: &Path) -> bool {
    !matches!(connect(state), Err(why) if gone(&why))
}

/// Whether a resident that a window started lives in this state folder. No
/// `aeon serve` can begin there until it ends.
#[cfg(not(windows))]
pub(crate) fn in_the_way(state: &Path) -> bool {
    let state = state.to_owned();
    let (tell, told) = std::sync::mpsc::channel();
    // On a thread of its own, as one that hangs never answers.
    let ask = move || {
        matches!(
            hello(&state),
            Ok((_, Message::Welcome { serves: false, .. }))
        )
    };
    let begun = std::thread::Builder::new().spawn(move || tell.send(ask()));
    begun.is_ok() && told.recv_timeout(REACH).unwrap_or(false)
}

/// The process of `aeon serve` for this state folder, when it runs.
#[cfg(windows)]
pub(crate) fn serving(state: &Path) -> Option<u32> {
    let state = state.to_owned();
    let (tell, told) = std::sync::mpsc::channel();
    // On a thread of its own, as one that hangs never answers.
    let ask = move || {
        let line = connect(&state).ok()?;
        let is = Message::read(&mut Ear(&line)).ok()?;
        let serves = matches!(is, Message::Welcome { serves: true, .. });
        line.server().filter(|_| serves)
    };
    let begun = std::thread::Builder::new().spawn(move || tell.send(ask()));
    begun.ok()?;
    told.recv_timeout(REACH).ok()?
}

/// Whether the error says that nobody listens.
fn gone(why: &io::Error) -> bool {
    use io::ErrorKind::{ConnectionRefused, NotFound};
    matches!(why.kind(), NotFound | ConnectionRefused)
}

/// What a resident leaves behind when it ends, cleared by itself.
pub(crate) fn clear(state: &Path) {
    os::clear(state);
}

#[cfg(test)]
#[path = "resident/tests.rs"]
mod tests;
