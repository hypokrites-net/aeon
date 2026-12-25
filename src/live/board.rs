// SPDX-License-Identifier: BSD-3-Clause
//! The view as panels, on a terminal that has room and signs for them: fills
//! [`panels`] from the readings, and says what the keys and clicks of the
//! panels do. All that a row allows is the same as in the plain table.
use super::{
    Snapshot, Time, bar,
    errand::Errand,
    jobs::{self, Now, Pick},
    keys::{self, Act, Sort},
    panels::{self, Depth, Divider, Hit, Meant, MenuItem, Meter, Panel, Rect, Screen, Sizes, keep},
    runs::Run,
    windows::Over,
};
use crate::{machine, sessions::words::Words, words};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

mod data;
mod events;
mod inspect;
mod ledger;
pub(super) use ledger::{host_name, writer_name};

/// Events listed at most, and those only this view saw.
const EVENTS: usize = 200;
const SEEN: usize = 100;
/// What ran for less, in seconds, is no task or chat.
const BRIEF: i64 = 60;
/// The graph of the network is never finer than this, in bytes a second.
const TRAFFIC: f64 = 1e5;

const SORTS: [&[&str]; 5] = [
    &["fixed", "busiest"],
    &["usual", "name", "left", "pace"],
    &["cpu", "memory", "time", "usual"],
    &["time", "outcome", "agent", "task"],
    &["last", "records", "rate", "size", "name"],
];

/// The sorts of the agents, which are the table's.
const AGENTS: [Sort; 4] = [Sort::Cpu, Sort::Memory, Sort::Time, Sort::Usual];

/// A job that ended while the view ran, and that no record tells of.
pub(super) struct Gone {
    pub job: Run,
    pub at: Time,
    log: Option<PathBuf>,
}

/// What the mouse holds while its button is down.
enum Held {
    /// A border, how far from it the mouse took it, and the sizes before.
    Edge(Divider, usize, Sizes),
    Scroll(Option<Panel>, Rect, usize),
}

/// What only the panels need. It stays over new readings.
pub(super) struct Board {
    pub shown: [bool; 5],
    pub sizes: Sizes,
    held: Option<Held>,
    pub theme: usize,
    /// The list of colours is open; the one from before it.
    picking: Option<usize>,
    depth: Depth,
    pub panel: Panel,
    /// The sort of the panels but the agents', which is the table's.
    sorts: [usize; 5],
    reverse: [bool; 5],
    /// The rows the user was on in the agents' and in the other lists.
    left: Option<Pick>,
    event: Option<Pick>,
    writer: Option<Pick>,
    /// Hosts whose agents are hidden.
    folded: BTreeSet<String>,
    meters: [Meter; 4],
    tasks: BTreeMap<u32, panels::History>,
    machine: Arc<machine::Reading>,
    gone: VecDeque<Gone>,
    /// The open row's last words; forgotten when it closes.
    words: Option<(PathBuf, Option<Words>)>,
    asked: Option<PathBuf>,
}

impl Board {
    /// The theme whose colours the terminal should have as its own.
    pub fn base(&self) -> Option<usize> {
        (self.depth == Depth::True).then_some(self.theme % panels::THEMES.len())
    }

    pub fn new(depth: Depth) -> Self {
        Self {
            shown: [true; 5],
            sizes: Sizes::new(),
            held: None,
            theme: 0,
            picking: None,
            depth,
            panel: Panel::default(),
            sorts: [0; 5],
            reverse: [false; 5],
            left: None,
            event: None,
            writer: None,
            folded: BTreeSet::new(),
            meters: Default::default(),
            tasks: BTreeMap::new(),
            machine: Default::default(),
            gone: VecDeque::new(),
            words: None,
            asked: None,
        }
    }

    /// The sizes to remember: not each one on the way of a border.
    pub fn settled(&self) -> &Sizes {
        match &self.held {
            Some(Held::Edge(_, _, before)) => before,
            _ => &self.sizes,
        }
    }

    pub fn reversed(&self) -> bool {
        self.reverse[Panel::Agents as usize]
    }

    /// The list of colours closes with the one that shows.
    pub fn keep_theme(&mut self) {
        self.picking = None;
    }

    /// The list of colours is open.
    pub fn picks(&self) -> bool {
        self.picking.is_some()
    }

    /// What was meant with that list: each is shown at once.
    pub fn pick(&mut self, meant: Meant) {
        match meant {
            Meant::On(i) => self.theme = i,
            Meant::Take | Meant::Beside => self.picking = None,
            Meant::Back => self.theme = self.picking.take().unwrap_or(self.theme),
            _ => {}
        }
    }

    /// The words of a log that was asked for.
    pub fn heard(&mut self, log: PathBuf, words: Option<Words>) {
        if self.asked.as_ref() == Some(&log) {
            self.asked = None;
            self.words = Some((log, words));
        }
    }
}

pub(super) fn since(now: Time, then: Time) -> Duration {
    (now - then).to_std().unwrap_or_default()
}

fn word(share: f64, words: &[(f64, &'static str)]) -> &'static str {
    let found = words.iter().find(|(from, _)| share >= *from);
    found.map_or("", |(_, word)| word)
}

const USE: [(f64, &str); 4] = [(0.95, "full"), (0.8, "high"), (0.5, "busy"), (0., "calm")];
const ROOM: [(f64, &str); 3] = [(0.9, "short"), (0.75, "high"), (0., "enough")];

impl Snapshot {
    /// The panels, where the screen has room for them.
    pub(super) fn board(&self) -> Option<&Board> {
        let (w, h) = panels::LEAST;
        let fits = usize::from(self.size.0) >= w && usize::from(self.size.1) >= h;
        self.view.board.as_ref().filter(|_| fits)
    }

    pub(super) fn on_events(&self) -> bool {
        self.board().is_some_and(|b| b.panel == Panel::Events)
    }

    /// The rows the arrows go through in the panels.
    pub(super) fn board_picks(&self) -> Option<Vec<Pick>> {
        let board = self.board()?;
        let now = Now::of(self);
        let rows = || jobs::table(self, &now).1;
        Some(match board.panel {
            Panel::Events => self.happened(board).into_iter().map(|h| h.pick).collect(),
            Panel::Ledger => self
                .writers(board)
                .into_iter()
                .map(|(pick, _)| pick)
                .collect(),
            Panel::Providers => {
                let names = self
                    .balances(board, &now, &rows())
                    .into_iter()
                    .map(|(name, _)| name);
                names.map(Pick::Provider).collect()
            }
            Panel::Agents | Panel::Computer => {
                let picks = rows().into_iter().map(|r| r.pick);
                picks.filter(listed).collect()
            }
        })
    }

    /// Which key does what in the panels; false: it is no key of theirs.
    pub(super) fn board_key(&mut self, code: u8, act: Option<Act>, logs: &Path) -> bool {
        let Some(at) = self.board().map(|b| b.panel) else {
            return false;
        };
        let inspects = self.view.detail.is_some();
        if self.pick_theme(code, logs) {
            return true;
        }
        match (code, act) {
            (b'1'..=b'5', _) => {
                let i = usize::from(code - b'1');
                if let Some(board) = &mut self.view.board {
                    board.shown[i] ^= true;
                    if !board.shown[i] && at == Panel::ALL[i] {
                        self.go(Panel::Agents);
                    }
                }
            }
            (b'0', _) => {
                if let Some(board) = &mut self.view.board {
                    board.sizes.clear();
                }
            }
            (b'm', _) => {
                if let Some(board) = &mut self.view.board {
                    board.picking = Some(board.theme);
                }
            }
            (b'c' | b'o' | b'a' | b'e' | b'd', _) => {
                let to = Panel::ALL
                    .into_iter()
                    .find(|p| p.title().2 == char::from(code));
                self.go(to.unwrap_or_default());
            }
            (b'\t', _) => self.go(match at {
                Panel::Events if self.board().is_some_and(|b| b.shown[4]) => Panel::Ledger,
                Panel::Events | Panel::Ledger => Panel::Agents,
                _ => Panel::Events,
            }),
            (b'r', _) => {
                if let Some(board) = &mut self.view.board {
                    board.reverse[at as usize] ^= true;
                }
            }
            (_, Some(Act::Left)) => self.sort_by(at, false),
            (_, Some(Act::Right | Act::Sort)) => self.sort_by(at, true),
            (_, Some(Act::Fold)) if at == Panel::Ledger => {
                let host = match &self.view.selected {
                    Some(Pick::Host(id) | Pick::Writer(id, _)) => id.clone(),
                    _ => return true,
                };
                self.view.selected = Some(Pick::Host(host.clone()));
                if let Some(board) = &mut self.view.board
                    && !board.folded.remove(&host)
                {
                    board.folded.insert(host);
                }
            }
            // Nothing there folds.
            (_, Some(Act::Fold)) if at != Panel::Agents => {}
            (_, Some(Act::PageDown | Act::PageUp)) if inspects => {
                let page = usize::from(self.size.1) / 3;
                self.offset = match act {
                    Some(Act::PageDown) => self.offset + page,
                    _ => self.offset.saturating_sub(page),
                };
            }
            (_, Some(Act::LineDown | Act::LineUp)) if !inspects => {}
            _ => return false,
        }
        self.reconcile();
        if self.view.detail.is_some() {
            self.load_detail(logs);
        }
        true
    }

    /// The keys of the open list of colours.
    fn pick_theme(&mut self, code: u8, logs: &Path) -> bool {
        let Some((Over::Colours, window)) = self.over() else {
            return false;
        };
        let meant = match code {
            b'm' => window.key(keys::DOWN, 0),
            code => window.key(code, 0),
        };
        if meant == Meant::Nothing {
            // Any other key keeps them and does what it does.
            self.over_meant(Over::Colours, Meant::Take, logs);
            return false;
        }
        self.over_meant(Over::Colours, meant, logs);
        true
    }

    /// The arrows go through this panel from now on; hidden, it shows again.
    fn go(&mut self, to: Panel) {
        let selected = self.view.selected.clone();
        let Some(board) = &mut self.view.board else {
            return;
        };
        board.shown[to as usize] = true;
        if board.panel == to {
            return;
        }
        match board.panel {
            Panel::Events => board.event = selected,
            Panel::Ledger => board.writer = selected,
            _ => board.left = selected,
        }
        board.panel = to;
        let next = match to {
            Panel::Events => board.event.take(),
            Panel::Ledger => board.writer.take(),
            _ => board.left.take(),
        };
        // From a task to its provider, else to where the user was before.
        let provider = |p: &Pick| Pick::Provider(p.provider().to_owned());
        self.view.selected = match to {
            Panel::Providers => next.as_ref().map(provider),
            _ => next,
        };
        self.view.confirm = None;
        self.close_menu();
        let open = self.view.detail.take().is_some();
        self.offset = 0;
        self.reconcile();
        if open && self.view.selected.is_some() {
            self.view.detail = Some(Vec::new());
        }
    }

    fn sort_by(&mut self, panel: Panel, next: bool) {
        let i = panel as usize;
        let count = SORTS[i].len();
        let step = |at: usize| (at + if next { 1 } else { count - 1 }) % count;
        if panel == Panel::Agents {
            self.view.sort = AGENTS[step(self.agents_sort())];
        } else if let Some(board) = &mut self.view.board {
            board.sorts[i] = step(board.sorts[i]);
        }
    }

    fn agents_sort(&self) -> usize {
        let at = AGENTS.iter().position(|s| *s == self.view.sort);
        at.unwrap_or(0)
    }

    fn sort_name(&self, board: &Board, panel: Panel) -> String {
        let i = panel as usize;
        let at = match panel {
            Panel::Agents => self.agents_sort(),
            _ => board.sorts[i],
        };
        let sign = if board.reverse[i] { " reversed" } else { "" };
        format!("{}{sign}", SORTS[i][at])
    }

    /// Whether the click ends the view; None: the panels are not on.
    pub(super) fn board_click(&mut self, x: u16, y: u16, logs: &Path) -> Option<bool> {
        let hit = self.board_screen()?.at(x, y);
        if let Some(board) = &mut self.view.board {
            board.held = None;
        }
        if self.over_click(hit, logs) {
            return Some(false);
        }
        if self.view.help.is_none()
            && self.view.window.is_some()
            && !matches!(
                hit,
                Some(Hit::Count(_) | Hit::Menu(_) | Hit::Less | Hit::More)
            )
        {
            self.view.said = None;
            if let Some(Hit::Scroll(None, track, hidden)) = hit
                && let Some(board) = &mut self.view.board
            {
                board.held = Some(Held::Scroll(None, track, hidden));
            }
            self.window_click(hit, y);
            return Some(false);
        }
        let Some(hit) = hit else {
            return Some(false);
        };
        let choose = |s: &mut Self, panel: Panel, i: usize| {
            s.go(panel);
            let picks = s.picks();
            if let Some(pick) = picks.get(i).cloned() {
                s.view.said = None;
                s.view.selected = Some(pick);
                s.offset = 0;
                // With a menu open the click chooses the row it is for.
                if s.view.menu.is_none() {
                    s.view.detail = Some(Vec::new());
                    s.load_detail(logs);
                }
            }
        };
        let code = match hit {
            Hit::Provider(i) => {
                choose(self, Panel::Providers, i);
                None
            }
            Hit::Row(i) => {
                choose(self, Panel::Agents, i);
                None
            }
            Hit::Event(i) => {
                choose(self, Panel::Events, i);
                None
            }
            Hit::Writer(i) => {
                choose(self, Panel::Ledger, i);
                None
            }
            Hit::Panel(panel) => {
                self.go(panel);
                None
            }
            Hit::Sort(panel, next) => {
                self.sort_by(panel, next);
                self.reconcile();
                None
            }
            Hit::Edge(d) => {
                let at = usize::from(if d.sideways { x } else { y });
                if let Some(board) = &mut self.view.board {
                    let before = board.sizes.clone();
                    board.held = Some(Held::Edge(d, d.now.saturating_sub(at - 1), before));
                }
                None
            }
            Hit::Scroll(panel, track, hidden) => {
                if let Some(board) = &mut self.view.board {
                    board.held = Some(Held::Scroll(panel, track, hidden));
                }
                self.slide((panel, track, hidden), y, logs);
                None
            }
            Hit::Inspector | Hit::Run(_) | Hit::Span(_) | Hit::Choice(_) | Hit::Window => None,
            Hit::Count(i) => {
                let (what, _) = *self.counts().get(i)?;
                keys::code(Act::Runs(what))
            }
            Hit::Theme => Some(b'm'),
            Hit::Less => keys::code(Act::Shorter),
            Hit::More => keys::code(Act::Longer),
            Hit::Menu(i) => keys::code(self.items().get(i)?.0),
            Hit::Second(i) => {
                let act = self.second().1.get(i)?.0;
                if let Act::Level(level) = act {
                    self.view.said = None;
                    self.set_level(level);
                    return Some(false);
                }
                bar::second_code(act)
            }
        };
        Some(code.is_some_and(|code| self.handle(code, logs)))
    }

    /// The mouse is here now, with its button down.
    pub(super) fn drag(&mut self, (x, y): (u16, u16), logs: &Path) {
        let Some(board) = &mut self.view.board else {
            return;
        };
        match &board.held {
            Some(Held::Edge(d, off, _)) => {
                let at = usize::from(if d.sideways { x } else { y });
                let to = d.moved((at + off).saturating_sub(1));
                board.sizes.insert(d.edge, to);
            }
            &Some(Held::Scroll(panel, track, hidden)) => {
                self.slide((panel, track, hidden), y, logs);
            }
            None => {}
        }
    }

    pub(super) fn release(&mut self) {
        if let Some(board) = &mut self.view.board {
            board.held = None;
        }
    }

    /// The scroll bar goes to row `y`: the list with it, by its selected row.
    fn slide(&mut self, (panel, track, hidden): (Option<Panel>, Rect, usize), y: u16, logs: &Path) {
        let first = panels::first(track, hidden, y);
        if self.view.window.is_some() {
            return self.window_slide(first);
        }
        let Some(panel) = panel else {
            self.offset = first;
            return;
        };
        self.go(panel);
        let picks = self.picks();
        let shown = picks.len().saturating_sub(hidden);
        // The selected row is the last one that shows, but at the top.
        let row = match first {
            0 => 0,
            n => (n + shown).saturating_sub(1),
        };
        if let Some(pick) = picks.get(row.min(picks.len().saturating_sub(1))) {
            self.view.selected = Some(pick.clone());
            self.view.said = None;
        }
        if self.view.detail.is_some() {
            self.load_detail(logs);
        }
    }

    /// The wheel moves what is under the mouse. Whether that ends the view.
    pub(super) fn wheel(&mut self, code: u8, (x, y): (u16, u16), logs: &Path) -> bool {
        let v = &self.view;
        if v.window.as_ref().is_some_and(|w| w.open) && v.help.is_none() && v.form.is_none() {
            return (0..3).any(|_| self.handle(code, logs));
        }
        let asks = v.pause.is_some()
            || v.confirm.is_some()
            || v.window.is_some()
            || v.editing
            || self.over().is_some();
        let screen = self.board_screen().filter(|_| !asks);
        let Some(screen) = screen else {
            return self.handle(code, logs);
        };
        match screen.at(x, y) {
            Some(Hit::Inspector | Hit::Scroll(None, ..)) => {
                let line = if code == keys::UP { b'K' } else { b'J' };
                (0..3).any(|_| self.handle(line, logs))
            }
            Some(hit) => match hit.panel() {
                None | Some(Panel::Computer) => false,
                Some(panel) => {
                    self.go(panel);
                    self.handle(code, logs)
                }
            },
            None => false,
        }
    }

    /// The new figures of the graphs.
    pub(super) fn sample(&mut self, machine: Arc<machine::Reading>) {
        let Some(mut board) = self.view.board.take() else {
            return;
        };
        let beat = self.view.beat.as_ref();
        let trees = || self.agents.iter().flat_map(|f| f.trees.iter());
        let load = machine.load.as_ref();
        let of = |n: Option<f64>, d: Option<f64>| Some(n? / d.filter(|d| *d > 0.)?);

        let all = beat.and_then(|b| b.cpu);
        let own: f64 = trees().filter_map(|(_, (_, t))| t.host_share).sum();
        let cores = load.map(|l| format!("{} cores", l.cores));
        let names = ["Processor", "CPU", "CPU"];
        board.meters[0].share(names, all, self.agents.as_ref().map(|_| own), &USE, cores);

        let all = beat.and_then(|b| b.memory);
        let total = load.and_then(|l| l.memory.total).map(|n| n as f64);
        let own: f64 = trees()
            .filter_map(|(_, (_, t))| t.resident_bytes.value)
            .map(|n| n as f64)
            .sum();
        let note = total
            .zip(all)
            .map(|(t, s)| format!("{:.1} of {:.0} GB", s * t / 1e9, t / 1e9));
        let names = ["Memory", "Memory", "Mem"];
        board.meters[1].share(
            names,
            all,
            of(self.agents.as_ref().map(|_| own), total),
            &ROOM,
            note,
        );

        let disks = load.map(|l| &l.disks[..]).unwrap_or_default();
        let busiest = disks.iter().filter_map(|d| d.busy).reduce(f64::max);
        let moved = |u: &machine::Use| u.disk().or(u.read).or(u.written);
        let own = load.and_then(|l| moved(&l.agents));
        let rest = load.and_then(|l| moved(&l.others));
        let both = own.map(|own| own + rest.unwrap_or(0.));
        // Of the time it is busy, their part of what programs read and write.
        let part = match both {
            Some(0.) => busiest.map(|_| 0.),
            _ => of(own, both).zip(busiest).map(|(p, b)| p * b),
        };
        let sum: f64 = disks
            .iter()
            .flat_map(|d| [d.read, d.written])
            .flatten()
            .sum();
        let names = ["Disks", "Disks", "Disk"];
        let note = (!disks.is_empty()).then(|| words::rate(sum));
        board.meters[2].share(names, busiest, part, &USE, note);
        // Programs' bytes are counted before the disk's cache: a near figure.
        for half in &mut board.meters[2].halves {
            if !half.figure.is_empty() {
                half.figure.insert(0, '≈');
            }
        }

        let adapters = load.map(|l| &l.adapters[..]).unwrap_or_default();
        let known = |f: fn(&machine::Adapter) -> Option<f64>| {
            adapters
                .iter()
                .filter(|a| a.up)
                .filter_map(f)
                .reduce(|a, b| a + b)
        };
        let speed = known(|a| a.speed).map(|bits| bits / 8.);
        let (received, sent) = (known(|a| a.received), known(|a| a.sent));
        board.meters[3].traffic([received, sent], speed);

        for (id, (_, tree)) in trees() {
            if let Some(share) = tree.host_share {
                keep(board.tasks.entry(id.pid).or_default(), share);
            }
        }
        let lives = |pid: &u32| trees().any(|(id, _)| id.pid == *pid);
        board.tasks.retain(|pid, _| lives(pid));
        board.machine = machine;
        self.view.board = Some(board);
    }

    /// What the new look no longer has, and what it has again.
    pub(super) fn part(&mut self, old: Vec<(Run, Option<PathBuf>)>) {
        let now = self.now;
        let jobs = jobs::all(self);
        let lives = |a: &Run| {
            jobs.iter()
                .any(|j| j.id == a.id && j.provider == a.provider)
        };
        let gone: Vec<_> = old.into_iter().filter(|(job, _)| !lives(job)).collect();
        // Aeon and others ask a CLI something now and then: no event.
        let brief = |j: &Run| j.task.is_none() && j.elapsed.is_none_or(|s| s < BRIEF);
        let gone = gone.into_iter().filter(|(job, _)| !brief(job));
        // A run with a record has an event of its own.
        let gone = gone.filter(|(job, _)| {
            let task = job.task.as_deref();
            let runs = &self.strikes.feedback.runs;
            let same = |(id, r): (&String, &Value)| {
                r["task"].as_str() == task
                    && self.provider_of(r["agent"].as_str().unwrap_or_default()) == job.provider
                    && self
                        .strikes
                        .feedback
                        .ended(id)
                        .is_none_or(|t| (now - t).num_minutes() < 5)
            };
            task.is_none() || !runs.iter().any(same)
        });
        let gone: Vec<_> = gone.map(|(job, log)| Gone { job, at: now, log }).collect();
        let Some(board) = &mut self.view.board else {
            return;
        };
        board.gone.retain(|g| !lives(&g.job));
        for g in gone {
            board.gone.push_front(g);
        }
        board.gone.truncate(SEEN);
    }

    /// The jobs now, each with its session's log.
    pub(super) fn jobs_now(&self) -> Vec<(Run, Option<PathBuf>)> {
        let jobs = jobs::all(self).into_iter();
        jobs.map(|j| (self.log_of(&j), j))
            .map(|(log, j)| (j, log))
            .collect()
    }

    fn log_of(&self, job: &Run) -> Option<PathBuf> {
        let pid = job.pid()?;
        let s = &self.sessions;
        let claude = s.claude.iter().find(|l| l.pid == pid);
        if let Some((_, id)) = job.id.split_once('/') {
            let agents = claude.into_iter().flat_map(|l| &l.agents);
            let agent = agents.into_iter().find(|a| a.id == id);
            let codex = || s.codex.iter().find(|(p, h)| *p == pid && h.id == id);
            return match agent {
                Some(agent) => agent.log.clone(),
                None => codex()?.1.log.clone(),
            };
        }
        let cli = || s.cli.iter().find(|(p, _)| *p == pid);
        match claude {
            Some(live) => live.log.clone(),
            None => cli()?.1.log.clone(),
        }
    }

    /// Ask for the last words of the open row; forget those of a closed one.
    pub(super) fn ask_words(&mut self) {
        let log = match (&self.view.detail, &self.view.selected) {
            (Some(_), Some(pick)) => self.open_log(pick),
            _ => None,
        };
        let Some(board) = &mut self.view.board else {
            return;
        };
        if board
            .words
            .as_ref()
            .is_some_and(|(of, _)| Some(of) != log.as_ref())
        {
            board.words = None;
        }
        if let Some(log) = log {
            if board.asked.as_ref() != Some(&log) {
                board.asked = Some(log.clone());
                self.view.wants.push(Errand::Words(log));
            }
        } else {
            board.asked = None;
        }
    }

    fn open_log(&self, pick: &Pick) -> Option<PathBuf> {
        let Pick::Job(provider, id) = pick else {
            return None;
        };
        if let Some(board) = self.board().filter(|b| b.panel == Panel::Events) {
            let mut gone = board.gone.iter();
            return gone.find(|g| g.job.id == *id)?.log.clone();
        }
        let jobs = jobs::all(self);
        let job = jobs
            .iter()
            .find(|j| j.id == *id && j.provider == *provider)?;
        self.log_of(job)
    }

    /// The items of the menu, and the act of each.
    fn items(&self) -> Vec<(Act, MenuItem)> {
        let one = |k: &keys::Key| {
            let word = keys::label(self, k.act)?.to_lowercase();
            let usable = k.act != Act::Actions || self.view.actions;
            let item = MenuItem {
                key: k.bar,
                word,
                usable,
                chosen: false,
            };
            Some((k.act, item))
        };
        let mut all: Vec<_> = keys::KEYS.iter().filter_map(one).collect();
        // What Enter does stands beside the delay, before Quit.
        let window = self.view.window.as_ref();
        let details = self.view.detail.is_some() || window.is_some_and(|w| w.open);
        all.retain(|(act, _)| *act != Act::Back || !details);
        let quit = all.iter().position(|(act, _)| *act == Act::Quit);
        let quit = quit.map(|i| all.remove(i));
        let v = &self.view;
        let over = v.help.is_some() || v.settings.is_some();
        let plain = v.confirm.is_none() && !v.editing && !over;
        if plain && (window.is_some() || self.view.selected.is_some()) {
            let (act, key, word) = match (window, details) {
                (Some(w), _) if w.open => (Act::Back, "Esc", "back"),
                (Some(_), _) => (Act::Details, "Enter", "details"),
                (None, true) => (Act::Back, "Esc", "close"),
                (None, false) => (Act::Details, "Enter", "inspect"),
            };
            let item = MenuItem {
                key,
                word: word.into(),
                usable: true,
                chosen: false,
            };
            all.push((act, item));
        } else {
            // Always as many at the right end.
            all.push((Act::Details, MenuItem::default()));
        }
        all.extend(quit);
        all
    }

    /// The open second line: what it is for, and its items.
    fn second(&self) -> (String, Vec<(Act, MenuItem)>) {
        let Some(menu) = &self.view.menu else {
            return Default::default();
        };
        let (words, chosen) = match self.levels() {
            Some(levels) => levels,
            None => (self.actions(), menu.chosen()),
        };
        let item = |(act, word): (Act, String)| {
            let item = MenuItem {
                key: bar::menu_key(act),
                word: word.to_lowercase(),
                usable: self.usable(act).is_ok(),
                chosen: act == chosen,
            };
            (act, item)
        };
        (self.subject(), words.into_iter().map(item).collect())
    }

    /// The whole screen as panels; None: the plain table shows.
    pub(super) fn board_screen(&self) -> Option<Screen> {
        let board = self.board()?;
        let data = self.board_data(board);
        let size = (usize::from(self.size.0), usize::from(self.size.1));
        Some(panels::render(&data, size, board.depth))
    }
}

/// The table's rows that the panel of the agents has, too: the model stands
/// in each task's own row, and what ended is an event.
fn listed(pick: &Pick) -> bool {
    !matches!(pick, Pick::Model(..) | Pick::Record(..))
}

impl Meter {
    /// A resource used by the agents and by all else.
    fn share(
        &mut self,
        names: [&'static str; 3],
        all: Option<f64>,
        own: Option<f64>,
        words: &[(f64, &'static str)],
        note: Option<String>,
    ) {
        self.names = names;
        self.full = 1.;
        self.share = all;
        self.figure = all.map_or("-".into(), words::percent);
        self.word = all.map_or("", |all| word(all, words));
        self.notes = note.into_iter().collect();
        let own = all.zip(own).map(|(all, own)| own.clamp(0., all));
        let parts = [own, all.map(|all| all - own.unwrap_or(0.))];
        for (half, part) in self.halves.iter_mut().zip(parts) {
            half.figure = part
                .filter(|_| own.is_some())
                .map(words::percent)
                .unwrap_or_default();
            if let Some(part) = part {
                keep(&mut half.history, part);
            }
        }
    }

    /// Bytes a second, received and sent, of so many at most.
    fn traffic(&mut self, both: [Option<f64>; 2], speed: Option<f64>) {
        self.names = ["Network", "Network", "Net"];
        self.traffic = true;
        let sum = match both {
            [None, None] => None,
            [a, b] => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
        };
        self.share = sum
            .zip(speed)
            .filter(|(_, s)| *s > 0.)
            .map(|(n, s)| (n / s).min(1.));
        self.figure = sum.map_or("-".into(), words::rate);
        self.word = "";
        for (half, part) in self.halves.iter_mut().zip(both) {
            half.figure = part
                .map(|n| words::rate(n).replace("/s", ""))
                .unwrap_or_default();
            if let Some(part) = part {
                keep(&mut half.history, part);
            }
        }
        // The largest that shows reaches the end.
        let all = self.halves.iter().flat_map(|h| &h.history);
        self.full = all.copied().fold(TRAFFIC, f64::max);
    }
}

/// Why `--look` shows the classic view on this terminal.
pub(super) fn missing(able: bool, (w, h): (u16, u16)) -> Option<&'static str> {
    if !able {
        return Some("This terminal can't show the panels: this is the classic view");
    }
    let small = usize::from(w) < panels::LEAST.0 || usize::from(h) < panels::LEAST.1;
    small.then_some("The panels need 80 columns and 22 rows: this is the classic view")
}

/// Whether the terminal has the signs for the panels, and its colours.
pub(super) fn depth(var: impl Fn(&str) -> Option<String>, signs: bool) -> Option<Depth> {
    let term = var("TERM").unwrap_or_default();
    let able = (signs || cfg!(windows)) && !matches!(term.as_str(), "linux" | "dumb");
    able.then(|| Depth::of(var, cfg!(windows)))
}

#[cfg(test)]
#[path = "board_tests.rs"]
pub(super) mod tests;
