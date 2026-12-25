// SPDX-License-Identifier: BSD-3-Clause
//! The view as panels: the computer, the providers, the agents with their
//! tasks, and the events. It draws [`Data`], plain figures that `board` has
//! filled, and knows no store, no process and no clock; of the keys only its
//! windows know something.
mod canvas;
mod draw;
mod inspector;
mod layout;
mod runs;
pub(super) mod table;
mod theme;
mod themes;
mod window;

pub(super) use canvas::{Rect, cells as columns};
pub(super) use draw::pace;
pub(super) use layout::{Divider, Edge, LEAST, Sizes, roomy};
pub(super) use runs::{Ran, Runs, UNRECORDED, alone as runs_alone, first, fit_runs};
use std::{collections::VecDeque, time::Duration};
pub(super) use theme::{Depth, Ink, own_colours};
pub(super) use themes::THEMES;
pub(crate) use window::{Meant, Typed, Window};

/// Samples a graph can show at most.
pub(super) const KEPT: usize = 600;

/// The figures of a graph, oldest first, each from 0 to 1.
pub(super) type History = VecDeque<f64>;

/// One more sample; the oldest leaves when there are enough.
pub(super) fn keep(history: &mut History, sample: f64) {
    if history.len() >= KEPT {
        history.pop_front();
    }
    history.push_back(sample);
}

/// The panels in the order of their number keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Panel {
    Computer,
    Providers,
    #[default]
    Agents,
    Events,
    Ledger,
}

impl Panel {
    pub const ALL: [Self; 5] = [
        Self::Computer,
        Self::Providers,
        Self::Agents,
        Self::Events,
        Self::Ledger,
    ];

    /// Its number, its name, and the letter of it that selects it.
    pub fn title(self) -> (&'static str, &'static str, char) {
        match self {
            Self::Computer => ("¹", "computer", 'c'),
            Self::Providers => ("²", "providers", 'o'),
            Self::Agents => ("³", "agents and tasks", 'a'),
            Self::Events => ("⁴", "events", 'e'),
            Self::Ledger => ("⁵", "ledger", 'd'),
        }
    }
}

#[derive(Default)]
pub(super) struct Data {
    /// Date and time as the first line shows them, the longest first.
    pub clocks: Vec<String>,
    /// The counts of that day; the last ones leave first.
    pub counts: Vec<Count>,
    /// What needs a look, in the first line.
    pub alert: String,
    /// Admin mode is on: the first line says so.
    pub admin: bool,
    pub computer: Computer,
    pub providers: Vec<Provider>,
    /// The selected provider.
    pub provider: Option<usize>,
    pub rows: Vec<Row>,
    /// The selected row, and what stands there where there is none.
    pub row: Option<usize>,
    pub none: &'static str,
    /// The newest first.
    pub events: Vec<Event>,
    pub event: Option<usize>,
    /// Who writes to the ledger: its hosts, and the agents of each.
    pub writers: Vec<Writer>,
    pub writer: Option<usize>,
    /// The ledger as a whole, the longest first.
    pub ledger: Vec<String>,
    /// By what each panel is sorted now.
    pub sorts: [String; 5],
    /// The menu of the last line; from the one at `aside` on they stand at
    /// the right end.
    pub menu: Vec<MenuItem>,
    pub aside: usize,
    /// There is little room: they stand closer together.
    pub tight: bool,
    /// What stands there in its place while a window has every key.
    pub foot: String,
    /// The menu above it.
    pub second: Option<Second>,
    /// Questions and answers above the menu, until the next key.
    pub said: Vec<String>,
    /// They are no answer to the open menu: it stays, too.
    pub beside: bool,
    pub inspected: Option<Inspected>,
    /// How many of its lines are above the window.
    pub offset: usize,
    /// A window over all panels.
    pub window: Option<Window>,
    /// The runs of a count, over all panels and under that window.
    pub runs: Option<Runs>,
    pub shown: [bool; 5],
    pub sizes: Sizes,
    /// Where the arrows go.
    pub panel: Panel,
    pub theme: usize,
}

/// A count in the first line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Count {
    pub text: String,
    /// The letter of it that is its key.
    pub letter: char,
}

/// A key and what it does now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MenuItem {
    pub key: &'static str,
    pub word: String,
    /// False: it can't be used now, and stands in grey.
    pub usable: bool,
    pub chosen: bool,
}

/// The open menu above the last line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Second {
    /// What its items are, before them.
    pub title: &'static str,
    pub items: Vec<MenuItem>,
    pub tight: bool,
    /// What they are for, behind them.
    pub subject: String,
}

#[derive(Clone, Default)]
pub(super) struct Computer {
    pub grade: Grade,
    pub meters: Vec<Meter>,
    /// The time from one sample to the next.
    pub step: Duration,
}

/// How suitable the computer is for the work done on it.
#[derive(Clone, Default)]
pub(super) struct Grade {
    pub letter: String,
    /// The weakest resource and its share, such as "memory is short 14% of
    /// working time".
    pub reason: String,
    /// The share of working time in which something was short; None: no
    /// grade yet.
    pub short: Option<f64>,
}

/// One resource now and before. Its graph has two halves: the one above the
/// middle grows upwards, the other one downwards.
#[derive(Clone, Default)]
pub(super) struct Meter {
    /// Its name, and shorter ones.
    pub names: [&'static str; 3],
    /// From 0 to 1, for the colour; None: it can't be read.
    pub share: Option<f64>,
    /// The share as it is read out, or another figure that says more.
    pub figure: String,
    /// The same in a word, so that the colour is not needed.
    pub word: &'static str,
    /// What else is worth saying, the longest first.
    pub notes: Vec<String>,
    pub halves: [Half; 2],
    /// The sample that reaches the end of a half.
    pub full: f64,
    /// Received and sent, not the agents and all else.
    pub traffic: bool,
}

#[derive(Clone, Default)]
pub(super) struct Half {
    /// Empty: it can't be told.
    pub figure: String,
    pub history: History,
}

#[derive(Default)]
pub(super) struct Provider {
    pub name: String,
    /// What is left of the plan, or of the money last paid in, from 0 to 1.
    pub left: Option<f64>,
    /// The balance in dollars, when that is no share.
    pub money: Option<String>,
    /// What would be left now at an even pace until the reset.
    pub even: Option<f64>,
}

/// A row of the agents' table.
#[derive(Default)]
pub(super) struct Row {
    /// 0 for a provider, 1 for what stands under it, 2 for its agents.
    pub depth: usize,
    /// None of its own depth follows below the same row.
    pub last: bool,
    pub kind: RowKind,
    /// A provider whose rows are hidden.
    pub folded: bool,
    pub name: String,
    pub title: String,
    /// Model and effort.
    pub agent: String,
    pub state: State,
    /// What else is known of it, for a second line.
    pub more: String,
    /// Of the whole computer, from 0 to 1.
    pub processor: Option<f64>,
    /// In bytes.
    pub memory: Option<f64>,
    pub time: Option<Duration>,
    pub history: History,
    pub dim: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RowKind {
    Provider,
    #[default]
    Task,
    /// A line of text, such as an app or runs without an owner.
    Note,
}

/// A word for how it goes, with a sign and a colour.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct State {
    pub word: String,
    pub mood: Mood,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mood {
    Works,
    #[default]
    Rests,
    /// Held on purpose.
    Held,
    Bad,
}

#[derive(Clone, Default)]
pub(super) struct Event {
    pub ago: Duration,
    pub kind: Kind,
    pub task: String,
    pub title: String,
    /// The reason, where there is one.
    pub why: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Flagged,
    Failed,
    /// Its change was not taken; the run itself did not fail.
    Rejected,
    Lost,
    Struck,
    #[default]
    Finished,
    /// It ended, and nothing says how.
    Ended,
}

/// A host that writes to the ledger, or an agent on it.
#[derive(Clone, Default)]
pub(super) struct Writer {
    pub host: bool,
    /// No other agent of its host follows.
    pub last: bool,
    pub folded: bool,
    pub name: String,
    /// The tasks it writes for now.
    pub title: String,
    /// The key that signs there, the longest first, where there is room.
    pub key: Vec<String>,
    pub state: State,
    /// Records a minute, now.
    pub rate: f64,
    pub records: u64,
    pub bytes: f64,
    pub ago: Option<Duration>,
    /// Records in each of the last minutes, of the most in one.
    pub history: History,
}

/// All there is to say of the row the user is on.
#[derive(Default)]
pub(super) struct Inspected {
    /// What it is: a task, a chat, a provider.
    pub what: String,
    /// Which one of how many.
    pub at: String,
    pub name: String,
    pub title: String,
    /// The word, its sign and colour, and what stands beside it.
    pub state: Option<(String, Ink, String)>,
    /// CPU, memory and the number of its processes, all of them together:
    /// under the name, where they stay while the rest scrolls.
    pub sums: Option<[String; 3]>,
    /// Its processes, each figure in a column of its own.
    pub table: Option<table::Table>,
    pub why: String,
    pub facts: Vec<(&'static str, String)>,
    /// The last thing it wrote.
    pub last: String,
    /// What it did, the newest first, with how long ago.
    pub steps: Vec<Step>,
    /// What the steps are, where they are something else.
    pub steps_are: Option<&'static str>,
    /// All else, line by line.
    pub more: Vec<String>,
}

/// A line of what it did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Step {
    pub ago: String,
    pub text: String,
    /// Who signed it, behind the text or under it; empty: nobody did.
    pub signed: String,
    /// The signature is not good.
    pub refused: bool,
}

/// What a click hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Provider(usize),
    Row(usize),
    Event(usize),
    Writer(usize),
    /// An item of the menu, and of the one above it.
    Menu(usize),
    Second(usize),
    /// Sort this panel by what comes before, or after.
    Sort(Panel, bool),
    Panel(Panel),
    /// A border to move.
    Edge(Divider),
    /// The scroll bar of a list, or of the inspector: the cells it can stand
    /// in, and how many rows do not show.
    Scroll(Option<Panel>, Rect, usize),
    Inspector,
    /// A count of the first line, by its place.
    Count(usize),
    /// A run of the window with those of a count, and a choice of its days.
    Run(usize),
    Span(usize),
    /// The name of the colours.
    Theme,
    /// A row to choose in the open window, and the window itself.
    Choice(usize),
    Window,
}

impl Hit {
    /// The panel whose list it belongs to.
    pub fn panel(self) -> Option<Panel> {
        match self {
            Self::Provider(_) => Some(Panel::Providers),
            Self::Row(_) => Some(Panel::Agents),
            Self::Event(_) => Some(Panel::Events),
            Self::Writer(_) => Some(Panel::Ledger),
            Self::Panel(p) | Self::Sort(p, _) | Self::Scroll(Some(p), ..) => Some(p),
            _ => None,
        }
    }
}

/// The whole screen as it is drawn.
#[derive(Default)]
pub(super) struct Screen {
    /// Each with its colours.
    pub rows: Vec<String>,
    /// The first one that holds a cell counts.
    pub hits: Vec<(Rect, Hit)>,
    /// The offset as it fits.
    pub offset: usize,
}

impl Screen {
    /// What stands in this cell, counted from 1.
    pub fn at(&self, x: u16, y: u16) -> Option<Hit> {
        hit(&self.hits, x, y)
    }

    /// The same, with the cells that it stands in.
    pub fn found(&self, x: u16, y: u16) -> Option<(Rect, Hit)> {
        found(&self.hits, x, y)
    }
}

/// The first of these that holds the cell, counted from 1.
pub(super) fn hit(hits: &[(Rect, Hit)], x: u16, y: u16) -> Option<Hit> {
    found(hits, x, y).map(|(_, hit)| hit)
}

fn found(hits: &[(Rect, Hit)], x: u16, y: u16) -> Option<(Rect, Hit)> {
    let (x, y) = (
        usize::from(x).checked_sub(1)?,
        usize::from(y).checked_sub(1)?,
    );
    let within = |r: &Rect| (r.x..r.right()).contains(&x) && (r.y..r.y + r.h).contains(&y);
    hits.iter().find(|(r, _)| within(r)).copied()
}

pub(super) fn render(data: &Data, (w, h): (usize, usize), depth: Depth) -> Screen {
    let (canvas, hits, offset) = draw::screen(data, (w, h));
    Screen {
        rows: canvas.rows(&THEMES[data.theme % THEMES.len()], depth),
        hits,
        offset,
    }
}

/// A window with the keys that it takes in the last line, on a screen where
/// nothing else is.
pub(super) fn stage(
    window: &Window,
    keys: &[MenuItem],
    (w, h): (usize, usize),
    theme: usize,
    depth: Depth,
) -> Screen {
    let mut c = canvas::Canvas::new(w, h);
    let mut hits = Vec::new();
    draw::keys(&mut c, &mut hits, h.saturating_sub(1), keys);
    c.put((1, 0), "Aeon", canvas::Style::from(Ink::Title).bold(), 4);
    let middle = Rect::new(0, 1, w, h.saturating_sub(2));
    let offset = window.draw(&mut c, &mut hits, middle);
    let rows = c.rows(&THEMES[theme % THEMES.len()], depth);
    Screen { rows, hits, offset }
}

/// A window by itself on a screen of this size, and in signs that every
/// terminal has, unless it has the others.
pub(super) fn alone(
    window: &Window,
    (w, h): (usize, usize),
    theme: usize,
    depth: Depth,
    signs: bool,
) -> Screen {
    let mut c = canvas::Canvas::new(w, h);
    let mut hits = Vec::new();
    let offset = window.draw(&mut c, &mut hits, Rect::new(0, 0, w, h));
    let mut rows = c.rows(&THEMES[theme % THEMES.len()], depth);
    if !signs {
        rows = rows.iter().map(|row| runs::plain(row)).collect();
    }
    Screen { rows, hits, offset }
}

/// The cells that a text takes.
#[cfg(test)]
pub(super) fn cells_of(text: &str) -> usize {
    canvas::width(text)
}

#[cfg(test)]
#[path = "panels/tests.rs"]
mod tests;
