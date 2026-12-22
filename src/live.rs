// SPDX-License-Identifier: BSD-3-Clause
//! Clock, store I/O and terminal access stay outside the renderer. The view
//! reads the instance store, the OS and an event log (feed.rs), never the
//! current directory or planning.
use crate::history::storage;
use chrono::{DateTime, Utc};
use crossterm::{
    cursor, execute,
    terminal::{self, ClearType},
};
use std::{
    collections::BTreeMap,
    io::{self, IsTerminal},
    time::{Instant, SystemTime},
};

type Time = DateTime<Utc>;
mod bar;
mod detail;
pub mod feed;
mod hosted;
mod interrupt;
mod jobs;
mod keys;
mod limits;
mod load;
mod origin;
mod panes;
#[cfg(target_os = "linux")]
pub(crate) mod proc;
mod procs;
mod quota;
mod runs;
mod worker;
#[cfg(windows)]
use crate::run::sample_agents;
#[cfg(target_os = "linux")]
use proc::sample_agents;

struct Snapshot {
    view: keys::View,
    agents: Option<crate::Frame>,
    session_context: panes::SessionContext,
    quotas: Vec<crate::sessions::Quota>,
    now: Time,
    size: (u16, u16),
    offset: usize,
    run_lines: runs::Lines,
    /// What the CLIs' own session data says.
    sessions: hosted::Sessions,
    /// How each agent process was started, by pid.
    origins: BTreeMap<u32, origin::Origin>,
    /// The instance store: only agents with a recorded instance show.
    recorded: Vec<feed::Recorded>,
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
    /// Runs landed and failed today, from records.db, else the event log.
    day: feed::Day,
    /// The event collector's status line; None in replay and plain output.
    events: Option<String>,
    /// Balance and pace per agent name from readings recorded in the state
    /// dir (`aeon record probe|balance`).
    readings: BTreeMap<String, crate::agents::usage::Usage>,
}

impl Snapshot {
    fn resize(&mut self, size: (u16, u16)) -> bool {
        // Zero is the plain-output sentinel. Ignore transient size failures
        // once the alternate screen is active.
        if size == self.size || size.0 == 0 || size.1 == 0 {
            return false;
        }
        self.size = size;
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

fn age(seconds: Option<i64>) -> String {
    let Some(s) = seconds else { return "-".into() };
    let s = s.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s / 60 % 60),
    }
}

fn render(s: &Snapshot) -> (String, usize) {
    let mut lines = Vec::new();
    let mut offset = s.offset;
    let height = usize::from(s.rows());
    let mut shown = Vec::new();
    if let Some(at) = s.view.help {
        let width = panes::width(s.size);
        for line in keys::help() {
            panes::wrap(&mut lines, &line, width);
        }
        offset = at;
    } else if let Some(detail) = &s.view.detail {
        lines = panes::detail(s, detail);
    } else {
        if s.view.editing || !s.view.filter.is_empty() {
            let prompt = if s.view.editing { "_" } else { "" };
            lines.push(format!("Search /{}{prompt}", s.view.filter));
        }
        lines.push(format!(
            "Aeon  {} UTC  2s  today PT  {}",
            s.now.format("%H:%M:%S"),
            s.day.show()
        ));
        lines.extend(s.events.clone());
        if s.agents.is_none() {
            lines.push("Process sample unavailable".into());
        }
        let (head, rows) = jobs::table(s);
        lines.extend(head);
        if rows.is_empty() {
            lines.push("No matching agents".into());
        }
        // The second lines take the rows the first ones leave free, from the top.
        let first: usize = rows.iter().map(|r| r.lines.len()).sum();
        let mut free = match height {
            0 => usize::MAX,
            _ => height.saturating_sub(lines.len() + first),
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
            if s.view.follow && s.view.selected.as_ref() == Some(&row.pick) {
                // The whole row on screen, below its provider where that fits.
                let bottom = lines.len().saturating_sub(height.max(1)).min(first);
                offset = match (s.view.editing, height) {
                    (true, _) => 0,
                    (_, 1) => first,
                    _ => offset.clamp(bottom, provider.max(bottom)),
                };
            }
        }
        shown = rows;
    }
    let (w, h) = s.size;
    if w == 0 || h == 0 {
        return (lines.join("\r\n"), 0);
    }
    let offset = offset.min(lines.len().saturating_sub(height));
    let mut frame = lines
        .into_iter()
        .skip(offset)
        .take(height)
        .map(|mut line| {
            if let Some((end, _)) = line.char_indices().nth(usize::from(w - 1)) {
                line.truncate(end);
            }
            line
        })
        .collect::<Vec<_>>();
    if s.has_bar() {
        frame.resize(height, String::new());
        frame.push(bar::bar(s, &shown));
    }
    (frame.join("\r\n"), offset)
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

struct Screen<F: Fn()>(F);
impl<F: Fn()> Drop for Screen<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

// Offline process snapshot. Never fall back to host sampling on bad input.
fn offline(raw: &str) -> io::Result<crate::Frame> {
    type Row = (u32, Option<u32>, u64, String, Option<u64>);
    let mut sample = crate::Snapshot::default();
    for (pid, parent, start, image, resident_bytes) in serde_json::from_str::<Vec<Row>>(raw)? {
        let process = crate::ProcessSample {
            parent,
            start,
            resident_bytes,
            entry: crate::recognize(&image, &[]),
            command: Some(crate::Command {
                image,
                ..Default::default()
            }),
            ..Default::default()
        };
        if sample.processes.insert(pid, process).is_some() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "duplicate PID"));
        }
    }
    Ok(crate::Reducer::default().reduce(sample))
}

/// A process the observer recorded as an agent (aider under Python, say)
/// is a tree of its own even when its image is not one `recognize` knows.
fn mark_live(sample: &mut crate::Snapshot, live: &[crate::instances::LiveRow]) {
    for row in live {
        if let Some(p) = sample.processes.get_mut(&row.pid)
            && p.entry.is_none()
        {
            p.entry = Some(crate::Entry::Manual(crate::Agent::Other));
        }
    }
}

/// How long a print waits for each reader that has a thread of its own.
const PRINT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The CLI owns stdin until exit. Raw mode delivers Ctrl-C as byte 3.
/// A terminating signal or console event ends the view through the same
/// guards as `q`, then the process exits with its conventional status.
pub fn run() -> io::Result<()> {
    let result = view();
    if let Some(code) = interrupt::take() {
        std::process::exit(code);
    }
    result
}

/// The process snapshot to show instead of the machine's own processes.
fn replayed(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<String>, io::ErrorKind> {
    get("AEON_PROCESS_SNAPSHOT")
        .filter(|v| !v.is_empty())
        .map(|s| s.into_string().map_err(|_| io::ErrorKind::InvalidData))
        .transpose()
}

fn view() -> io::Result<()> {
    use std::{
        io::Read,
        sync::mpsc::{RecvTimeoutError, sync_channel},
    };
    let mut out = io::stdout();
    let interactive = out.is_terminal()
        && io::stdin().is_terminal()
        && std::env::var("TERM").as_deref() != Ok("dumb");
    let size = || {
        if interactive {
            terminal::size().unwrap_or_default()
        } else {
            (0, 0)
        }
    };
    let start = Instant::now();
    let replay = replayed(|key| std::env::var_os(key))?;
    let mut reducer = crate::Reducer::default();
    // Events first, the 2 s scan without privilege; the first tick sweeps.
    let mut collector = replay.is_none().then(crate::observe::Collector::start);
    let mut instances = collector
        .as_ref()
        .and_then(|_| crate::instances::Store::open(&storage::state_dir().ok()?).ok())
        .filter(|s| s.clear_live().is_ok());
    let state = storage::state_dir().ok();
    let logs = state.as_ref().map(|d| d.join("logs")).unwrap_or_default();
    let mut watch = feed::Watch::default();
    let mut load = load::Load::default();
    let mut readers = replay.is_none().then(hosted::Readers::new);
    let mut limits = replay.is_none().then(limits::Limits::new);
    let scan_root = crate::store::default_root();
    // Run pids (the live rows) for the dispatch listener's tree check.
    let run_roots = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
    let mut read = |size, offset| -> io::Result<Snapshot> {
        let now: Time = SystemTime::now().into();
        let read_live = |instances: &Option<crate::instances::Store>| match instances {
            Some(store) => feed::read_store(store),
            None => match &state {
                Some(dir) if dir.join(crate::instances::FILE).is_file() => {
                    feed::read_store(&crate::instances::Store::open(dir)?)
                }
                _ => Ok(Default::default()),
            },
        };
        // A print has no later refresh to show a late answer.
        let wait = match size {
            (0, 0) => PRINT_WAIT,
            _ => std::time::Duration::ZERO,
        };
        let mut hz = 0;
        let mut origins = BTreeMap::new();
        let mut commands = Default::default();
        let (recorded, mut live, agents) = if let Some(raw) = &replay {
            let (recorded, live) = read_live(&instances)?;
            (recorded, live, Some(offline(raw)?))
        } else {
            let sample = sample_agents(start.elapsed());
            origins = sample.as_ref().map(origin::read).unwrap_or_default();
            commands = sample.as_ref().map(origin::commands).unwrap_or_default();
            if let Some(c) = &mut collector {
                let found = c.tick(sample.as_ref().ok());
                if let Some(store) = &mut instances {
                    let at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                    let _ = crate::observe::store(c, &found, store, &at);
                }
                if !found.is_empty() {
                    let home = crate::agents::registry::home();
                    if let Ok(mut book) = crate::agents::registry::Book::open(&home)
                        && crate::observe::record(&mut book, &found).unwrap_or(false)
                    {
                        let _ = book.save();
                    }
                }
            }
            let (recorded, live) = read_live(&instances)?;
            if let Ok(mut roots) = run_roots.lock() {
                *roots = live.iter().map(|r| r.pid).collect();
            }
            let agents = match sample {
                Ok(mut sample) => {
                    mark_live(&mut sample, &live);
                    hz = sample.process_ticks_per_second;
                    Some(reducer.reduce(sample))
                }
                Err(_) => {
                    reducer = crate::Reducer::default();
                    None
                }
            };
            (recorded, live, agents)
        };
        if let Some(frame) = &agents {
            watch.observe(frame, now);
            load.observe(frame, now);
        }
        let mut ages = watch.ages(now);
        let mut sessions = hosted::Sessions::default();
        // A replayed snapshot's starts are not times, nor its pids these.
        if let (Some(readers), Some(frame)) = (&mut readers, &agents) {
            let began = hosted::began(frame, hz);
            let clis = hosted::clis(&live, frame, &began, &origins);
            sessions = readers.read(frame, &began, &clis, &commands, now, wait);
            hosted::enrich(&mut live, &began, &sessions);
            ages.extend(
                began
                    .iter()
                    .map(|(&pid, &t)| (pid, (now - t).num_seconds().max(0))),
            );
        }
        let events = match &state {
            Some(dir) => feed::Events::read(&dir.join("events.jsonl")),
            None => feed::Events::default(),
        };
        // The tables follow the log from where they stopped, on a thread.
        if let Some(dir) = state.as_deref().filter(|_| replay.is_none()) {
            crate::ledger::own::catch_up_in_background(dir);
        }
        let mut reported = feed::collect(&events, &live);
        let hosted = events.hosted();
        for task in hosted.values().flatten() {
            if !reported.contains_key(task)
                && let Some(r) = feed::EventLog::reported(&events, task)
            {
                reported.insert(task.clone(), r);
            }
        }
        let session_context = if replay.is_none() {
            crate::sessions::Codex::home()
                .map(|home| panes::session_context(&live, &reported, agents.as_ref(), &home))
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        let idle = watch.idle(now);
        let local = limits.as_mut().map(|l| l.poll(Instant::now(), wait));
        let readings = state
            .as_deref()
            .map(|d| crate::store::readings_with(d, now, &local.unwrap_or_default()))
            .unwrap_or_default();
        let mut next = Snapshot {
            run_lines: Default::default(),
            sessions,
            origins,
            session_context,
            quotas: Vec::new(),
            view: Default::default(),
            agents,
            recorded,
            live,
            reported,
            idle,
            ages,
            day: state
                .as_deref()
                .and_then(|d| crate::ledger::own::day(d, now))
                .unwrap_or_else(|| events.day(now)),
            hosted,
            load: load.by_pid(),
            now,
            size,
            offset,
            events: collector.as_ref().map(crate::observe::Collector::status),
            readings,
        };
        next.run_lines = runs::lines(&jobs::all(&next), runs::git_diff);
        Ok(next)
    };
    let mut viewport = size();
    if matches!(viewport, (0, _) | (_, 0)) {
        use std::io::Write;
        return writeln!(out, "{}", render(&read((0, 0), 0)?).0);
    }

    // Scan on start, every ten minutes and on `i`; take dispatches over
    // liminal-net while the view runs (T1521b).
    let mut scanner = crate::discover::Scanner::new(scan_root.clone());
    let _dispatch = replay
        .is_none()
        .then(|| dispatch_server(&scan_root, run_roots.clone()));

    // Declared first, so it drops last: every restore has run before it is set.
    let _signals = interrupt::Armed::arm()?;
    #[cfg(windows)]
    let _input = {
        use crossterm_winapi::{ConsoleMode, Handle};
        let input = ConsoleMode::from(Handle::current_in_handle()?);
        let original = input.mode()?;
        const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
        input.set_mode(original | ENABLE_VIRTUAL_TERMINAL_INPUT)?;
        Screen(move || {
            let _ = input.set_mode(original);
        })
    };
    terminal::enable_raw_mode()?;
    let _screen = Screen(|| {
        let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    });
    execute!(out, terminal::EnterAlternateScreen, cursor::Hide)?;
    let (sender, keys) = sync_channel(16);
    std::thread::Builder::new().spawn(move || {
        for key in io::stdin().lock().bytes() {
            if sender.send(key).is_err() {
                break;
            }
        }
    })?;
    let mut offset = 0usize;
    let mut view = keys::View {
        unicode: beyond_ascii(|name| std::env::var(name).ok()),
        ..Default::default()
    };
    let mut decoder = keys::Decoder::default();
    let mut last_frame = FrameDiff::default();
    loop {
        let next = Instant::now() + std::time::Duration::from_secs(2);
        // The readings of the plans that can be asked come from this scan.
        scanner.poll(Instant::now(), false);
        let mut snapshot = read(viewport, offset)?;
        snapshot.view = view;
        snapshot.resize(size());
        snapshot.reconcile();
        snapshot.load_detail(&logs);
        'redraw: loop {
            let frame;
            (frame, offset) = render(&snapshot);
            last_frame.draw(&mut out, &frame, snapshot.size)?;

            snapshot.offset = offset;
            let key = loop {
                if interrupt::pending() {
                    return Ok(());
                }
                if interrupt::take_suspend() {
                    // TSTP and the other stops: the terminal back first.
                    let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
                    let _ = terminal::disable_raw_mode();
                    interrupt::stop_self();
                    if interrupt::pending() {
                        return Ok(());
                    }
                    terminal::enable_raw_mode()?;
                    execute!(out, terminal::EnterAlternateScreen, cursor::Hide)?;
                    last_frame = FrameDiff::default();
                    continue 'redraw;
                }
                if interrupt::take_redraw() {
                    // WINCH and CONT: every line again.
                    last_frame = FrameDiff::default();
                    snapshot.resize(size());
                    continue 'redraw;
                }
                let pending = decoder.pausing();
                let wait = if pending {
                    std::time::Duration::from_millis(100)
                } else {
                    next.saturating_duration_since(Instant::now())
                        .min(std::time::Duration::from_millis(100))
                };
                let byte = match keys.recv_timeout(wait) {
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(RecvTimeoutError::Timeout) if !pending => {
                        if Instant::now() >= next {
                            break None;
                        }
                        if snapshot.resize(size()) {
                            continue 'redraw;
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => None,
                    Ok(key) => Some(key?),
                };
                if let Some(k) = decoder.feed(byte) {
                    break Some(k);
                }
            };
            let Some(key) = key else { break };
            if snapshot.handle(key, &logs) {
                return Ok(());
            }
            offset = snapshot.offset;
            if Instant::now() >= next {
                break;
            }
            snapshot.resize(size());
        }
        viewport = snapshot.size;
        view = snapshot.view;
    }
}

/// The `aeon-dispatch` node, or None when liminal-net cannot start (said
/// once on stderr's behalf by the status line staying without it).
fn dispatch_server(
    root: &std::path::Path,
    roots: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
) -> Option<crate::discover::dispatch::Server> {
    use crate::discover::dispatch as d;
    let (r1, r2, r3, r4) = (
        root.to_owned(),
        root.to_owned(),
        root.to_owned(),
        root.to_owned(),
    );
    let inside = move |pid: u32| {
        let runs = roots.lock().map(|r| r.clone()).unwrap_or_default();
        // A sender whose ancestry cannot be read is treated as inside.
        let Ok(sample) = sample_agents(std::time::Duration::ZERO) else {
            return true;
        };
        if !sample.processes.contains_key(&pid) {
            return true;
        }
        crate::discover::descends(
            pid,
            |p| sample.processes.get(&p).and_then(|s| s.parent),
            &runs,
        )
    };
    d::Server::from_env(d::Dispatcher {
        me: d::me(),
        audit: d::audit_file(root),
        inside: Box::new(inside),
        installed: Box::new(move || crate::discover::load(&r1)),
        brief: Box::new(move |b| d::brief_in(&r3, b)),
        base: Box::new(move |b| d::base_in(&r4, b)),
        start: Box::new(move |req, cli| d::start_run(&r2, req, cli)),
    })
    .ok()
}

#[derive(Default)]
struct FrameDiff {
    lines: Vec<String>,
    size: Option<(u16, u16)>,
}

impl FrameDiff {
    fn draw(&mut self, out: &mut impl io::Write, frame: &str, size: (u16, u16)) -> io::Result<()> {
        use crossterm::{queue, style::Print};
        let lines: Vec<_> = frame
            .split('\n')
            .map(|s| s.trim_end_matches('\r'))
            .collect();
        let redraw = self.size != Some(size) || lines.len() < self.lines.len();
        let rows = lines.len().max(self.lines.len()).min(usize::from(size.1));
        let changed = (0..rows)
            .any(|i| redraw || lines.get(i).copied() != self.lines.get(i).map(String::as_str));
        if !changed {
            return Ok(());
        }
        queue!(out, terminal::BeginSynchronizedUpdate)?;
        for i in 0..rows {
            let line = lines.get(i).copied();
            if redraw || line != self.lines.get(i).map(String::as_str) {
                queue!(
                    out,
                    cursor::MoveTo(0, i as u16),
                    Print(line.unwrap_or("")),
                    terminal::Clear(ClearType::UntilNewLine)
                )?;
            }
        }
        queue!(out, terminal::EndSynchronizedUpdate)?;
        out.flush()?;
        self.lines = lines.into_iter().map(str::to_owned).collect();
        self.size = Some(size);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_snapshot_is_replayed_only_when_its_variable_holds_one() {
        let at = |value: &'static str| {
            replayed(move |key| (key == "AEON_PROCESS_SNAPSHOT").then(|| value.into())).unwrap()
        };
        assert_eq!(at("[]").as_deref(), Some("[]"));
        assert_eq!(at(""), None);
        assert_eq!(replayed(|_| None).unwrap(), None);
    }

    #[test]
    fn frame_diff_writes_only_needed_rows() {
        let mut drawn = super::FrameDiff::default();
        let mut out = Vec::new();
        drawn
            .draw(&mut out, "one\r\ntwo\r\nthree", (80, 24))
            .unwrap();
        assert_eq!(out.windows(3).filter(|w| *w == b"\x1b[K").count(), 3);
        out.clear();
        drawn
            .draw(&mut out, "one\r\ntwo\r\nthree", (80, 24))
            .unwrap();
        assert!(out.is_empty());
        drawn
            .draw(&mut out, "one\r\nTWO\r\nthree", (80, 24))
            .unwrap();
        assert_eq!(out.windows(3).filter(|w| *w == b"\x1b[K").count(), 1);
        assert!(out.windows(3).any(|w| w == b"TWO"));
        assert!(!out.windows(3).any(|w| w == b"one"));
        out.clear();
        drawn
            .draw(&mut out, "one\r\nTWO\r\nthree", (81, 24))
            .unwrap();
        assert_eq!(out.windows(3).filter(|w| *w == b"\x1b[K").count(), 3);
        out.clear();
        drawn.draw(&mut out, "one", (81, 24)).unwrap();
        assert_eq!(out.windows(3).filter(|w| *w == b"\x1b[K").count(), 3);
        assert!(!out.windows(4).any(|w| w == b"\x1b[2J"));
        assert!(!out.windows(3).any(|w| w == b"\x1b[J"));
    }

    #[test]
    fn offline_tree() {
        let frame = super::offline(r#"[[7,null,50,"codex",10],[9,7,51,"editor",20]]"#).unwrap();
        assert_eq!(frame.trees.len(), 1);
        assert_eq!(
            frame.trees.values().next().unwrap().1.resident_bytes.value,
            Some(30)
        );
        assert!(super::offline("invalid").is_err());
        assert!(super::offline(r#"[[7,null,1,"a",1],[7,null,2,"b",2]]"#).is_err());
    }
    use super::*;
    use feed::{Cost, Reported};
    use std::path::Path;

    pub(super) fn empty_snapshot() -> Snapshot {
        let now = "2026-12-17T12:00:00Z".parse().unwrap();
        Snapshot {
            sessions: Default::default(),
            origins: Default::default(),
            view: Default::default(),
            agents: Some(crate::Frame::default()),
            session_context: Default::default(),
            quotas: Vec::new(),
            now,
            size: (80, 24),
            offset: 0,
            run_lines: Default::default(),
            recorded: Vec::new(),
            live: Vec::new(),
            reported: Default::default(),
            idle: Default::default(),
            ages: Default::default(),
            hosted: Default::default(),
            load: Default::default(),
            day: Default::default(),
            events: None,
            readings: Default::default(),
        }
    }

    /// One recorded instance: pid, agent, client, model, effort, task, at.
    pub(super) type Seen<'a> = (
        u32,
        &'a str,
        &'a str,
        Option<&'a str>,
        Option<&'a str>,
        Option<&'a str>,
        &'a str,
    );

    /// A snapshot fed through a real instance store in a temp dir: the
    /// instances are recorded, `exited` pids leave, and the view reads
    /// the store back as `aeon top` does.
    pub(super) fn fed(seen: &[Seen], exited: &[u32]) -> Snapshot {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aeon-live-fed-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = crate::instances::Store::open(&dir).unwrap();
        for &(pid, agent, client, model, effort, task, at) in seen {
            let routed = agent.ends_with("-OR");
            let i = crate::Instance {
                pid,
                agent: agent.into(),
                client: client.into(),
                model: model.map(Into::into),
                effort: effort.map(Into::into),
                task: task.map(Into::into),
                evidence: if routed {
                    vec!["net openrouter.ai".into()]
                } else {
                    vec![]
                },
            };
            assert!(store.record(&i, None, at).unwrap(), "{agent}");
        }
        for &pid in exited {
            store.exit(pid).unwrap();
        }
        let mut s = empty_snapshot();
        (s.recorded, s.live) = feed::read_store(&store).unwrap();
        drop(store);
        std::fs::remove_dir_all(&dir).unwrap();
        s
    }

    /// The planning fixture: four live workers, two finished elsewhere.
    fn planning() -> Snapshot {
        let mut s = fed(
            &[
                (
                    1,
                    "Codex",
                    "codex",
                    None,
                    None,
                    Some("T304"),
                    "2026-12-17T11:00:00Z",
                ),
                (
                    2,
                    "Grok",
                    "grok",
                    None,
                    None,
                    Some("T305"),
                    "2026-12-17T11:50:00Z",
                ),
                (
                    3,
                    "Claude",
                    "claude",
                    None,
                    None,
                    Some("T306"),
                    "2026-12-17T11:30:00Z",
                ),
                (
                    4,
                    "GLM-OR",
                    "aider",
                    None,
                    None,
                    Some("T307"),
                    "2026-12-17T11:55:00Z",
                ),
            ],
            &[],
        );
        s.idle = BTreeMap::from([(1, 5), (2, 600), (3, 1800), (4, 3300)]);
        s.size = (100, 24);
        s.day = feed::Day {
            landed: Some(1),
            failed: Some(1),
        };
        let r = |stage: &str| Reported {
            stage: Some(stage.into()),
            ..Default::default()
        };
        s.reported = BTreeMap::from([
            (
                "T304".into(),
                Reported {
                    input_tokens: Some(90),
                    output_tokens: Some(12),
                    cost: Some(Cost::Exact(0.13)),
                    ..r("TASK_STATE_WORKING")
                },
            ),
            (
                "T307".into(),
                Reported {
                    project: Some("Zeta".into()),
                    input_tokens: Some(30),
                    output_tokens: Some(2),
                    cost: Some(Cost::Exact(0.42)),
                    ..r("dev.cdevents.change.created.0.4.0")
                },
            ),
            ("T300".into(), r("dev.cdevents.change.merged.0.3.0")),
            ("T301".into(), r("TASK_STATE_FAILED")),
            ("T302".into(), r("liminal.unknown")),
        ]);
        s
    }

    #[test]
    fn a_job_is_selected_and_opens_its_detail() {
        let mut s = planning();
        s.reconcile();
        let logs = Path::new("tests/fixtures/top");
        for key in *b"jjj" {
            assert!(!s.handle(key, logs));
        }
        assert_eq!(s.view.selected, Some(job("Codex (OpenAI)", "1")));
        let frame = render(&s).0;
        assert!(
            frame.contains("> T304  Codex·model not reported"),
            "{frame}"
        );
        s.handle(b'\r', logs);
        let detail = render(&s).0;
        for part in [
            "T304  ",
            "Kind T304 (its task ID)",
            "State running  elapsed 1h00m  tokens 90:12",
            "idle 5s",
            "cost $0.13",
        ] {
            assert!(detail.contains(part), "{part}: {detail}");
        }
        s.handle(b'\r', logs);
        assert!(table(&s).contains("> T304"));
    }

    /// The rows on screen, the key bar's reverse video as brackets.
    pub(super) fn shown(s: &Snapshot) -> Vec<String> {
        let frame = render(s)
            .0
            .replace("\u{1b}[7m", "[")
            .replace("\u{1b}[27m", "]");
        frame.split("\r\n").map(str::to_owned).collect()
    }

    /// The rows above the key bar, without the fold marks.
    pub(super) fn table(s: &Snapshot) -> String {
        let rows = shown(s).into_iter().filter(|l| !l.starts_with("F1["));
        let rows: Vec<_> = rows.map(|l| flat(&l, jobs::marks(s))).collect();
        rows.join("\n").trim_end().to_owned()
    }

    /// A row as a plain print has it, without the `marks` cells.
    pub(super) fn flat(line: &str, marks: usize) -> String {
        let signs = ["[-]", "[+]", "   ", "-", "+", " "];
        let own = |sign: &&str| sign.len() + 2 == marks && line.get(1..=sign.len()) == Some(sign);
        match (signs.iter().any(own), line.chars().next()) {
            (true, Some('>')) => format!("> {}", &line[marks..]),
            (true, Some(' ')) => line[marks..].to_owned(),
            _ => line.to_owned(),
        }
    }

    /// The selection of a job row.
    pub(super) fn job(provider: &str, id: &str) -> jobs::Pick {
        jobs::Pick::Job(provider.into(), id.into())
    }

    fn provider(name: &str) -> jobs::Pick {
        jobs::Pick::Provider(name.into())
    }

    fn squeezed(line: &str) -> String {
        line.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn planning_frame() {
        let s = planning();
        let frame = table(&s);
        let lines: Vec<_> = frame.lines().map(squeezed).collect();
        assert_eq!(
            lines,
            [
                "Aeon 12:00:00 UTC 2s today PT landed 1 failed 1",
                "AGENT PROVIDER BALANCE PACE CPU RSS FILES LOAD PROCS",
                "Claude (Anthropic) unknown unknown",
                "T306 Claude·model not reported stalled 30m00s",
                "Codex (OpenAI) unknown unknown",
                "T304 Codex·model not reported running 1h00m",
                "tokens 90:12",
                "Gemini-AG (Google) unknown unknown",
                "Grok (xAI) unknown unknown",
                "T305 Grok·model not reported quiet 10m00s",
                "OpenRouter unknown -",
                "T307 GLM-OR·model not reported finished-unreviewed 5m00s",
                "tokens 30:2",
            ]
        );
    }

    #[test]
    fn recorded_readings_feed_balance_and_pace() {
        let dir = std::env::temp_dir().join(format!("aeon-live-readings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        crate::store::record::run(
            &dir,
            &words(&[
                "probe",
                "--agent",
                "Claude",
                "--window",
                "weekly",
                "--used-pct",
                "40",
                "--resets-at",
                "2026-12-21T00:00:00Z",
                "--at",
                "2026-12-17T11:00:00Z",
            ]),
        )
        .unwrap();
        let mut s = planning();
        let line = |s: &Snapshot| {
            table(s)
                .lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                .find(|l| l.starts_with("Claude (Anthropic)"))
                .unwrap()
        };
        assert_eq!(line(&s), "Claude (Anthropic) unknown unknown");
        s.readings = crate::store::readings(&dir, s.now);
        // 3.5 of 7 days gone: the target is 49%, 40% used is behind.
        assert_eq!(line(&s), "Claude (Anthropic) 60% behind");
        // Read an hour ago: nothing extra. Older than that, the second line says so.
        let second = |s: &Snapshot| {
            let text = table(s);
            let mut lines = text
                .lines()
                .skip_while(|l| !l.contains("Claude (Anthropic)"));
            lines.nth(1).unwrap_or_default().trim().to_owned()
        };
        assert!(!second(&s).contains("read "), "{}", second(&s));
        s.now += chrono::Duration::hours(2);
        s.readings = crate::store::readings(&dir, s.now);
        assert!(line(&s).starts_with("Claude (Anthropic) 60% "));
        assert_eq!(second(&s), "read 3h ago");
        // Past its reset it is no balance any more.
        s.now += chrono::Duration::days(4);
        s.readings = crate::store::readings(&dir, s.now);
        assert_eq!(line(&s), "Claude (Anthropic) unknown unknown");
        assert_eq!(second(&s), "last good: 40% used, 4d ago");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_probe_keeps_balance_and_pace_and_says_so_beneath() {
        let dir = std::env::temp_dir().join(format!("aeon-live-refused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let add = |line: &str| {
            let serde_json::Value::Object(event) = serde_json::from_str(line).unwrap() else {
                panic!("{line}");
            };
            crate::store::record::append(&dir, event).unwrap();
        };
        add(
            r#"{"event":"probe","agent":"Grok","window":"weekly","used_pct":3,"resets_at":"2026-12-24T08:00:00Z","ts":"2026-12-17T10:00:00Z"}"#,
        );
        add(
            r#"{"event":"probe","agent":"Grok","window":"weekly","failed":"refused","ts":"2026-12-17T11:59:00Z"}"#,
        );
        add(
            r#"{"event":"balance","agent":"OpenRouter","usd_remaining":50,"note":"opening","ts":"2026-12-17T11:58:00Z"}"#,
        );
        add(
            r#"{"event":"probe","agent":"OpenRouter","window":"weekly","failed":"refused","ts":"2026-12-17T11:59:00Z"}"#,
        );
        let mut s = planning();
        s.readings = crate::store::readings(&dir, s.now);
        for width in [80, 110] {
            s.size = (width, 24);
            let lines = shown(&s);
            let two = |name: &str| {
                let at = lines.iter().position(|l| l.contains(name)).unwrap();
                let words: Vec<_> = lines[at].split_whitespace().skip(1).collect();
                (words.join(" "), lines[at + 1].trim())
            };
            let grok = ("Grok (xAI) 97% on time", "read 2h ago, probe failed");
            assert_eq!(two("Grok (xAI)"), (grok.0.to_owned(), grok.1), "{width}");
            let router = ("OpenRouter $50.00 -", "read 2m ago, probe failed");
            assert_eq!(
                two("OpenRouter"),
                (router.0.to_owned(), router.1),
                "{width}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_recorded_openrouter_balance_shows_on_its_row() {
        let dir = std::env::temp_dir().join(format!("aeon-live-credits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let record = |agent: &str, usd: &str, note: &str, at: &str| {
            let words = ["balance", "--agent", agent, "--usd-remaining", usd];
            let words = words.into_iter().chain(["--note", note, "--at", at]);
            crate::store::record::run(&dir, &words.map(str::to_owned).collect::<Vec<_>>()).unwrap();
        };
        let mut s = planning();
        let line = |s: &Snapshot| {
            table(s)
                .lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                .find(|l| l.starts_with("OpenRouter"))
                .unwrap()
        };
        // Pay as you go has no pace, with a balance or without.
        assert_eq!(line(&s), "OpenRouter unknown -");
        record("OpenRouter", "50", "opening", "2026-12-15T12:00:00Z");
        s.readings = crate::store::readings(&dir, s.now);
        assert_eq!(line(&s), "OpenRouter $50.00 -");
        // A client's own reading is of the same account: $10 in two days.
        record("DeepSeek-OR", "40", "after a run", "2026-12-17T11:00:00Z");
        s.readings = crate::store::readings(&dir, s.now);
        assert_eq!(line(&s), "OpenRouter $40.00 -");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn golden_frame_from_store_data() {
        let s = planning();
        // The exact frame, spacing included, from store rows and reported events.
        let mut golden = vec![
            "Aeon  12:00:00 UTC  2s  today PT  landed 1  failed 1",
            "AGENT PROVIDER              BALANCE     PACE     CPU       RSS  FILES   LOAD  PROCS",
            " [-] Claude (Anthropic)     unknown  unknown",
            "       T306  Claude·model not reported  stalled  30m00s",
            " [-] Codex (OpenAI)         unknown  unknown",
            "       T304  Codex·model not reported  running  1h00m",
            "         tokens 90:12",
            "     Gemini-AG (Google)     unknown  unknown",
            " [-] Grok (xAI)             unknown  unknown",
            "       T305  Grok·model not reported  quiet  10m00s",
            " [-] OpenRouter             unknown        -",
            "       T307  GLM-OR·model not reported  finished-unreviewed  5m00s",
            "         tokens 30:2",
        ];
        assert_eq!(s.size, (100, 24));
        golden.resize(23, "");
        let bar = "F1[ Help ] F3[ Search ] F5[ Collapse all ] F6[ Sort CPU ] F10[ Quit ] ";
        golden.push(bar);
        assert_eq!(shown(&s), golden);
    }

    #[test]
    fn a_routed_model_row_is_its_label_alone_like_every_other() {
        let at = "2026-12-17T11:55:00Z";
        let model = Some("z-ai/glm-a-long-model-name-1214");
        let mut s = fed(
            &[(4, "GLM-OR", "aider", model, Some("medium"), None, at)],
            &[],
        );
        s.size = (100, 24);
        let frame = table(&s);
        let row = frame.lines().find(|l| l.contains("glm-a-long")).unwrap();
        assert_eq!(row, "  GLM-OR·glm-a-long-model-name-1214·medium");
    }

    #[test]
    fn view_opens_no_path_under_the_current_directory() {
        // The view reads the store in the state dir, the OS and agents' own
        // session data; nothing relative to the working directory.
        for (name, src) in [
            ("live.rs", include_str!("live.rs")),
            ("panes.rs", include_str!("live/panes.rs")),
            ("runs.rs", include_str!("live/runs.rs")),
            ("detail.rs", include_str!("live/detail.rs")),
            ("feed.rs", include_str!("live/feed.rs")),
        ] {
            let code = src.split("#[cfg(test)]").next().unwrap();
            for relative in [
                "Path::new(\".\")",
                "Path::new(\"logs\")",
                "Path::new(\"ledger\")",
                "read_ledger",
                "ledger::quota::read",
                "current_dir()",
                "ledger::Ledger",
            ] {
                assert!(!code.contains(relative), "{name} uses {relative}");
            }
        }
    }

    #[test]
    fn worker_line_reads_the_event_log() {
        let dir = std::env::temp_dir().join(format!("aeon-live-events-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("events.jsonl");
        let events = [
            serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "T1347q",
                "lmproject": "Zeta", "data": {"status": {"state": "TASK_STATE_COMPLETED"}}}),
            serde_json::json!({"type": crate::protocol::cdevents::CHANGE_CREATED, "lmtask": "T1347q",
                "data": {"customData": {"gen_ai.usage.input_tokens": 251004,
                "gen_ai.usage.output_tokens": 52873}}}),
            serde_json::json!({"type": "org.example.future", "lmtask": "T9", "data": {}}),
        ];
        let text: String = events.iter().map(|e| format!("{e}\n")).collect();
        std::fs::write(&log, text).unwrap();
        let mut s = fed(
            &[
                (
                    1,
                    "Codex",
                    "codex",
                    None,
                    None,
                    Some("T1347q"),
                    "2026-12-17T11:58:26Z",
                ),
                (
                    2,
                    "Codex",
                    "codex",
                    None,
                    None,
                    Some("T9"),
                    "2026-12-17T11:58:26Z",
                ),
            ],
            &[],
        );
        s.size = (120, 24);
        s.idle = BTreeMap::from([(1, 75), (2, 75)]);
        s.reported = feed::collect(&feed::Events::read(&log), &s.live);
        let frame = table(&s);
        let under: Vec<_> = frame.lines().filter(|l| l.starts_with(' ')).collect();
        assert_eq!(
            under,
            [
                "  T1347q  Codex·model not reported  finished-unreviewed  1m34s",
                "    tokens 251004:52873",
                // Nothing more is known of T9, so it has no second line.
                "  T9  Codex·model not reported  running  1m34s",
            ],
            "{frame}"
        );
        // All its events report is in the detail.
        s.view.selected = Some(job("Codex (OpenAI)", "1"));
        s.view.detail = Some(vec![]);
        s.load_detail(Path::new("tests/fixtures/top"));
        let detail = table(&s);
        assert!(
            detail.contains(
                "T1347q::Zeta  finished-unreviewed  1m34s  idle 1m15s  load -  tokens 251004:52873  cost -"
            ),
            "{detail}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn screen_shows_no_ranking() {
        // Owner 2026-12-20: Aeon monitors and controls; ranking lives in the brief.
        let s = planning();
        let (frame, _) = render(&s);
        for word in ["podium", "rank", "σ", " z ", "value %", "1st", "2nd", "3rd"] {
            assert!(!frame.contains(word), "ranking {word:?} on the live screen");
        }
    }

    #[test]
    fn escapes_are_masked_and_clipping_is_safe() {
        let mut s = fed(
            &[(
                1,
                "A\u{1b}[J",
                "claude",
                Some("m"),
                Some("low"),
                Some("T1\u{1b}[J"),
                "2026-12-17T11:59:00Z",
            )],
            &[],
        );
        let frame = table(&s);
        assert!(!frame.contains('\x1b'), "{frame}");
        assert!(frame.contains("A?[J·m·low"), "{frame}");
        s.size = (5, 1);
        s.offset = 100;
        let (clipped, offset) = render(&s);
        assert!(offset < 100 && clipped.chars().count() <= 4);
    }

    #[test]
    fn live_model_tree_groups_by_version_and_effort() {
        let astra = Some("openai/gpt-6.3-astra");
        let mut s = fed(
            &[
                (
                    5,
                    "Codex",
                    "codex",
                    astra,
                    Some("low"),
                    None,
                    "2026-12-17T10:10:00Z",
                ),
                (
                    1,
                    "Codex",
                    "codex",
                    astra,
                    Some("high"),
                    Some("T11"),
                    "2026-12-17T11:58:00Z",
                ),
                (
                    2,
                    "Codex",
                    "codex",
                    astra,
                    Some("low"),
                    Some("T12"),
                    "2026-12-17T11:50:00Z",
                ),
                (
                    3,
                    "Codex",
                    "codex",
                    None,
                    None,
                    Some("T13"),
                    "2026-12-17T11:59:00Z",
                ),
            ],
            &[5],
        );
        s.idle = BTreeMap::from([(1, 0), (2, 600), (3, 0)]);
        s.view.filter = "codex".into();
        let frame = table(&s);
        let lines: Vec<_> = frame.lines().map(squeezed).skip(3).collect();
        assert_eq!(
            lines,
            [
                "Codex (OpenAI) unknown unknown",
                "T13 Codex·model not reported running 1m00s",
                "Codex·gpt-6.3-astra·high",
                "T11 running 2m00s",
                "Codex·gpt-6.3-astra·low",
                "T12 quiet 10m00s",
            ],
            "{frame}"
        );
        assert!(!frame.contains("·?"));
        assert!(frame.lines().nth(6).unwrap().starts_with("    T11"));
        assert!(!send(&mut s, b"/co\r"));
        assert!(!render(&s).0.contains("No matching agents"));
        s.size = (32, 2);
        assert!(!render(&s).0.contains("T11"));
        for _ in 0..10 {
            assert!(!send(&mut s, b"J"));
            s.reconcile();
            if render(&s).0.contains("T11") {
                return;
            }
        }
        panic!("live task was not reachable by scrolling");
    }

    #[test]
    fn openrouter_clients_share_one_row() {
        let at = "2026-12-17T11:10:00Z";
        let deepseek = Some("openrouter/deepseek/deepseek-v4.1-flash");
        let glm = Some("z-ai/glm");
        let s = fed(
            &[
                (
                    1,
                    "DeepSeek-OR",
                    "aider",
                    deepseek,
                    Some("medium"),
                    None,
                    at,
                ),
                (2, "GLM-OR", "aider", glm, Some("none"), None, at),
            ],
            &[],
        );
        let frame = table(&s);
        assert_eq!(frame.matches("OpenRouter").count(), 1, "{frame}");
        assert!(
            frame
                .lines()
                .any(|l| l.starts_with("  DeepSeek-OR·deepseek-v4.1-flash·medium")),
            "{frame}"
        );
        assert!(frame.contains("GLM-OR·glm·none"), "{frame}");
    }

    #[test]
    fn tiers_and_clients_share_plans() {
        let at = "2026-12-17T11:59:00Z";
        let s = fed(
            &[
                (
                    1,
                    "Codex-Sol",
                    "codex",
                    Some("gpt-6.2-sol"),
                    Some("high"),
                    Some("T1"),
                    at,
                ),
                (
                    2,
                    "Haiku",
                    "claude",
                    Some("haiku"),
                    Some("low"),
                    Some("T2"),
                    at,
                ),
                (
                    3,
                    "Gemma-OR",
                    "aider",
                    Some("gemma-4"),
                    Some("none"),
                    Some("T3"),
                    at,
                ),
                (
                    4,
                    "Flint-OR",
                    "aider",
                    Some("flint:free"),
                    Some("none"),
                    Some("T4"),
                    at,
                ),
            ],
            &[],
        );
        let frame = table(&s);
        let mut plan = "";
        let mut found = Vec::new();
        for line in frame.lines() {
            if !line.starts_with(' ') {
                plan = line.split_whitespace().next().unwrap();
            }
            if line.contains('·') {
                found.push((plan, line.split_whitespace().next().unwrap()));
            }
        }
        assert_eq!(
            found,
            [
                ("Claude", "Haiku·haiku·low"),
                ("Codex", "Codex-Sol·gpt-6.2-sol·high"),
                ("OpenRouter", "Flint-OR·flint:free·none"),
                ("OpenRouter", "Gemma-OR·gemma-4·none")
            ],
            "{frame}"
        );
        for task in ["T1", "T2", "T3", "T4"] {
            assert!(frame.contains(task));
        }
    }

    #[test]
    fn signs_beyond_ascii_only_where_the_terminal_has_them() {
        for (vars, shows) in [
            (&[][..], false),
            (&[("WT_SESSION", "x")], true),
            (&[("TERM_PROGRAM", "vscode")], true),
            (&[("COLORTERM", "truecolor"), ("LANG", "C")], true),
            (&[("LANG", "en_US.UTF-8"), ("TERM", "xterm")], true),
            (&[("LANG", "en_US.UTF-8"), ("TERM", "linux")], false),
            (&[("LANG", "C.utf8"), ("LC_ALL", "C")], false),
            (&[("LANG", "C.utf8"), ("LC_ALL", "")], true),
        ] {
            let var = |name: &str| {
                let found = vars.iter().find(|(n, _)| *n == name);
                found.map(|(_, v)| v.to_string())
            };
            assert_eq!(beyond_ascii(var), shows, "{vars:?}");
        }
    }

    #[test]
    fn exits_and_unwind() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let restored = AtomicBool::new(false);
        let result = std::panic::catch_unwind(|| {
            let _guard = Screen(|| restored.store(true, Ordering::Relaxed));
            panic!("interrupted frame");
        });
        assert!(result.is_err());
        assert!(restored.load(Ordering::Relaxed));
    }

    #[test]
    fn label_keeps_ascii_and_space_and_masks_other_chars() {
        assert_eq!(label("Aa0~", 4), "Aa0~");
        assert_eq!(label("a b", 3), "a b");
        assert_eq!(label("a\u{e9}b", 3), "a?b");
        assert_eq!(label("a\nb\u{7f}c", 3), "a?b");
        assert_eq!(label("\u{1f600}ab", 2), "?a");
        assert_eq!(label("abcdef", 3), "abc");
        assert_eq!(label("abcdef", 0), "");
    }

    #[test]
    fn age_formats_seconds_minutes_and_hours() {
        assert_eq!(age(None), "-");
        assert_eq!(age(Some(-5)), "0s");
        assert_eq!(age(Some(0)), "0s");
        assert_eq!(age(Some(59)), "59s");
        assert_eq!(age(Some(60)), "1m00s");
        assert_eq!(age(Some(3599)), "59m59s");
        assert_eq!(age(Some(3600)), "1h00m");
        assert_eq!(age(Some(7265)), "2h01m");
    }

    #[test]
    fn only_recognised_agents_and_live_tasks_show() {
        let mut s = fed(
            &[(
                7,
                "Codex",
                "codex",
                None,
                None,
                Some("T304"),
                "2026-12-17T11:00:00Z",
            )],
            &[7],
        );
        let frame = render(&s).0;
        assert!(
            frame.contains("Codex (OpenAI)") && !frame.contains("T304"),
            "{frame}"
        );
        // A process of an agent never recorded still runs: it is a job.
        let mut sample = crate::Snapshot::default();
        sample.processes.insert(
            9,
            crate::ProcessSample {
                entry: crate::recognize("grok", &[]),
                ..Default::default()
            },
        );
        s.agents = Some(crate::Reducer::default().reduce(sample));
        let frame = render(&s).0;
        assert!(frame.contains("  -  Grok·model not reported"), "{frame}");
    }

    pub(super) fn process_fixture() -> Snapshot {
        use crate::{CpuTicks, ProcessSample, Reducer, recognize};
        let at = "2026-12-17T11:59:55Z";
        let mut s = fed(
            &[
                (7, "Codex", "codex", None, None, Some("Ta"), at),
                (8, "Grok", "grok", None, None, Some("Tb"), at),
            ],
            &[],
        );
        // Only Ta's events report a context; Grok's has none.
        for (task, context) in [("Ta", Some((23, 100))), ("Tb", None)] {
            s.reported.insert(
                task.into(),
                Reported {
                    context,
                    ..Default::default()
                },
            );
        }
        let mut reducer = Reducer::default();
        for second in 1..=2 {
            let mut sample = crate::Snapshot {
                monotonic: std::time::Duration::from_secs(second),
                process_ticks_per_second: 100,
                ..Default::default()
            };
            sample.host.logical_cpus = 2;
            for (pid, image) in [(7, "codex"), (8, "grok"), (9, "editor")] {
                sample.processes.insert(
                    pid,
                    ProcessSample {
                        start: 50,
                        entry: recognize(image, &[]),
                        cpu: Some(CpuTicks {
                            user: second * 50,
                            system: 0,
                        }),
                        resident_bytes: Some(64 << 20),
                        open_resources: (pid == 7).then_some(12),
                        sockets: (pid == 7).then(Vec::new),
                        ..Default::default()
                    },
                );
            }
            s.agents = Some(reducer.reduce(sample));
        }
        s
    }

    /// The recorded process snapshot of tests/fixtures/top: the desktop app
    /// with its helpers, two Claude CLIs, Codex through its node wrapper,
    /// an untasked Grok, aider under Python, and two non-agent processes.
    pub(super) fn agents_fixture() -> Snapshot {
        type Row = (u32, u32, u64, String, Vec<String>, Option<String>, u64, u64);
        let at = "2026-12-17T11:58:00Z";
        let mut s = fed(
            &[
                (
                    200,
                    "Claude",
                    "claude",
                    Some("claude-opus-5-5"),
                    Some("medium"),
                    Some("T1505"),
                    at,
                ),
                (
                    301,
                    "Codex",
                    "codex",
                    Some("gpt-6.3-astra"),
                    Some("high"),
                    Some("T1400"),
                    at,
                ),
                (
                    500,
                    "GLM-OR",
                    "aider",
                    Some("z-ai/glm"),
                    Some("none"),
                    Some("T1450"),
                    at,
                ),
                (9, "Grok", "grok", None, None, None, "2026-12-17T09:00:00Z"),
                (
                    8,
                    "Gemini-AG",
                    "agy",
                    None,
                    None,
                    None,
                    "2026-12-16T12:00:00Z",
                ),
            ],
            &[8, 9],
        );
        s.size = (0, 0);
        let raw: Vec<Row> =
            serde_json::from_str(include_str!("../tests/fixtures/top/agents-snapshot.json"))
                .unwrap();
        let mut reducer = crate::Reducer::default();
        for second in 1..=2u64 {
            let mut sample = crate::Snapshot {
                monotonic: std::time::Duration::from_secs(second),
                process_ticks_per_second: 100,
                ..Default::default()
            };
            sample.host.logical_cpus = 4;
            for (pid, parent, start, image, argv, cwd, mib, threads) in &raw {
                let args: Vec<_> = argv.iter().map(String::as_str).collect();
                sample.processes.insert(
                    *pid,
                    crate::ProcessSample {
                        parent: Some(*parent),
                        start: *start,
                        entry: crate::recognize(image, &args),
                        cpu: Some(crate::CpuTicks {
                            user: second * u64::from(*pid),
                            system: 0,
                        }),
                        resident_bytes: Some(mib << 20),
                        threads: Some(*threads),
                        command: Some(crate::Command {
                            image: image.clone(),
                            argv: argv.clone(),
                            cwd: cwd.clone(),
                            title: None,
                        }),
                        ..Default::default()
                    },
                );
            }
            mark_live(&mut sample, &s.live);
            s.agents = Some(reducer.reduce(sample));
        }
        // Claude Code at pid 200 hosts two subagent tasks in-process.
        s.hosted = BTreeMap::from([(200, vec!["T1505a".into(), "T1505b".into()])]);
        s.reported.insert(
            "T1505a".into(),
            Reported {
                project: Some("Aeon".into()),
                stage: Some("TASK_STATE_WORKING".into()),
                ..Default::default()
            },
        );
        s
    }

    /// The rows under each provider, spacing squeezed.
    fn under(frame: &str, name: &str) -> Vec<String> {
        let mut lines = frame.lines().skip_while(|l| !l.starts_with(name));
        lines.next().unwrap_or_else(|| panic!("no {name}: {frame}"));
        lines
            .take_while(|l| l.starts_with(' '))
            .map(squeezed)
            .collect()
    }

    #[test]
    fn every_running_process_is_one_job_under_its_model() {
        let s = agents_fixture();
        let frame = render(&s).0;
        assert_eq!(
            under(&frame, "Claude (Anthropic)"),
            [
                "Claude app 3 processes cpu 75.8% rss 540MiB",
                r#"- "planning" Claude·model not reported"#,
                "Claude·claude-opus-5-5·medium 100.2% 408MiB - - 2",
                "T1505 2m00s",
                "T1505a agent working",
                "T1505b agent",
            ],
            "{frame}"
        );
        // One model row for node and the CLI it runs.
        assert_eq!(
            under(&frame, "Codex (OpenAI)"),
            [
                "Codex·gpt-6.3-astra·high 150.2% 180MiB - - 2",
                "T1400 2m00s"
            ],
            "{frame}"
        );
        assert_eq!(
            under(&frame, "Grok"),
            [r#"- "scratch" Grok·model not reported"#],
            "{frame}"
        );
        assert_eq!(
            under(&frame, "OpenRouter"),
            ["GLM-OR·glm·none 125.0% 210MiB - - 1", "T1450 2m00s"],
            "{frame}"
        );
        // Nothing of it runs: the provider stays, with its last-seen time.
        assert_eq!(under(&frame, "Gemini-AG"), ["last seen 24h00m ago"]);
        for absent in ["pid ", "notepad", "bash", "RUNS", "Installed", "thr "] {
            assert!(!frame.contains(absent), "{absent}: {frame}");
        }
        for task in ["T1505 ", "T1505a", "T1505b", "T1400", "T1450"] {
            assert_eq!(frame.matches(task).count(), 1, "{task}: {frame}");
        }
    }

    #[test]
    fn a_provider_and_a_model_total_their_processes() {
        let s = agents_fixture();
        let frame = s.agents.as_ref().unwrap();
        let text = render(&s).0;
        let model = "Codex·gpt-6.3-astra·high";
        for (pick, row, processes, mib) in [
            (
                provider("Claude (Anthropic)"),
                "Claude (",
                6,
                300 + 150 + 90 + 400 + 8 + 380,
            ),
            (
                jobs::Pick::Model("Codex (OpenAI)".into(), model.into()),
                "  Codex·",
                2,
                60 + 120,
            ),
        ] {
            let trees = jobs::trees(&s, &pick);
            let members: Vec<_> = trees
                .iter()
                .flat_map(|id| &frame.trees[id].1.processes)
                .collect();
            let rss: u64 = members.iter().map(|m| m.resident_bytes.unwrap()).sum();
            assert_eq!((members.len(), rss >> 20), (processes, mib));
            let line = text.lines().find(|l| l.starts_with(row)).unwrap();
            assert!(line.contains(&format!(" {mib}MiB ")), "{line}");
            assert!(line.ends_with(&format!(" {processes}")), "{line}");
        }
    }

    #[test]
    fn details_show_the_pids_and_each_process() {
        let mut s = agents_fixture();
        let mut detail = |pick: jobs::Pick| {
            assert!(s.picks().contains(&pick), "{pick:?}");
            s.view.selected = Some(pick);
            s.view.detail = Some(vec![]);
            s.load_detail(Path::new("tests/fixtures/top"));
            render(&s).0
        };
        let has = |detail: &str, parts: &[&str]| {
            for part in parts {
                assert!(detail.contains(part), "{part}: {detail}");
            }
        };
        let claude = "Claude (Anthropic)";
        let app = detail(jobs::Pick::App(claude.into()));
        has(&app, &["Processes 3", "pid 100  claude  app  u  "]);
        has(&app, &["pid 101  claude  helper renderer  "]);
        has(&app, &["pid 102  claude  helper gpu-process  "]);
        let own = detail(job(claude, "200"));
        has(&own, &["ClaudeCode #200", "Kind T1505 (its task ID)"]);
        has(&own, &["pid 200  claude  subagent host  wt-claude-T1505"]);
        has(&own, &["cpu 50.0%  rss 400MiB  thr 18"]);
        assert!(!own.contains("pid 210") && !own.contains("pid 100"));
        let inside = detail(job(claude, "200/T1505a"));
        has(&inside, &["Started as agent (its events name process 200)"]);
        has(&inside, &["Session #200"]);
        let astra = "Codex·gpt-6.3-astra·high";
        let model = detail(jobs::Pick::Model("Codex (OpenAI)".into(), astra.into()));
        has(&model, &["Codex·gpt-6.3-astra·high"]);
        has(&model, &["pid 300  node  wrapper", "pid 301  codex  cli"]);
        assert!(!model.contains("pid 200"));
        let all = detail(provider(claude));
        has(&all, &["Balance unknown  Pace unknown"]);
        has(&all, &["pid 100", "pid 200", "pid 210"]);
    }

    #[test]
    fn hosted_tasks_are_read_from_lmpid() {
        let events = [
            serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "S1",
                "lmpid": "200", "data": {"status": {"state": "TASK_STATE_WORKING"}}}),
            serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "S2",
                "lmpid": 200, "data": {}}),
            serde_json::json!({"type": crate::protocol::a2a::STATUS_TYPE, "lmtask": "S3",
                "lmpid": "x", "data": {}}),
        ];
        let hosted = feed::Events::from_events(&events).hosted();
        assert_eq!(
            hosted,
            BTreeMap::from([(200, vec!["S1".to_string(), "S2".into()])])
        );
    }

    fn send(s: &mut Snapshot, bytes: &[u8]) -> bool {
        let mut decoder = keys::Decoder::default();
        bytes
            .iter()
            .copied()
            .map(Some)
            .chain([None])
            .filter_map(|b| decoder.feed(b))
            .any(|k| s.handle(k, Path::new("tests/fixtures/top")))
    }

    /// The pid of the selected job.
    pub(super) fn pid(s: &Snapshot) -> Option<u32> {
        match s.view.selected.as_ref()? {
            jobs::Pick::Job(_, id) => id.parse().ok(),
            _ => None,
        }
    }

    #[test]
    fn arrows_detail_and_exit() {
        let mut s = process_fixture();
        s.reconcile();
        s.size = (120, 60);
        assert!(table(&s).contains("> Codex (OpenAI)"));
        // Codex, its job, Grok, its job.
        assert!(!send(&mut s, b"\x1b[B\x1b[Bj\r"));
        let detail = render(&s).0;
        for part in [
            "Grok #8",
            "Quota n/a",
            "fixture",
            "timed_out",
            "file write?",
            "Actions tail",
        ] {
            assert!(detail.contains(part), "{part}: {detail}");
        }
        assert!(!detail.contains("proc_start") && !detail.contains("unrelated"));
        assert!(!send(&mut s, b"\x1bOA\x1bOA"));
        let frame = render(&s).0;
        assert!(
            frame.contains("Codex #7")
                && frame.contains("7 Ta active")
                && !frame.contains("fixture"),
            "{frame}"
        );
        assert!(!send(&mut s, b"\njj"));
        assert!(table(&s).contains("> Tb"));
        for bytes in [b"kk".as_slice(), b"\x1b[A\x1b[A"] {
            assert!(!send(&mut s, bytes));
            assert_eq!(pid(&s), Some(7));
            assert!(!send(&mut s, b"\x1bOBj"));
            assert_eq!(pid(&s), Some(8));
        }
        for key in [b'q', 3] {
            assert!(send(&mut s, &[key]));
        }
    }

    #[test]
    fn filter_edit_and_refresh() {
        let mut s = process_fixture();
        s.reconcile();
        assert!(!send(&mut s, b"/qjs"));
        assert!(render(&s).0.contains("No matching agents"));
        assert!(!send(&mut s, b"\x1b"));
        assert!(!s.view.editing);
        assert!(!send(&mut s, b"/Grx\x7fo\r"));
        let frame = table(&s);
        assert!(frame.contains("> Grok") && !frame.contains("Codex"));
        // The selected job ends: its provider is selected, no detail open.
        assert!(!send(&mut s, b"/\rj\r"));
        assert_eq!(pid(&s), Some(8));
        assert!(s.view.detail.is_some());
        s.live.retain(|r| r.pid != 8);
        s.agents.as_mut().unwrap().trees.retain(|id, _| id.pid != 8);
        s.reconcile();
        assert!(s.view.detail.is_none());
        assert_eq!(s.view.selected, Some(provider("Grok (xAI)")));
        assert!(!render(&s).0.contains("Tb"));
    }

    #[test]
    fn sorting_and_small_viewport() {
        let mut s = process_fixture();
        let last = |s: &mut Snapshot, change: &dyn Fn(&mut crate::Tree)| {
            let trees = &mut s.agents.as_mut().unwrap().trees;
            change(&mut trees.values_mut().last().unwrap().1);
        };
        last(&mut s, &|t| t.resident_bytes.value = Some(128 << 20));
        s.reconcile();
        let first = |s: &Snapshot| s.picks()[0].provider().to_owned();
        assert_eq!(first(&s), "Codex (OpenAI)");
        assert!(!send(&mut s, b"s"));
        assert_eq!(first(&s), "Grok (xAI)");
        assert_eq!(s.view.selected, Some(provider("Codex (OpenAI)")));
        s.size = (40, 2);
        assert!(table(&s).contains("> Codex"));
        assert!(!send(&mut s, b"s"));
        assert_eq!(first(&s), "Codex (OpenAI)");
        last(&mut s, &|t| t.host_share = Some(0.9));
        assert!(!send(&mut s, b"s"));
        assert_eq!(first(&s), "Grok (xAI)");
    }

    #[test]
    fn live_layout_resize_keeps_scroll_and_selection() {
        let mut s = process_fixture();
        let trees = &mut s.agents.as_mut().unwrap().trees;
        let (&id, &(agent, _)) = trees.last_key_value().unwrap();
        for pid in 10..60 {
            trees.insert(crate::Lifetime { pid, ..id }, (agent, Default::default()));
        }
        s.reconcile();
        assert!(!send(&mut s, b"jjJJ"));
        let selected = s.view.selected.clone();
        assert_eq!(selected, Some(provider("Grok (xAI)")));
        let sizes = [
            (120, 40),
            (80, 24),
            (40, 12),
            (40, 40),
            (120, 12),
            (59, 24),
            (99, 24),
            (100, 23),
            (100, 24),
        ];
        for size in sizes {
            assert!(s.resize(size));
            let (_, offset) = render(&s);
            let frame = shown(&s).join("\n");
            s.offset = offset;
            assert_eq!(s.view.selected, selected);
            assert!(table(&s).contains("> Grok (xAI)"), "{size:?}: {frame}");
            let wide = |line: &str| line.chars().count() >= usize::from(size.0);
            assert!(
                !frame.replace(['[', ']'], "").lines().any(wide),
                "{size:?}: {frame}"
            );
            assert!(frame.split('\n').count() == usize::from(size.1));
        }
        // The last of its 51 jobs stays on screen at every size.
        assert!(!send(&mut s, b"\x1b[F"));
        while pid(&s).is_none() {
            assert!(!send(&mut s, b"k"));
        }
        for size in [(40, 12), (80, 24), (120, 40)] {
            assert!(s.resize(size));
            let (frame, offset) = render(&s);
            assert!(table(&s).contains("> -"), "{size:?}: {frame}");
            s.offset = offset;
        }
    }

    #[test]
    fn no_line_is_wider_than_the_screen() {
        let mut s = agents_fixture();
        for pid in [200, 301, 500] {
            s.reported.entry(format!("T{pid}")).or_default();
        }
        let folder = std::path::PathBuf::from("C:\\src\\wt-claude-T1505-a-rather-long-folder-name");
        s.live[0].cwd = Some(folder.display().to_string());
        let change = runs::Change {
            added: 1234,
            removed: 567,
            jobs: 3,
        };
        s.run_lines.insert(folder, Some(change));
        for width in [40, 60, 80, 150] {
            s.size = (width, 60);
            let frame = shown(&s).join("\n").replace(['[', ']'], "");
            for line in frame.lines() {
                assert!(line.chars().count() < usize::from(width), "{width}: {line}");
            }
            // Nothing is cut off either; a name longer than the line breaks.
            let text = squeezed(&frame);
            if width == 40 {
                continue;
            }
            for part in ["lines +1234/-567", "shared by 3 jobs", "long-folder-name"] {
                assert!(text.contains(part), "{width} {part}: {frame}");
            }
        }
    }

    /// A shorter screen gives up second lines, from the bottom, and only as
    /// many as it must; the jobs all stay while their own lines fit.
    #[test]
    fn second_lines_use_every_row_that_is_free() {
        let mut s = agents_fixture();
        for row in &mut s.live {
            row.cwd = Some(format!("/w/folder-{}", row.pid));
        }
        s.size = (100, 60);
        let (_, rows) = jobs::table(&s);
        let first: usize = rows.iter().map(|r| r.lines.len()).sum();
        let more: usize = rows.iter().map(|r| r.more.len()).sum();
        assert!(more >= 4, "{more}");
        // The header, the table's head and the bar take one row each.
        for free in 0..=more + 2 {
            s.size.1 = (3 + first + free) as u16;
            let shown = shown(&s);
            let blank = shown.iter().filter(|l| l.is_empty()).count();
            assert_eq!(blank, free.saturating_sub(more), "{free}: {shown:#?}");
            for line in rows.iter().flat_map(|r| &r.lines) {
                assert!(shown.contains(line), "{free} {line}");
            }
            let kept = rows.iter().flat_map(|r| &r.more).take(free);
            for line in kept {
                assert!(shown.contains(line), "{free} {line}");
            }
        }
        // Not even the jobs fit: no second line takes a row from them.
        s.size.1 = (2 + first) as u16;
        assert!(
            !shown(&s)
                .iter()
                .any(|l| rows.iter().any(|r| r.more.contains(l)))
        );
    }

    #[test]
    fn a_failed_probe_leaves_the_balance_column_narrow() {
        let mut s = agents_fixture();
        s.size = (130, 40);
        let before = shown(&s);
        let mut usage = crate::agents::usage::Usage::default();
        usage.unavailable_since = Some("2026-12-17T11:00:00+00:00".into());
        usage.last_good = Some("100% used, 2d ago at 2026-12-15T02:33:51+00:00".into());
        s.readings = [("Grok".to_owned(), usage)].into();
        let after = shown(&s);
        let at = after.iter().position(|l| l.contains("Grok (xAI)")).unwrap();
        assert_eq!(after[..=at], before[..=at]);
        assert_eq!(after[at + 1], "       last good: 100% used, 2d ago");
        s.view.selected = Some(provider("Grok (xAI)"));
        s.view.detail = Some(vec![]);
        s.load_detail(Path::new("tests/fixtures/top"));
        let detail = render(&s).0;
        assert!(detail.contains("Balance unknown  Pace"), "{detail}");
        assert!(detail.contains("last good: 100% used, 2d ago"), "{detail}");
    }

    #[test]
    fn quota_by_agent_and_window_refreshes_from_ledger() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("aeon-live-quota-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = crate::store::ledger_db(&root);
        let mut s = process_fixture();
        s.quotas = crate::ledger::quota::read_at(&root, s.now);
        assert!(s.quotas.is_empty() && !path.exists());
        let db = rusqlite::Connection::open(&path).unwrap();
        assert!(crate::ledger::quota::read_at(&root, s.now).is_empty());
        db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
        db.execute_batch(
            "INSERT INTO quota VALUES
            ('Codex','primary','2026-12-17T11:59:55Z',12.5,'2026-12-17T14:00:00Z','log'),
            ('Codex','primary','2026-12-17T11:59:50Z',9,NULL,'log'),
            ('Codex','secondary','2026-12-09T12:00:00Z',42,NULL,'log'),
            ('Grok','weekly','2026-12-17T11:59:00Z',81,'2026-12-17T11:59:59Z','log');",
        )
        .unwrap();
        s.quotas = crate::ledger::quota::read_at(&root, s.now);
        let primary = "Quota primary 12.5%  reset 2026-12-17 14:00Z  age 5s";
        let secondary = "Quota secondary 42%  reset n/a  age 192h00m";
        // Its window ended a second ago: no longer the current figure.
        let weekly = "Quota weekly unknown  last 81% age 1m00s";
        s.reconcile();
        assert!(!render(&s).0.contains("Quota"));
        assert!(!send(&mut s, b"j\r"));
        for size in [(0, 0), (120, 40), (79, 23), (60, 16)] {
            s.size = size;
            let codex = render(&s).0;
            assert!(
                codex.contains(primary) && codex.contains(secondary),
                "{codex}"
            );
            assert_eq!(codex.matches("Quota ").count(), 2);
            assert!(!send(&mut s, b"jj"));
            let grok = render(&s).0;
            assert!(grok.contains(weekly) && !grok.contains("primary"));
            assert!(!send(&mut s, b"kk"));
        }
        s.resize((32, 4));
        let compact = render(&s).0;
        for reading in ["Context 23/100 23%", "Q 12.5% 42%", "Net 0 sockets"] {
            assert!(compact.contains(reading), "{compact}");
        }
        s.resize((32, 23));
        let detail = render(&s).0;
        assert!(
            shown(&s)
                .iter()
                .all(|l| l.replace(['[', ']'], "").len() < 32)
        );
        let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
        for reading in [primary, secondary] {
            assert!(detail.contains(&reading.replace("  ", " ")), "{detail}");
        }
        assert!(!detail.contains("weekly"));
        db.execute_batch(
            "INSERT INTO quota VALUES ('Codex','primary','2026-12-17T12:00:00Z',15,NULL,'log')",
        )
        .unwrap();
        s.quotas = crate::ledger::quota::read_at(&root, s.now);
        s.resize((80, 24));
        let detail = render(&s).0;
        assert!(
            detail.contains("Quota primary 15%  reset n/a  age 0s") && !detail.contains("12.5%")
        );
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn event_status_takes_the_sample_status_position() {
        let mut s = empty_snapshot();
        let plain = render(&s).0;
        s.events = Some("Events off (needs admin): scanning every 2s".into());
        let frame = render(&s).0;
        let lines: Vec<_> = frame.split("\r\n").collect();
        assert_eq!(lines[1], "Events off (needs admin): scanning every 2s");
        assert_eq!(lines[0], plain.split("\r\n").next().unwrap());
    }

    #[test]
    fn idle_clients_keep_their_row_without_a_process_sample() {
        let mut s = fed(
            &[(
                1,
                "GLM-OR",
                "aider",
                Some("z-ai/glm"),
                Some("none"),
                None,
                "2026-12-17T11:00:00Z",
            )],
            &[1],
        );
        s.agents = None;
        let frame = render(&s).0;
        assert!(frame.contains("Process sample unavailable"));
        assert_eq!(frame.matches("OpenRouter").count(), 1);
    }

    #[test]
    fn one_table_aligns_models_and_sums_only_linked_processes() {
        let at = "2026-12-17T11:59:00Z";
        let opus = Some("claude-opus-5-5");
        // Pid 19 runs T3; tree 9 has no live row, so it stays unlinked.
        let mut s = fed(
            &[
                (
                    7,
                    "Claude",
                    "claude",
                    opus,
                    Some("medium"),
                    Some("T1178"),
                    at,
                ),
                (8, "Claude", "claude", opus, Some("medium"), Some("T2"), at),
                (19, "Claude", "claude", opus, Some("low"), Some("T3"), at),
                (4, "New-OR", "aider", None, None, Some("T4"), at),
            ],
            &[],
        );
        let mut sample = crate::Snapshot::default();
        for (pid, mib, files) in [(7, 50, 19), (8, 100, 1000), (9, 32, 17)] {
            sample.processes.insert(
                pid,
                crate::ProcessSample {
                    start: 50,
                    entry: crate::recognize("claude", &[]),
                    resident_bytes: Some(mib << 20),
                    open_resources: Some(files),
                    ..Default::default()
                },
            );
        }
        let mut frame = crate::Reducer::default().reduce(sample);
        for (_, tree) in frame.trees.values_mut() {
            tree.host_share = Some(0.0005);
            tree.cpu_ticks = crate::Metric {
                value: Some(1),
                known: 1,
            };
        }
        s.agents = Some(frame);
        for size in [(0, 0), (60, 16), (79, 23), (80, 24), (100, 24), (120, 40)] {
            s.size = size;
            let frame = table(&s);
            let lines: Vec<_> = frame.lines().collect();
            let on_screen = shown(&s);
            let fields = |i: usize| lines[i].split_whitespace().collect::<Vec<_>>().join(" ");
            // Load and process count need a screen of 80 columns.
            let full = size.0 == 0 || size.0 >= 80;
            let more = |text: &str, rest: &str| match full {
                true => format!("{text} {rest}"),
                false => text.to_owned(),
            };
            assert_eq!(
                fields(1),
                more("AGENT PROVIDER BALANCE PACE CPU RSS FILES", "LOAD PROCS"),
                "{frame}"
            );
            assert_eq!(
                fields(2),
                more("Claude (Anthropic) unknown unknown 0.1% 182MiB 1036", "- 3"),
                "{frame}"
            );
            // Tree 9 has no live row: a job of the provider's all the same.
            assert_eq!(lines[3], "  -  Claude·model not reported");
            assert_eq!(lines[4], "  Claude·claude-opus-5-5·low");
            assert!(lines[5].starts_with("    T3  "));
            assert_eq!(
                fields(6),
                more("Claude·claude-opus-5-5·medium 0.1% 150MiB 1019", "- 2")
            );
            assert!(lines[6].starts_with("  Claude"));
            assert!(lines[7].starts_with("    T1178  "));
            assert!(lines[8].starts_with("    T2  "));
            assert_eq!(under(&frame, "OpenRouter").len(), 1, "{frame}");
            assert!(!frame.contains("·?"));
            for (i, value, column) in [
                (2, "unknown", "BALANCE"),
                (6, "0.1%", "CPU"),
                (6, "150MiB", "RSS"),
                (6, "1019", "FILES"),
                (2, "182MiB", "RSS"),
            ] {
                let end = |line: &str, text: &str| {
                    line.split_once(text).unwrap().0.chars().count() + text.len()
                };
                let (row, head) = (&on_screen[i], &on_screen[1]);
                assert_eq!(end(row, value), end(head, column), "{frame}");
            }
            for forbidden in [
                "-- Claude",
                " #7",
                "Handles",
                "FDs",
                "Net ",
                "Context ",
                "Quota ",
            ] {
                assert!(!frame.contains(forbidden), "{frame}");
            }
            assert!(under(&frame, "OpenRouter")[0].starts_with("T4 New-OR"));
        }
    }

    #[test]
    fn resize_reflows_scrolled_frame_and_preserves_input() {
        let mut s = process_fixture();
        s.reconcile();
        assert!(!send(&mut s, b"\x1b[B\x1b[BJJJJJJ"));
        assert!(!s.resize((80, 24)));
        assert!(!s.resize((0, 10)));
        assert_eq!(s.offset, 6);
        assert!(s.resize((79, 24)));
        assert!(table(&s).contains("> Grok (xAI)"));
        assert!(s.resize((32, 1)));
        let row = table(&s);
        assert!(
            row.starts_with("> Grok (xAI)") && !row.contains('\n'),
            "{row}"
        );
        assert!(s.resize((1, 1)));
        assert_eq!(render(&s).0, "");
        assert!(!send(&mut s, b"/co"));
        assert!(s.resize((u16::MAX, 24)));
        let frame = table(&s);
        assert!(frame.starts_with("Search /co_") && frame.contains("> Codex (OpenAI)"));
        assert!(!frame.contains("Grok"));
    }

    #[test]
    fn a_short_screen_follows_the_selection() {
        let mut s = process_fixture();
        s.reconcile();
        for (width, height) in [(60, 2), (60, 1), (100, 3)] {
            s.size = (width, height);
            for (i, pick) in s.picks().into_iter().enumerate() {
                assert!(!send(&mut s, if i == 0 { b"g" } else { b"j" }));
                assert_eq!(s.view.selected.as_ref(), Some(&pick));
                let (frame, offset) = render(&s);
                s.offset = offset;
                assert!(
                    table(&s).contains("> ") && frame.lines().count() <= usize::from(height),
                    "{height} {pick:?}: {frame}"
                );
            }
        }
    }

    #[test]
    fn tiny_frame_scrolls_to_compact_metrics() {
        let mut s = process_fixture();
        s.size = (16, 3);
        let mut seen = String::new();
        for offset in 0..100 {
            s.offset = offset;
            let (frame, actual) = render(&s);
            assert!(frame.lines().count() <= 3 && frame.lines().all(|l| l.chars().count() < 16));
            seen.push_str(&frame);
            if actual < offset {
                break;
            }
        }
        assert!(seen.contains("25.0%") && seen.contains("64MiB") && seen.contains("Grok"));
    }
}

#[cfg(test)]
mod registry_view_tests {
    use super::*;

    #[test]
    fn every_provider_shows_and_only_running_models_do() {
        let s = tests::fed(&[], &[]);
        let (frame, _) = render(&s);
        for provider in [
            "Claude (Anthropic)",
            "Codex (OpenAI)",
            "Gemini-AG (Google)",
            "Grok (xAI)",
            "OpenRouter",
        ] {
            assert!(frame.contains(provider), "{provider}: {frame}");
        }
        assert!(!frame.contains("last seen") && !frame.contains("Other"));
        let at = "2026-12-17T11:00:00Z";
        let (fast, slow) = (Some("medium"), Some("xhigh"));
        let model = Some("grok-4.6");
        let seen = [
            (1, "Grok", "grok", model, fast, Some("T1"), at),
            (2, "Grok", "grok", model, slow, Some("T2"), at),
        ];
        let frame = render(&tests::fed(&seen, &[])).0;
        assert!(frame.contains("Grok·grok-4.6·medium"), "{frame}");
        assert!(frame.contains("Grok·grok-4.6·xhigh"), "{frame}");
        // One run ends: its model's row goes, the other stays.
        let frame = render(&tests::fed(&seen, &[1])).0;
        assert!(
            !frame.contains("medium") && !frame.contains("T1"),
            "{frame}"
        );
        assert!(frame.contains("Grok·grok-4.6·xhigh"), "{frame}");
        assert!(!frame.contains("last seen"), "{frame}");
        // Both ended: the provider alone, and what the store kept is there.
        let s = tests::fed(&seen, &[1, 2]);
        let frame = render(&s).0;
        assert!(!frame.contains("grok-4.6"), "{frame}");
        assert!(frame.contains("  last seen 1h00m ago"), "{frame}");
        assert_eq!(s.recorded[0].pairs.len(), 2);
    }
}
