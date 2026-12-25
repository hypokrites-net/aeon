// SPDX-License-Identifier: BSD-3-Clause
//! Clock, store I/O and terminal access stay outside the renderer. The view
//! reads the instance store, the OS and an event log (feed.rs), never the
//! current directory or planning.
use crate::{history::storage, run::acts};
use chrono::{DateTime, Utc};
use crossterm::terminal;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, IsTerminal},
    sync::Arc,
    time::Instant,
};

type Time = DateTime<Utc>;
mod accounts;
mod actions;
mod admin;
mod ask;
mod bar;
mod board;
mod cells;
mod choices;
mod delay;
mod detail;
mod ended;
mod errand;
mod feed;
mod feedback;
mod head;
mod hold;
mod hosted;
mod interrupt;
mod jobs;
mod keys;
mod limits;
mod load;
mod look;
mod menu;
mod order;
mod origin;
mod outcomes;
mod page;
mod panels;
mod panes;
#[cfg(target_os = "linux")]
pub(crate) mod proc;
mod procs;
mod pulse;
mod runs;
mod screen;
mod stage;
mod watch;
mod windows;
mod worker;
mod writers;
mod zombies;
#[cfg(windows)]
use crate::run::{Commands, Os, sample_agents};
pub use delay::Delay;
pub use look::command;
pub(crate) use look::pause_frame;
use look::{Look, replayed};
pub(crate) use panels::{Meant, Typed, Window};
#[cfg(target_os = "linux")]
use proc::{Commands, Os, sample_agents};
pub(crate) use pulse::Machine;
use screen::Screen;
pub(crate) use stage::{Heard, Stage, ended};

struct Snapshot {
    strikes: Arc<crate::strike::Strikes>,
    /// Their runs in order, as last asked for.
    past: RefCell<Arc<ended::Past>>,
    /// What is wrong with the chain of the records shown.
    chain: Option<String>,
    /// Why the records can't be read, when they can't.
    unread: Option<String>,
    /// The state of the chain in short, and who writes to the ledger.
    chained: String,
    /// Older lines from outside the chain that it has sealed: no warning.
    sealed: Option<String>,
    ledger: Arc<writers::Ledger>,
    view: keys::View,
    agents: Option<crate::Frame>,
    now: Time,
    size: (u16, u16),
    offset: usize,
    run_lines: runs::Lines,
    /// What the CLIs' own session data says.
    sessions: hosted::Sessions,
    /// How each agent process was started, by pid.
    origins: BTreeMap<u32, origin::Origin>,
    /// The instance store: only agents with a recorded instance show.
    recorded: Vec<crate::instances::AgentRow>,
    /// The store's live rows: processes running now.
    live: Vec<crate::instances::LiveRow>,
    /// What each live task's events reported, by task id.
    reported: BTreeMap<String, feed::Reported>,
    /// OS idle seconds per process-tree root pid.
    idle: BTreeMap<u32, i64>,
    /// Seconds since each sampled agent process started, by pid.
    ages: BTreeMap<u32, i64>,
    /// Tasks the events say each pid hosts in-process (`lmpid`).
    hosted: BTreeMap<u32, Vec<String>>,
    /// Load index (1, 5, 15 min) per process-tree root pid.
    load: BTreeMap<u32, [f64; 3]>,
    /// The runs that landed, failed, were lost or are left out, from
    /// records.db, else the event log.
    outcomes: Arc<outcomes::Outcomes>,
    /// The event collector's status line; None in replay and plain output.
    events: Option<String>,
    /// Admin mode: whether Aeon has the rights of the system, and what the
    /// readings that need them say.
    admin: crate::observe::admin::Shown,
    /// Balance and pace per agent name from readings recorded in the state
    /// dir (`aeon record probe|balance`).
    readings: BTreeMap<String, crate::agents::usage::Usage>,
    /// Runs that are lost, orphan, leftover or stalled, and agents whose
    /// session is gone.
    zombies: Vec<crate::run::condition::Zombie>,
    /// Runs whose `aeon run` lives, with the processes each carries.
    living: Vec<crate::run::condition::Living>,
    pauses: crate::run::pause::Board,
    /// Whether the jobs' processes are frozen, and their priority.
    standing: BTreeMap<u32, acts::Standing>,
}

impl Snapshot {
    /// Before the first look.
    fn unread(size: (u16, u16)) -> Self {
        Self {
            strikes: Default::default(),
            past: Default::default(),
            chain: None,
            unread: None,
            chained: String::new(),
            sealed: None,
            ledger: Default::default(),
            view: Default::default(),
            agents: None,
            now: crate::clock::now(),
            size,
            offset: 0,
            run_lines: Default::default(),
            sessions: Default::default(),
            origins: Default::default(),
            admin: Default::default(),
            recorded: Vec::new(),
            live: Vec::new(),
            reported: Default::default(),
            idle: Default::default(),
            ages: Default::default(),
            hosted: Default::default(),
            load: Default::default(),
            outcomes: Default::default(),
            events: None,
            readings: Default::default(),
            zombies: Vec::new(),
            living: Vec::new(),
            pauses: Default::default(),
            standing: Default::default(),
        }
    }

    fn resize(&mut self, size: (u16, u16)) -> bool {
        // Zero is the plain-output sentinel. Ignore transient size failures
        // once the alternate screen is active.
        if size == self.size || size.0 == 0 || size.1 == 0 {
            return false;
        }
        self.size = size;
        if self.board().is_some() {
            // The panels have the ledger's page as one of their own.
            self.view.page = None;
        }
        // Reflow clamps the existing offset to keep the selection visible.
        self.view.follow = true;
        true
    }
}

fn label(s: &str, n: usize) -> String {
    s.chars()
        .take(n)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

impl Snapshot {
    fn frozen(&self, pid: u32) -> bool {
        self.standing.get(&pid).is_some_and(|s| s.frozen)
    }
}

fn render(s: &Snapshot) -> (String, usize) {
    if let Some(screen) = s.board_screen() {
        // Only details scroll by lines.
        let details = s.view.detail.is_some() || s.view.window.is_some();
        let offset = if details { screen.offset } else { 0 };
        return (screen.rows.join("\r\n"), offset);
    }
    if let Some(screen) = s.settings_screen() {
        return (screen.rows.join("\r\n"), s.offset);
    }
    if let Some((rows, _, offset)) = s.window_screen().filter(|_| !s.holds_keys()) {
        return (rows.join("\r\n"), offset);
    }
    let (frame, offset, _) = layout(s, None);
    (frame, offset)
}

/// What stands over the first line of the list: the search, a question, an
/// answer and what is under way.
fn above(s: &Snapshot) -> Vec<String> {
    let mut lines = Vec::new();
    lines.extend(s.hold_line());
    if s.view.editing || !s.view.filter.is_empty() {
        let prompt = if s.view.editing { "_" } else { "" };
        lines.push(format!("Search /{}{prompt}", s.view.filter));
    }
    // With the second line open they stand there, and no row moves.
    if s.view.menu.is_none() {
        let doing = s.view.doing.iter().map(|(_, line)| line.clone());
        let said = s.question().into_iter().chain(s.view.said.clone());
        let mut said: Vec<_> = said.chain(doing).collect();
        said.dedup();
        for line in &said {
            panes::wrap(&mut lines, line, panes::width(s.size));
        }
    }
    lines
}

fn layout(s: &Snapshot, hit: Option<usize>) -> (String, usize, Option<jobs::Pick>) {
    let mut picked = None;
    let mut dim = std::collections::BTreeSet::new();
    let mut lines = Vec::new();
    // The first line fits already, and colour takes no cells.
    let mut own = None;
    let mut offset = s.offset;
    let height = usize::from(s.rows());
    if let Some((window, at)) = s.hold_text() {
        (lines, offset) = (window, at);
    } else if let Some(form) = &s.view.form {
        lines = form.window(s).text(panes::width(s.size));
        offset = 0;
    } else if let Some(at) = s.view.help {
        lines = keys::wrapped_help(s.size);
        offset = at;
    } else if let Some(at) = s.view.page {
        lines = s.page();
        offset = at;
    } else if let Some(detail) = &s.view.detail {
        // With a second line open it stands there.
        if let (None, Some(said)) = (&s.view.menu, &s.view.said) {
            panes::wrap(&mut lines, said, panes::width(s.size));
        }
        lines.extend(panes::detail(s, detail));
    } else {
        let width = panes::width(s.size);
        lines = above(s);
        own = Some(lines.len());
        lines.push(head::head(s).text);
        if let Some(line) = &s.chain {
            let line = line.replace(char::is_control, " ");
            panes::wrap(&mut lines, &format!("WARNING {line}"), width);
        }
        if let Some(line) = &s.view.warning {
            let line = line.replace(char::is_control, " ");
            panes::wrap(&mut lines, &format!("WARNING {line}"), width);
        }
        let pending = s.strikes.feedback.pending.len();
        if pending > 0 {
            lines.push(format!(
                "{pending} flag{} to review",
                if pending == 1 { "" } else { "s" }
            ));
        }
        lines.extend(s.events.clone());
        lines.extend(s.admin_lines());
        if s.agents.is_none() && !s.view.waiting {
            lines.push("Process sample unavailable".into());
        }
        let (head, rows) = match s.view.waiting {
            true => (vec!["Reading...".into()], Vec::new()),
            false => jobs::table(s, &jobs::Now::of(s)),
        };
        lines.extend(head);
        if rows.is_empty() && !s.view.waiting {
            lines.push("No matching agents".into());
        }
        // The second lines take the rows the first ones leave free, from the top.
        let first: usize = rows.iter().map(|r| r.lines.len()).sum();
        let mut free = match height {
            0 => usize::MAX,
            // Counted as if the second bar were closed: opening it moves no row.
            _ => (height + usize::from(s.has_menu())).saturating_sub(lines.len() + first),
        };
        let mut provider = 0;
        for row in &rows {
            let first = lines.len();
            if matches!(row.pick, jobs::Pick::Provider(_)) {
                provider = first;
            }
            lines.extend(row.lines.iter().cloned());
            if row.more.len() <= free {
                free -= row.more.len();
                lines.extend(row.more.iter().cloned());
            }
            if hit.is_some_and(|at| (first..lines.len()).contains(&at)) {
                picked = Some(row.pick.clone());
            }
            if row.dim {
                dim.extend(first..lines.len());
            }
            if s.view.follow && s.view.selected.as_ref() == Some(&row.pick) {
                // The whole row on screen, below its provider where that fits.
                // The second bar may hide its second line: that scrolls nothing.
                let end = match s.has_menu() {
                    true => first + row.lines.len(),
                    false => lines.len(),
                };
                let bottom = end.saturating_sub(height.max(1)).min(first);
                offset = match (s.view.editing, height) {
                    (true, _) => 0,
                    (_, 1) => first,
                    _ => offset.clamp(bottom, provider.max(bottom)),
                };
            }
        }
        // What a pause came to stands over the list, and shows.
        if s.hold_line().is_some() {
            offset = 0;
        }
    }
    let (w, h) = s.size;
    if w == 0 || h == 0 {
        return (lines.join("\r\n"), 0, picked);
    }
    let offset = offset.min(lines.len().saturating_sub(height));
    let mut frame = lines
        .into_iter()
        .skip(offset)
        .take(height)
        .enumerate()
        .map(|(i, mut line)| {
            if own != Some(i + offset)
                && let Some((end, _)) = line.char_indices().nth(usize::from(w - 1))
            {
                line.truncate(end);
            }
            if dim.contains(&(i + offset)) {
                format!("\x1b[2m{line}\x1b[22m")
            } else {
                line
            }
        })
        .collect::<Vec<_>>();
    if s.has_bar() || s.has_menu() {
        frame.resize(height, String::new());
    }
    if s.has_menu() {
        frame.push(bar::menu(s).text);
    }
    if s.has_bar() {
        frame.push(bar::bar(s).text);
    }
    (frame.join("\r\n"), offset, picked)
}

/// Whether the terminal surely shows more than ASCII: Windows Terminal or
/// another that names itself, or a UTF-8 locale outside the Linux console,
/// whose font has few signs.
fn beyond_ascii(var: impl Fn(&str) -> Option<String>) -> bool {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().find_map(set);
    let utf8 = locale.is_some_and(|l| {
        let l = l.to_ascii_lowercase();
        l.contains("utf-8") || l.contains("utf8")
    });
    let known = ["WT_SESSION", "TERM_PROGRAM", "COLORTERM"];
    known.into_iter().any(|name| set(name).is_some())
        || utf8 && set("TERM").as_deref() != Some("linux")
}

/// The colours that the panels can have, by name.
pub(crate) fn themes() -> Vec<&'static str> {
    panels::THEMES.iter().map(|t| t.name).collect()
}

/// How long the account figures of a provider may stand, when it is valid.
pub(crate) fn minutes(minutes: u64) -> Option<u32> {
    accounts::valid(minutes)
}

/// What was chosen on the screen and is kept in the state folder, by the
/// names of the settings.
pub(crate) fn kept(state: &std::path::Path) -> BTreeMap<&'static str, String> {
    choices::Choices::kept(state).named()
}

/// Whether the providers' account figures are read: their tools are programs
/// that the account could have changed, so not with the rights.
fn reads_accounts(replay: bool, rights: bool) -> bool {
    !replay && !rights
}

/// What the view says once when it has the rights.
fn alone(rights: bool) -> Option<String> {
    rights.then(|| crate::rights::ALONE.to_owned())
}

/// The CLI owns stdin until exit. Raw mode delivers Ctrl-C as byte 3.
/// A terminating signal or console event ends the view through the same
/// guards as `q`, then the process exits with its conventional status.
/// `delay` is how often the figures are read; None: as chosen last. `panels`
/// is whether they stand in panels; None: as the settings say.
pub fn run(delay: Option<Delay>, panels: Option<bool>) -> io::Result<()> {
    let result = match resident(delay, panels) {
        Some(result) => result,
        None => view(delay, panels, None),
    };
    if let Some(code) = interrupt::take() {
        crate::machine::leave();
        std::process::exit(code);
    }
    result
}

/// Whether a terminal shows the view.
fn interactive() -> bool {
    io::stdout().is_terminal()
        && io::stdin().is_terminal()
        && std::env::var("TERM").as_deref() != Ok("dumb")
}

/// The view in the resident of this state folder, shown here. None: it runs
/// in this process, and one line said why where a user would ask.
fn resident(delay: Option<Delay>, panels: Option<bool>) -> Option<io::Result<()>> {
    use crate::resident::{Alone, choice, reach};
    let replay = !matches!(replayed(|key| std::env::var_os(key)), Ok(None));
    let never = crate::settings::here().value("screen.background") == Some("never");
    let reached = choice(replay, interactive(), crate::rights::held(), never)
        .map_err(|why| match why {
            Alone::Silent => None,
            Alone::Said(why) => Some(why.to_owned()),
        })
        .and_then(|()| {
            let state = storage::state_dir().map_err(|why| Some(why.to_string()))?;
            reach(&state, panels).map_err(Some)
        });
    match reached {
        Ok(reached) => Some(relay(reached, delay)),
        Err(why) => {
            if let Some(why) = why {
                eprintln!("Aeon: {why}; the view runs in this window alone");
            }
            None
        }
    }
}

/// Between a resident and this terminal until one of them lets go. The
/// terminal is given back however that ends.
fn relay(reached: crate::resident::Reached, delay: Option<Delay>) -> io::Result<()> {
    use crate::resident::{BACKGROUND, Bye, Ear, LOST, Message, TAKEN, send};
    use std::io::{Read, Write};
    let line = reached.line;
    if let Some(note) = reached.note {
        eprintln!("Aeon: {note}");
    }
    let var = |name: &str| std::env::var(name).ok();
    send(&*line, &Message::Face(face(var, cfg!(windows))))?;
    let take = Message::Take {
        size: terminal::size().unwrap_or_default(),
        delay: delay.map_or(0, Delay::ms),
    };
    send(&*line, &take)?;
    // Only the system's own signals: the resident hears the others.
    let _signals = interrupt::Armed::arm_with(None)?;
    let input = screen::input()?;
    let depth = board::depth(var, beyond_ascii(var)).filter(|_| reached.panels);
    let colours = panels::own_colours(depth);
    let mouse = match reached.panels {
        true => "\x1b[?1002h\x1b[?1006h",
        false => "\x1b[?1000h\x1b[?1006h",
    };
    let screen = Screen(|| screen::leave(colours));
    screen::enter(mouse)?;
    let typed = line.clone();
    std::thread::Builder::new().spawn(move || {
        let mut bytes = [0; 256];
        let mut stdin = io::stdin().lock();
        while let Ok(count @ 1..) = stdin.read(&mut bytes) {
            if send(&*typed, &Message::Input(bytes[..count].to_vec())).is_err() {
                return;
            }
        }
        // Nothing more will be typed here: the view goes on without.
        typed.close();
    })?;
    let watched = line.clone();
    std::thread::Builder::new().spawn(move || {
        let mut size = terminal::size().unwrap_or_default();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if interrupt::pending() {
                return watched.close();
            }
            let now = terminal::size().unwrap_or(size);
            if now != size {
                size = now;
                if send(&*watched, &Message::Size(now.0, now.1)).is_err() {
                    return;
                }
            }
        }
    })?;
    let mut out = io::stdout();
    let bye = loop {
        match Message::read(&mut Ear(&*line)) {
            Ok(Message::Output(bytes)) => {
                if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                    break None;
                }
            }
            Ok(Message::Bye(bye)) => break Some(bye),
            Ok(_) | Err(_) => break None,
        }
    };
    line.close();
    drop(screen);
    drop(input);
    let said = match bye {
        Some(Bye::Quit) => return Ok(()),
        Some(Bye::Taken) => TAKEN,
        Some(Bye::Background) => BACKGROUND,
        // A signal ended this relay, and the view goes on.
        None if interrupt::pending() => return Ok(()),
        Some(Bye::Fault) | None => return Err(io::Error::other(LOST)),
    };
    eprintln!("{said}");
    Ok(())
}

/// What a terminal with these variables can show, as its relay says it.
fn face(var: impl Fn(&str) -> Option<String>, windows: bool) -> crate::resident::Face {
    use bar::Shade;
    use panels::Depth;
    let signs = beyond_ascii(&var);
    crate::resident::Face {
        colours: match board::depth(&var, signs) {
            None => 0,
            Some(Depth::None) => 1,
            Some(Depth::Many) => 2,
            Some(Depth::True) => 3,
        },
        shade: match Shade::of(&var, windows) {
            Shade::Plain => 0,
            Shade::Sixteen => 1,
            Shade::Many => 2,
        },
        signs,
    }
}

impl Snapshot {
    /// Another terminal has the view: show what that one can. `None`: it did
    /// not say, and all stays as it is.
    fn meet(&mut self, face: Option<crate::resident::Face>) {
        use bar::Shade;
        use panels::Depth;
        let v = &mut self.view;
        if let Some(face) = face {
            v.unicode = face.signs;
            v.shade = match face.shade {
                0 => Shade::Plain,
                1 => Shade::Sixteen,
                _ => Shade::Many,
            };
            let depth = match face.colours {
                0 => None,
                1 => Some(Depth::None),
                2 => Some(Depth::Many),
                _ => Some(Depth::True),
            };
            if let Some(mut board) = v.board.take().or_else(|| v.spare.take()) {
                match depth {
                    Some(depth) => {
                        board.show_in(depth);
                        v.board = Some(board);
                    }
                    None => v.spare = Some(board),
                }
            }
        }
        if std::mem::take(&mut v.unplaced)
            && let Some(board) = v.board.as_mut().or(v.spare.as_mut())
        {
            board.shown[4] = panels::roomy(self.size);
        }
    }
}

/// `aeon top --quit`: end the resident of this state folder. What to say.
pub fn quit() -> io::Result<String> {
    let state = storage::state_dir()?;
    let ended = crate::resident::quit(&state)?;
    // What can't be read is not told.
    let runs = crate::run::pause::snapshot(&state).map_or(0, |board| board.runs.len());
    Ok(quit_said(ended, runs))
}

/// The runs are processes of their own: the end of the resident ends none.
fn quit_said(ended: bool, runs: usize) -> String {
    let said = match ended {
        true => "Aeon in the background has ended",
        false => "Aeon is not running in the background",
    };
    match runs {
        0 => said.into(),
        1 => format!("{said}; 1 run goes on"),
        n => format!("{said}; {n} runs go on"),
    }
}

/// The program as the resident: the view without a window, until it is quit.
/// `look` is what the first caller asked for. The status to end with.
pub fn stay(look: Option<&str>) -> i32 {
    // An error: one lives already, and the caller finds it.
    let state = storage::state_dir();
    let ended = state.and_then(|state| hosted(&state, look, false));
    ended.unwrap_or(1)
}

/// The service manager of Windows ends the view as a signal does elsewhere.
#[cfg(windows)]
pub(crate) fn end() {
    interrupt::end();
}

/// `aeon serve`: the same resident in front, for a service manager. It begins
/// without a window, and lives until it is told to end. That of Windows is
/// answered where it started this process.
pub fn serve() -> io::Result<()> {
    #[cfg(windows)]
    if crate::service::scm::run(in_front)? {
        return Ok(());
    }
    in_front()
}

fn in_front() -> io::Result<()> {
    if crate::rights::held() {
        let why = crate::resident::NO_SERVICE;
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    let state = storage::state_dir()?;
    let code = hosted(&state, None, true).map_err(|why| match crate::resident::lives(&state) {
        true => io::Error::other(
            "Aeon runs in the background of this state folder already: `aeon top --quit` ends it",
        ),
        false => why,
    })?;
    eprintln!("Aeon: ended");
    match code {
        0 => Ok(()),
        _ => Err(io::Error::other("the view ended by an error")),
    }
}

/// How long a resident that is told to end has for all that it writes. A
/// second more goes to the readings of the machine, and both are over before
/// Windows is answered (`interrupt`), which may end it at once then.
const END: std::time::Duration = std::time::Duration::from_millis(2500);

/// The size of a view that no window has taken yet.
const UNSEEN: (u16, u16) = (120, 40);

/// Wait until `ending`, and then for `limit`: true when that is over.
fn overdue(ending: impl Fn() -> bool, limit: std::time::Duration) {
    while !ending() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(limit);
}

/// The resident of `state` until it ends; the status to end with. An error:
/// it could not begin. `serves`: it needs no window to begin, and says on the
/// error output what it does.
fn hosted(state: &std::path::Path, look: Option<&str>, serves: bool) -> io::Result<i32> {
    use crate::resident::{Bye, Door, Window};
    use std::sync::{Arc, mpsc::sync_channel};
    let mut door = Door::open(state)?;
    let settings = crate::settings::here();
    let panels = crate::resident::look(look);
    let panels = panels.unwrap_or(settings.value("screen.look") == Some("panels"));
    let window = Arc::new(Window::new(panels, serves, crate::resident::program()));
    let (sender, events) = sync_channel(16);
    let (served, typed) = (window.clone(), sender.clone());
    let listen = move || {
        loop {
            let Ok(line) = door.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            };
            let (served, typed) = (served.clone(), typed.clone());
            let serve = move || {
                let typed = |byte| typed.send(watch::Event::Byte(Ok(byte))).is_ok();
                served.serve(Arc::new(line), &typed);
            };
            let _ = std::thread::Builder::new().spawn(serve);
        }
    };
    std::thread::Builder::new().spawn(listen)?;
    if serves {
        eprintln!(
            "Aeon: serving {} as process {}",
            state.display(),
            std::process::id()
        );
        if settings.value("screen.background") == Some("never") {
            eprintln!(
                "Aeon: the settings say background = never, so `aeon top` does not connect to it"
            );
        }
        window.begin(UNSEEN);
        crate::service::ready();
    }
    // The view begins with the first window's size.
    let first = Instant::now();
    while window.size() == (0, 0) {
        if window.quitting() || first.elapsed() > std::time::Duration::from_secs(10) {
            crate::resident::clear(state);
            return Ok(1);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Whatever still waits for a window, a reader or a disk: the end comes.
    interrupt::to_the_end();
    let (told, left) = (window.clone(), state.to_owned());
    std::thread::Builder::new().spawn(move || {
        overdue(|| told.ending() || interrupt::pending(), END);
        crate::machine::leave();
        crate::resident::clear(&left);
        let code = interrupt::take().filter(|_| !serves);
        let fault = told.faulted();
        crate::service::ends(fault);
        std::process::exit(code.unwrap_or(i32::from(fault)));
    })?;
    let ends = Ends {
        window: &window,
        sender,
        events,
        serves,
    };
    let result = view(None, Some(panels), Some(ends));
    window.end(match result {
        Ok(()) => Bye::Quit,
        Err(_) => Bye::Fault,
    });
    crate::resident::clear(state);
    // Who asks a service to end is told that it did, and not by what.
    let code = interrupt::take().filter(|_| !serves);
    if let (true, Err(why)) = (serves, &result) {
        eprintln!("Aeon: {why}");
    }
    Ok(code.unwrap_or(i32::from(result.is_err())))
}

/// What the view of a resident has in place of a terminal.
struct Ends<'a> {
    window: &'a crate::resident::Window,
    sender: std::sync::mpsc::SyncSender<watch::Event>,
    events: std::sync::mpsc::Receiver<watch::Event>,
    /// It begins without a window.
    serves: bool,
}

/// What the view draws, sent to the window that has it.
struct Wire<'a>(&'a crate::resident::Window, Vec<u8>);

impl io::Write for Wire<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1.extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.show(&self.1);
        self.1.clear();
        Ok(())
    }
}

fn view(delay: Option<Delay>, panels: Option<bool>, ends: Option<Ends>) -> io::Result<()> {
    use crate::resident::Seen;
    use std::sync::mpsc::sync_channel;
    use watch::{Event, Reader};
    let settings = crate::settings::here();
    let asked = panels == Some(true);
    let modern = panels.unwrap_or(settings.value("screen.look") == Some("panels"));
    let window = ends.as_ref().map(|ends| ends.window);
    let unseen = ends.as_ref().is_some_and(|ends| ends.serves);
    let (mut stdout, mut wire) = (io::stdout(), window.map(|w| Wire(w, Vec::new())));
    let mut out: &mut dyn io::Write = match &mut wire {
        Some(wire) => wire,
        None => &mut stdout,
    };
    let interactive = window.is_some() || interactive();
    let size = || match window {
        Some(window) => window.size(),
        None if interactive => terminal::size().unwrap_or_default(),
        None => (0, 0),
    };
    let start = Instant::now();
    let replay = replayed(|key| std::env::var_os(key))?.is_some();
    let state = storage::state_dir().ok();
    let viewport = size();
    let mut pulse = pulse::Pulse::default();
    let mut beat = move |shown: Vec<crate::Lifetime>| {
        pulse.beat(&Os, &shown, crate::clock::now(), start.elapsed())
    };
    if matches!(viewport, (0, _) | (_, 0)) {
        beat(Vec::new());
        if asked {
            eprintln!("Aeon: the panels need a terminal; this is the classic view");
        }
        let mut s = Look::new(false, false)?.look((0, 0), Default::default())?;
        s.view.beat = Some(beat(Vec::new()));
        // Two folders for the ledger are told beside this already.
        let warning = settings.warning(|key| std::env::var_os(key));
        s.view.warning = settings.stops().and(warning);
        return writeln!(out, "{}", render(&s).0);
    }

    if let Some(state) = state.as_deref().filter(|_| !replay) {
        crate::machine::start(state);
    }
    // They end after the terminal is given back: a look may take a moment.
    let (sender, events) = match ends {
        Some(ends) => (ends.sender, ends.events),
        None => sync_channel(16),
    };
    let look = Reader::new("aeon-look", sender.clone(), move || {
        let mut read = Look::new(true, modern);
        move |asked| {
            let next = match &mut read {
                Ok(read) => read.look(viewport, asked),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            };
            Event::Look(next.map(Box::new))
        }
    })?;
    let beats = Reader::new("aeon-pulse", sender.clone(), move || {
        move |shown| Event::Beat(beat(shown))
    })?;

    // Declared first, so it drops last: every restore has run before it is set.
    // With the rights only the system's own signals count, none that
    // another process sends through the node network.
    let rights = crate::rights::held();
    let _signals = match rights {
        true => interrupt::Armed::arm_with(None)?,
        false => interrupt::Armed::arm()?,
    };
    // A resident has no terminal: its relay has one, and takes and gives it.
    let own = window.is_none();
    let _input = match own {
        true => screen::input()?,
        false => None,
    };
    let var = |name: &str| std::env::var(name).ok();
    let depth = board::depth(var, beyond_ascii(var)).filter(|_| modern);
    let colours = panels::own_colours(depth);
    // The panels hear of a mouse that moves with its button down, too.
    let mouse = match modern {
        true => "\x1b[?1002h\x1b[?1006h",
        false => "\x1b[?1000h\x1b[?1006h",
    };
    let _screen = own.then_some(Screen(|| screen::leave(colours)));
    // The keys' thread leaves the terminal alone while sudo asks on it.
    let gate = Arc::<ask::Gate>::default();
    if own {
        screen::enter(mouse)?;
        let (bytes, keys) = (sender.clone(), gate.clone());
        std::thread::Builder::new().spawn(move || {
            let mut open = true;
            ask::typed(&keys, |byte| {
                open = bytes.send(Event::Byte(byte)).is_ok();
                open
            });
            if open {
                let _ = bytes.send(Event::End);
            }
        })?;
    }
    let errand = |errand: errand::Errand| {
        let sender = sender.clone();
        let work = move || {
            let _ = sender.send(Event::Done(errand.run()));
        };
        // Without a thread it stays undone, and the line says it goes on.
        let _ = std::thread::Builder::new()
            .name("aeon-errand".into())
            .spawn(work);
    };
    let suspend = || {
        if !own {
            return Ok(());
        }
        // TSTP and the other stops: the terminal back first.
        screen::leave(colours);
        interrupt::stop_self();
        if interrupt::pending() {
            return Ok(());
        }
        screen::enter(mouse)
    };
    let ask = || {
        let asker = crate::observe::helper::Asker::system();
        admin::ask(
            asker,
            own.then_some(&gate),
            || screen::leave(colours),
            || screen::enter(mouse),
        )
    };
    let chosen = state.as_deref().map(choices::Choices::kept);
    let chosen = chosen.unwrap_or_default().with(settings);
    let mut first = Snapshot::unread(viewport);
    // Kept also where this terminal has no panels: the next one may.
    let mut panels = modern.then(|| board::Board::new(depth.unwrap_or(panels::Depth::None)));
    if let Some(board) = &mut panels {
        board.theme = chosen.theme.unwrap_or(board.theme);
        // Under the events there is room for the ledger on larger screens.
        board.shown[4] = panels::roomy(viewport);
        board.shown = chosen.shown.unwrap_or(board.shown);
        board.sizes = chosen.sizes.unwrap_or_default();
    }
    let (panels, spare) = match depth {
        Some(_) => (panels, None),
        None => (None, panels),
    };
    let said = board::missing(panels.is_some(), viewport).filter(|_| modern && !unseen);
    first.view = keys::View {
        board: panels,
        spare,
        unplaced: unseen && chosen.shown.is_none(),
        said: said.map(Into::into).or_else(|| alone(rights)),
        unicode: beyond_ascii(|name| std::env::var(name).ok()),
        actions: acts::on(|name| std::env::var(name).ok()),
        shade: bar::Shade::of(|name| std::env::var(name).ok(), cfg!(windows)),
        delay: delay.or(chosen.delay).unwrap_or_default(),
        accounts: match &state {
            Some(_) if reads_accounts(replay, rights) => {
                accounts::Accounts::new(start, chosen.minutes)
            }
            _ => Default::default(),
        },
        waiting: true,
        warning: settings.warning(|key| std::env::var_os(key)),
        ..Default::default()
    };
    let logs = state.as_ref().map(|d| d.join("logs")).unwrap_or_default();
    let desk = watch::Desk {
        events,
        look: &|asked| look.ask(asked),
        beat: &|shown| beats.ask(shown),
        errand: &errand,
        size: &size,
        // `aeon top --quit` ends a resident as a signal ends the view.
        signal: &|| match window.is_some_and(|w| w.quitting()) {
            true => Some(interrupt::Signal::End),
            false => interrupt::next(),
        },
        suspend: &suspend,
        ask: &ask,
        logs: &logs,
        state: state.as_deref().filter(|_| !replay),
        window: &|| window.map_or(Seen::Here, |w| w.seen()),
        part: &|| window.is_some_and(|w| w.part()),
        face: &|| window.and_then(|w| w.face()),
    };
    let result = watch::watch(&desk, &mut out, &mut first);
    // Before the readers are waited for: the terminal is given back at once.
    if let Some(window) = window {
        window.end(match result {
            Ok(()) => crate::resident::Bye::Quit,
            Err(_) => crate::resident::Bye::Fault,
        });
        // Nor do its last readings wait for them.
        crate::machine::leave();
    }
    result
}

#[cfg(test)]
mod tests;
