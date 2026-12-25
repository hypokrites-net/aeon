// SPDX-License-Identifier: BSD-3-Clause
//! The keys of the view: one table says what each does, and the key bar, the
//! help and the view itself all read it.
use super::{
    Snapshot,
    jobs::{self, Pick},
};
use crate::ledger::own::Outcome;
use crate::run::acts::{Deed, Level, Target};
use std::collections::BTreeSet;

pub(super) use super::hold::Prompt;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Sort {
    /// The providers by name, their tasks by number: no row moves by itself.
    #[default]
    Task,
    Cpu,
    Memory,
    /// What started first on top.
    Time,
    /// What worked the longest on top.
    Worked,
    Tokens,
    State,
    Title,
}

impl Sort {
    /// The orders of the agents, as `s` goes through them.
    pub const ALL: [Self; 8] = [
        Self::Task,
        Self::Cpu,
        Self::Memory,
        Self::Time,
        Self::Worked,
        Self::Tokens,
        Self::State,
        Self::Title,
    ];

    /// The one after this, or the one before it.
    pub fn step(self, next: bool) -> Self {
        let all = Self::ALL;
        let at = all.iter().position(|s| *s == self).unwrap_or(0);
        all[(at + if next { 1 } else { all.len() - 1 }) % all.len()]
    }
}

#[derive(Default)]
pub(super) struct View {
    /// The panels, on a terminal that can show them.
    pub board: Option<super::board::Board>,
    pub selected: Option<Pick>,
    pub pause: Option<Prompt>,
    /// The first look said whether a pause is on that nothing ends.
    pub pause_seen: bool,
    pub form: Option<super::feedback::Form>,
    /// The windows of the settings, while they are open.
    pub settings: Option<super::windows::Settings>,
    pub sort: Sort,
    /// The order of the agents is turned round.
    pub reversed: bool,
    pub filter: String,
    pub editing: bool,
    /// Providers whose rows are folded into their own.
    pub folded: BTreeSet<String>,
    /// Providers whose lost, orphan, leftover and stalled runs show as rows.
    pub unfolded: BTreeSet<String>,
    /// What is done if the next key is `y`.
    pub confirm: Option<(Deed, Target)>,
    /// What the user asked to be done, and what the row is called.
    pub deed: Option<(Deed, Target, String)>,
    /// What came of the last one, until the next key.
    pub said: Option<String>,
    /// What is wrong with the settings of this account.
    pub warning: Option<String>,
    pub follow: bool,
    pub detail: Option<Vec<String>>,
    pub detail_state: Option<String>,
    /// The processes of the open details, as a table.
    pub procs: super::procs::Shown,
    /// The first line of the help shown, while it is open.
    pub help: Option<usize>,
    /// The first line of the ledger's page shown, while it is open.
    pub page: Option<usize>,
    /// The runs of a count of the first line, while they show.
    pub window: Option<super::outcomes::Window>,
    pub here: super::outcomes::Here,
    /// The second line, while it is open.
    pub menu: Option<super::actions::Menu>,
    /// The Actions line can be opened (`run::acts::on`).
    pub actions: bool,
    pub shade: super::bar::Shade,
    /// The terminal shows characters beyond ASCII.
    pub unicode: bool,
    /// When each provider's account figures are read again.
    pub accounts: super::accounts::Accounts,
    /// What such a reading found that no store holds, for the next look.
    pub found: Vec<crate::sessions::Quota>,
    /// What F12 asked of the next look: the admin readings on, or off.
    pub admin: Option<bool>,
    /// F12 without the rights: have the system ask for them.
    pub ask: bool,
    /// How often the figures are read, and how long that takes when longer.
    pub delay: super::delay::Delay,
    pub late: Option<std::time::Duration>,
    /// The newest figures that follow the delay.
    pub beat: Option<super::pulse::Beat>,
    /// Nothing was read yet.
    pub waiting: bool,
    /// What the keys asked for beside `deed`.
    pub wants: Vec<super::errand::Errand>,
    /// The acts under way, each with the line that says so.
    pub doing: Vec<(Target, String)>,
    /// What was halted since the last scan.
    pub stopped: Vec<Target>,
    /// The end of an agent's action logs, as last read.
    pub tail: Option<(crate::Agent, Vec<String>)>,
    /// The agents whose action logs are being read.
    pub reading: Vec<crate::Agent>,
    /// `b` was pressed: the window is let go and the view goes on without.
    pub leave: bool,
    /// What the run of the details printed last, by its log folder.
    pub printed: Option<(std::path::PathBuf, [Vec<String>; 2])>,
    /// The log folder that is being read for it.
    pub printing: Option<std::path::PathBuf>,
    /// How far the end of the view is.
    pub end: super::hold::End,
    /// The panels, while the terminal can't show them.
    pub spare: Option<super::board::Board>,
    /// The view began without a window: the first one says how much room
    /// there is for the ledger.
    pub unplaced: bool,
}

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Help,
    Actions,
    Freeze,
    /// End the processes of a run and let it go on later; no key of its own.
    Hibernate,
    Halt,
    Strike,
    Priority,
    Slow,
    View,
    SortCpu,
    Collapse,
    Expand,
    /// The settings as windows.
    Settings,
    /// One of the priorities to choose from.
    Level(Level),
    Feedback,
    /// The window with the runs of a count.
    Runs(Outcome),
    Search,
    FoldAll,
    Sort,
    /// Turn the order round.
    Reverse,
    Details,
    Fold,
    Stop,
    Back,
    Quit,
    /// Let the window go and stay in the background.
    Leave,
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
    Left,
    Right,
    LineDown,
    LineUp,
    Longer,
    Shorter,
    Rarer,
    Sooner,
    Reload,
    /// The ledger's page.
    Ledger,
    /// Admin mode: the readings that need the rights of the system.
    Admin,
}

pub(super) struct Key {
    pub act: Act,
    /// The bytes and [`Decoder`] codes that do it.
    pub codes: &'static [u8],
    /// Its name on the bar, then every name in the help.
    pub bar: &'static str,
    pub names: &'static str,
    pub help: &'static str,
}

const fn key(
    act: Act,
    codes: &'static [u8],
    bar: &'static str,
    names: &'static str,
    help: &'static str,
) -> Key {
    Key {
        act,
        codes,
        bar,
        names,
        help,
    }
}

pub(super) const ENTER: u8 = 13;
pub(super) const ESC: u8 = 27;
pub(super) const CTRL_C: u8 = 3;
pub(super) const F10: u8 = F0 + 10;

/// Every key of both views, as the help lists them. What only the panels
/// have is in [`PANES`].
#[rustfmt::skip]
pub(super) const KEYS: [Key; 40] = [
    key(Act::Help, &[F0 + 1, b'?', b'h'], "F1", "F1 ? h", "this list; again to close it"),
    key(Act::Search, &[F0 + 2, b'/'], "F2", "F2 /", "only providers with the typed text; Enter keeps, Esc clears"),
    key(Act::Actions, &[F0 + 3], "F3", "F3", "Actions for the row: Left/Right, Enter; F3 or Esc closes"),
    key(Act::View, &[F0 + 4], "F4", "F4", "View of the table: Left/Right, Enter; F4 or Esc closes"),
    key(Act::Reload, &[F0 + 5], "F5", "F5", "Reload: read every provider's account figures now"),
    key(Act::Details, &[ENTER, 10], "Enter", "Enter", "details of the selected row; again to go back"),
    key(Act::Back, &[ESC], "Esc", "Esc", "back from a second line, the details or this list"),
    key(Act::Priority, &[F0 + 9], "F9", "F9", "pause or resume a run, or all. Actions: priority. View: settings"),
    key(Act::Quit, &[F10, b'q', b'Q', CTRL_C], "F10", "F10 q Ctrl-C", "quit; with Actions open F10 is Slow"),
    key(Act::Admin, &[F0 + 12], "F12", "F12", "admin mode, on or off: the system asks for a helper that reads"),
    key(Act::Freeze, &[F0 + 6], "F6", "F6", "Actions: freeze the run, or let it go on. View: sort by CPU"),
    key(Act::Halt, &[F0 + 7], "F7", "F7", "Actions: halt the run; asks first. View: collapse"),
    key(Act::Strike, &[F0 + 8], "F8", "F8", "Actions: strike, restore or review it. View: expand tree"),
    // Its code is the one of Quit: the Actions line takes it first.
    key(Act::Slow, &[], "F10", "F10", "Actions: 25% of the processor for the run, or full speed"),
    key(Act::Sort, b"s", "s", "s", "sort by task, CPU, memory, time, time worked, tokens, state, title"),
    key(Act::Reverse, b"r", "r", "r", "reverse that order"),
    key(Act::FoldAll, b"p", "p", "p", "collapse every provider, or expand all"),
    key(Act::Feedback, b"f", "f", "f", "strike, restore or review a run; Up/Down choose a run"),
    key(Act::Runs(Outcome::Landed), b"n", "n", "n", "the runs that landed today; there 1, 7 and 0 choose the days"),
    key(Act::Runs(Outcome::Failed), b"i", "i", "i", "the runs that failed today: judged so, or ended by an error"),
    key(Act::Runs(Outcome::Lost), b"t", "t", "t", "the runs that were lost today (a day begins at 00:00 UTC)"),
    key(Act::Runs(Outcome::LeftOut), b"l", "l", "l", "the runs left out; there f restores, strikes or reviews one"),
    key(Act::Ledger, b"d", "d", "d", "the ledger: who writes to it, and who signed"),
    key(Act::Fold, b" ", "Space", "Space", "collapse or expand the provider, or the selected line's runs"),
    key(Act::Stop, b"x", "x", "x", "stop a background, orphan, leftover or stalled run; asks first"),
    key(Act::Leave, b"b", "b", "b", "leave Aeon in the background; `aeon top` brings it back"),
    key(Act::Up, &[UP, b'k'], "Up", "Up k", "the row above"),
    key(Act::Down, &[DOWN, b'j'], "Down", "Down j", "the row below"),
    key(Act::Left, &[LEFT], "Left", "Left", "collapse the provider; elsewhere, go to the row it belongs to"),
    key(Act::Right, &[RIGHT], "Right", "Right", "expand the provider"),
    key(Act::PageUp, &[PAGE_UP], "PgUp", "PgUp", "a screen up"),
    key(Act::PageDown, &[PAGE_DOWN], "PgDn", "PgDn", "a screen down"),
    key(Act::First, &[HOME, b'g'], "Home", "Home g", "the first row"),
    key(Act::Last, &[END], "End", "End", "the last row"),
    key(Act::LineDown, b"J", "J", "J", "scroll one line down"),
    key(Act::LineUp, b"K", "K", "K", "scroll one line up"),
    key(Act::Longer, b"+=", "+", "+ =", "the screen: figures 100 ms less often, up to 10000 ms"),
    key(Act::Shorter, b"-", "-", "-", "the screen: figures 100 ms more often, down to 100 ms"),
    key(Act::Rarer, b">.", ">", "> .", "the provider's account: a minute less often, up to 90"),
    key(Act::Sooner, b"<,", "<", "< ,", "the provider's account: a minute more often, down to 1"),
];

/// The first code of what does this.
pub(super) fn code(act: Act) -> Option<u8> {
    let key = KEYS.iter().find(|k| k.act == act)?;
    key.codes.first().copied()
}

pub(super) fn act(code: u8) -> Option<Act> {
    let found = KEYS.iter().find(|k| k.codes.contains(&code));
    found.map(|k| k.act)
}

pub(super) fn all_folded(s: &Snapshot, rows: &[jobs::Row]) -> bool {
    rows.iter()
        .filter(|r| r.level == 0 && r.children)
        .all(|r| s.view.folded.contains(r.pick.provider()))
}

/// Where a text of so many lines stands after this key, `height` of them in
/// sight.
pub(super) fn scrolled(act: Option<Act>, at: usize, lines: usize, height: usize) -> usize {
    let last = lines.saturating_sub(height);
    let to = match act {
        Some(Act::Up | Act::LineUp) => at.saturating_sub(1),
        Some(Act::Down | Act::LineDown) => at + 1,
        Some(Act::PageUp) => at.saturating_sub(height),
        Some(Act::PageDown) => at + height,
        Some(Act::First) => 0,
        Some(Act::Last) => last,
        _ => at,
    };
    to.min(last)
}

/// What the mouse does, in both views.
#[rustfmt::skip]
const MOUSE: [(&str, &str); 3] = [
    ("click", "an entry of the bars does what its key does; so does a count"),
    ("click", "a row: feedback on it, or its details in the panels"),
    ("wheel", "the row above or below; in the panels, where the mouse is"),
];

/// The heading of what only the panels have.
pub(super) const PANES_TITLE: &str = "Panes (--look)";

/// What only the panels have: selecting, showing, hiding and resizing their
/// panes, and the colours.
#[rustfmt::skip]
const PANES: [(&str, &str); 8] = [
    ("Tab", "from the agents to the events, the ledger, and back"),
    ("c o a e d", "select a pane: computer, providers, agents, events, ledger"),
    ("1 2 3 4 5", "show or hide a pane"),
    ("0", "the panes back to their own sizes"),
    ("drag", "a border between two panes, to resize them; the sizes are remembered"),
    ("click", "a pane's name to select it, < and > to sort it, the theme to change it"),
    ("Left Right s", "in a pane but the agents': sort it by something else; r reverses it"),
    ("m", "choose the colours: the arrows show each at once, Enter keeps it"),
];

/// The cells of a key's names in the help.
const NAMES: usize = 13;

/// The help in lines of at most `width` cells. All keys come from one table
/// and read the same in both views; what only the panels have follows under
/// a heading of its own.
pub(super) fn help(width: usize, panels: bool) -> Vec<String> {
    let all = KEYS.iter().map(|k| (k.names, k.help)).chain(MOUSE);
    let panes = [("", ""), (PANES_TITLE, "")].into_iter().chain(PANES);
    let panes = panes.filter(|_| panels);
    let room = width.saturating_sub(NAMES);
    let mut lines = Vec::new();
    for (names, text) in all.chain(panes) {
        if text.is_empty() {
            lines.push(names.to_owned());
            continue;
        }
        let mut parts = Vec::new();
        super::panes::wrap(&mut parts, text, room);
        for (i, part) in parts.iter().enumerate() {
            let names = if i == 0 { names } else { "" };
            lines.push(format!("{names:<NAMES$}{part}"));
        }
    }
    lines
}

/// The help of the plain table, under its title.
pub(super) fn wrapped_help(size: (u16, u16)) -> Vec<String> {
    let mut lines = vec!["Aeon keys".to_owned()];
    lines.extend(help(super::panes::width(size), false));
    lines
}

/// The help of the panels, in their window.
pub(super) fn board_help(size: (u16, u16)) -> Vec<String> {
    help(usize::from(size.0).saturating_sub(4), true)
}

/// Bytes from the terminal to key codes. A sequence may arrive in pieces.
#[derive(Default)]
pub(super) enum Decoder {
    #[default]
    Ground,
    Escape,
    /// The pause after Escape said it was the key; a sequence that was only
    /// slow still goes on from here.
    Late,
    Start,
    Number(u8),
    /// `ESC [ [`: the Linux console's F1 to F5.
    Console,
    Parameters,
    Mouse(String),
    Click(u16, u16),
    /// The mouse moved with its button down; it was let go; its wheel, which
    /// is a key as well.
    Drag(u16, u16),
    Release,
    Wheel(u16, u16),
    /// A letter of several bytes: so far, and how many are still to come.
    Several(u32, u8),
    /// It is whole, and no key.
    Letter(char),
}

// ASCII Ctrl-P and Ctrl-N also navigate without inserting letters in a filter.
pub(super) const UP: u8 = 16;
pub(super) const DOWN: u8 = 14;
const HOME: u8 = 1;
const END: u8 = 5;
const PAGE_UP: u8 = 2;
const PAGE_DOWN: u8 = 6;
// Above ASCII, which the decoder lets nothing typed through.
pub(super) const LEFT: u8 = 0x80;
pub(super) const RIGHT: u8 = 0x81;
/// F1 is `F0 + 1`.
const F0: u8 = 0x90;

impl Decoder {
    /// Whether only a pause tells the Escape key from a sequence.
    pub fn pausing(&self) -> bool {
        matches!(self, Decoder::Escape)
    }

    // None marks that pause. CSI and application cursor mode both start with
    // Escape; consume unrelated sequences as a unit.
    pub fn feed(&mut self, byte: Option<u8>) -> Option<u8> {
        use Decoder::*;
        let Some(byte) = byte else {
            if self.pausing() {
                *self = Late;
                return Some(ESC);
            }
            return None;
        };
        let code = match (std::mem::take(self), byte) {
            (_, 27) => {
                *self = Escape;
                return None;
            }
            (Escape | Late, b'[' | b'O') => {
                *self = Start;
                return None;
            }
            (Ground | Late, 0..=0x7f) => byte,
            (Ground | Late, 0xc2..=0xf4) => {
                // The first byte says how many follow, in its leading bits.
                let more = byte.leading_ones() as u8 - 1;
                *self = Several(u32::from(byte & (0x3f >> more)), more);
                return None;
            }
            (Several(bits, more), 0x80..=0xbf) => {
                let bits = bits << 6 | u32::from(byte & 0x3f);
                *self = match (more, char::from_u32(bits)) {
                    (2.., _) => Several(bits, more - 1),
                    (_, Some(c)) => Letter(c),
                    _ => Ground,
                };
                return None;
            }
            (Start, b'<') => {
                *self = Mouse(String::new());
                return None;
            }
            (Mouse(mut m), b'0'..=b'9' | b';') => {
                if m.len() < 24 {
                    m.push(byte as char);
                    *self = Mouse(m);
                } else {
                    *self = Parameters;
                }
                return None;
            }
            (Mouse(m), b'M') => {
                let mut fields = m.split(';');
                let button = fields.next()?;
                let x = fields.next()?.parse().ok()?;
                let y = fields.next()?.parse().ok()?;
                match button {
                    "0" => {
                        *self = Click(x, y);
                        0
                    }
                    "32" => {
                        *self = Drag(x, y);
                        return None;
                    }
                    // The terminal no longer turns the wheel into arrows.
                    "64" | "65" => {
                        *self = Wheel(x, y);
                        if button == "64" { UP } else { DOWN }
                    }
                    _ => return None,
                }
            }
            (Mouse(_), b'm') => {
                *self = Release;
                return None;
            }
            (Start, b'A') => UP,
            (Start, b'B') => DOWN,
            (Start, b'C') => RIGHT,
            (Start, b'D') => LEFT,
            // The keypad in application mode.
            (Start, b'k') => b'+',
            (Start, b'm') => b'-',
            (Start, b'H') => HOME,
            (Start, b'F') => END,
            // xterm, Windows, tmux and screen; the Linux console has `[[A`.
            (Start, b'P'..=b'S') => F0 + 1 + (byte - b'P'),
            (Console, b'A'..=b'E') => F0 + 1 + (byte - b'A'),
            (Number(n), b'~') => match n {
                1 | 7 => HOME,
                4 | 8 => END,
                5 => PAGE_UP,
                6 => PAGE_DOWN,
                11..=15 => F0 + n - 10,
                17..=21 => F0 + n - 11,
                23 | 24 => F0 + n - 12,
                _ => return None,
            },
            (Start, b'[') => {
                *self = Console;
                return None;
            }
            (Start, b'0'..=b'9') => {
                *self = Number(byte - b'0');
                return None;
            }
            (Number(n @ 0..=9), b'0'..=b'9') => {
                *self = Number(n * 10 + (byte - b'0'));
                return None;
            }
            (Start | Number(_) | Parameters, 0x20..=0x3f) => {
                *self = Parameters;
                return None;
            }
            _ => return None,
        };
        Some(code)
    }
}

impl View {
    pub fn choices(&self) -> super::choices::Choices {
        let board = self.board.as_ref().or(self.spare.as_ref());
        super::choices::Choices {
            delay: Some(self.delay),
            minutes: self.accounts.minutes.clone(),
            theme: board.map(|b| b.theme),
            shown: board.map(|b| b.shown),
            sizes: board.map(|b| b.settled().clone()),
        }
    }
}

impl Snapshot {
    pub(super) fn reconcile(&mut self) {
        let picks = self.picks();
        self.keep_window();
        // A row that left asks nothing: see below.
        let left = |(_, target): &(Deed, Target)| match target {
            Target::Run(run, _) => {
                !self.zombies.iter().any(|z| z.run == *run)
                    && !self.living.iter().any(|r| r.run == *run)
                    && !self.pauses.runs.iter().any(|r| r.id == *run)
            }
            Target::Tree(..) => false,
        };
        if self.view.confirm.as_ref().is_some_and(left) {
            self.view.confirm = None;
        }
        let gone = match &self.view.selected {
            Some(pick) => !picks.contains(pick),
            None => !picks.is_empty(),
        };
        if gone {
            // What ended or was folded leaves the selection on its provider.
            let old = self.view.selected.take();
            let line = old.as_ref().and_then(|pick| match pick {
                Pick::Zombie(p, _) => Some(Pick::Zombies(p.clone())),
                _ => None,
            });
            let provider = old.map(|pick| Pick::Provider(pick.provider().to_owned()));
            self.view.selected = line
                .filter(|p| picks.contains(p))
                .or(provider)
                .filter(|p| picks.contains(p))
                .or_else(|| picks.first().cloned());
            self.view.detail = None;
            self.view.follow = true;
            self.offset = 0;
            // The next key must not act on a row nobody chose.
            self.view.confirm = None;
            if self.acting() {
                self.view.menu = None;
                self.view.said = Some("That row is gone".into());
            }
        }
    }

    /// Whether the key ends the view.
    pub(super) fn handle(&mut self, code: u8, logs: &std::path::Path) -> bool {
        self.view.said = None;
        if let Some(ends) = self.hold_key(code, logs) {
            return ends;
        }
        if self.view.form.is_some() || self.view.settings.is_some() {
            if code == CTRL_C || code == F10 {
                return true;
            }
            if !self.form_key(code) {
                self.over_key(code, logs);
            }
            return false;
        }
        if let Some((deed, target)) = self.view.confirm.take() {
            if matches!(code, b'y' | b'Y') {
                self.order(deed, target);
            }
            return code == CTRL_C;
        }
        // While a filter is typed only keys that type nothing keep a meaning.
        let typed = self.view.editing && self.view.help.is_none() && code < LEFT && code != CTRL_C;
        let act = act(code).filter(|_| !typed);
        if self.page_key(act) {
            return false;
        }
        if self.view.help.is_none() && self.window_key(code, act) {
            return false;
        }
        if act == Some(Act::Priority)
            && self.view.menu.is_none()
            && self.view.help.is_none()
            && self.view.detail.is_none()
            && !self.view.editing
        {
            self.pause_key();
            return false;
        }
        if self.view.help.is_none() && !self.view.editing && self.menu_key(code, act) {
            return false;
        }
        if self.view.help.is_none() && !self.view.editing && self.board_key(code, act, logs) {
            return false;
        }
        match act {
            Some(Act::Quit) => return true,
            Some(Act::Leave) => {
                self.view.leave = true;
                return false;
            }
            Some(Act::Help) => {
                self.close_menu();
                self.view.help = match self.view.help {
                    Some(_) => None,
                    None => Some(0),
                };
                return false;
            }
            _ => {}
        }
        if self.view.help.is_some() {
            self.over_key(code, logs);
            return false;
        }
        if self.view.editing {
            self.edit(code);
            return false;
        }
        let previous = self.view.selected.clone();
        let open = self.view.detail.is_some();
        if let Some(act) = act {
            self.act(act);
        }
        if self.view.detail.is_some() && (!open || self.view.selected != previous) {
            self.load_detail(logs);
        } else if open && self.view.detail.is_none() {
            self.ask_words();
        }
        false
    }

    /// Every row that can be selected, in screen order.
    pub(super) fn picks(&self) -> Vec<Pick> {
        if self.view.waiting {
            return Vec::new();
        }
        if let Some(picks) = self.board_picks() {
            return picks;
        }
        jobs::rows(self).into_iter().map(|r| r.pick).collect()
    }

    fn edit(&mut self, code: u8) {
        let v = &mut self.view;
        match code {
            ENTER | 10 => v.editing = false,
            ESC => {
                v.filter.clear();
                v.editing = false
            }
            8 | 127 => {
                v.filter.pop();
            }
            32..=126 if v.filter.len() < 64 => v.filter.push(code.to_ascii_lowercase() as char),
            _ => return,
        }
        self.offset = 0;
        v.follow = true;
        self.reconcile();
    }

    fn act(&mut self, act: Act) {
        let panels = self.board().is_some();
        let v = &mut self.view;
        match act {
            Act::Search => {
                v.menu = None;
                v.filter.clear();
                self.offset = 0;
                v.follow = true;
                v.editing = true;
                v.detail = None;
                self.reconcile();
            }
            Act::Sort => {
                v.sort = v.sort.step(true);
                v.follow = true;
            }
            Act::Reverse => {
                v.reversed ^= true;
                v.follow = true;
            }
            Act::Details | Act::Back => {
                let open = v.detail.is_some();
                if !open && (act == Act::Back || v.selected.is_none()) {
                    return;
                }
                v.detail = (!open).then(Vec::new);
                v.follow = true;
                self.offset = 0;
            }
            Act::Ledger if !panels => {
                v.page = Some(0);
                v.menu = None;
                v.detail = None;
            }
            Act::Feedback => self.open_form(),

            Act::Stop => {
                let left = self.stoppable().map(|(run, dir)| Target::Run(run, dir));
                // Where a run has a window, that window ends it.
                let own = || {
                    let id = &self.own_run()?.id;
                    self.background().find(|(r, _)| r.id == *id).map(|r| r.1)
                };
                self.view.confirm = left.or_else(own).map(|target| (Deed::Halt, target));
            }
            Act::Fold | Act::FoldAll | Act::Left | Act::Right if v.detail.is_none() => {
                self.fold(act)
            }
            // In the details Space opens the row of the idle processes, or
            // closes it again.
            Act::Fold => {
                v.procs.toggle();
                self.refresh_detail();
            }
            Act::Longer => v.delay = v.delay.longer(),
            Act::Shorter => v.delay = v.delay.shorter(),
            Act::Reload => v.said = v.accounts.reload(),
            Act::Admin => self.admin_key(),
            Act::Rarer | Act::Sooner => {
                if let Some(pick) = v.selected.clone() {
                    self.view.said =
                        super::accounts::step(self, pick.provider(), act == Act::Rarer);
                }
            }
            Act::LineDown | Act::LineUp => {
                // Keys before this one in the same moment moved the list.
                if v.follow {
                    self.settle();
                }
                self.view.follow = false;
                self.offset = if act == Act::LineDown {
                    self.offset.saturating_add(1)
                } else {
                    self.offset.saturating_sub(1)
                };
            }
            Act::Up | Act::Down | Act::PageUp | Act::PageDown | Act::First | Act::Last => {
                let picks = self.picks();
                let i = picks
                    .iter()
                    .position(|pick| Some(pick) == self.view.selected.as_ref())
                    .unwrap_or(0);
                let last = picks.len().saturating_sub(1);
                // A page is a screen of rows; in a detail, the next one's.
                let page = match self.view.detail {
                    Some(_) => 1,
                    None => usize::from(self.rows()).max(1),
                };
                let next = match act {
                    Act::Down => i + 1,
                    Act::Up => i.saturating_sub(1),
                    Act::PageUp => i.saturating_sub(page),
                    Act::PageDown => (i + page).min(last),
                    Act::Last => last,
                    _ => 0,
                };
                if let Some(pick) = picks.get(next) {
                    self.view.selected = Some(pick.clone());
                }
                self.view.follow = true;
                self.offset = 0;
            }
            _ => {}
        }
    }

    fn fold(&mut self, act: Act) {
        let rows = jobs::rows(self);
        let at = |r: &jobs::Row| Some(&r.pick) == self.view.selected.as_ref();
        let Some(i) = rows.iter().position(at) else {
            return;
        };
        let name = rows[i].pick.provider().to_owned();
        let own = rows[..=i].iter().rposition(|r| r.level == 0).unwrap_or(i);
        let all = all_folded(self, &rows);
        if matches!(rows[i].pick, Pick::Zombies(_)) {
            let open = self.view.unfolded.contains(&name);
            if match act {
                Act::Fold => true,
                Act::Right => !open,
                Act::Left => open,
                _ => false,
            } {
                match open {
                    true => self.view.unfolded.remove(&name),
                    false => self.view.unfolded.insert(name),
                };
                self.view.follow = true;
                return self.reconcile();
            }
            // Nothing more to unfold.
            if act == Act::Right {
                return;
            }
        }
        let folded = &mut self.view.folded;
        match act {
            Act::FoldAll if all => folded.clear(),
            Act::FoldAll => {
                let open = rows.iter().filter(|r| r.level == 0 && r.children);
                folded.extend(open.map(|r| r.pick.provider().to_owned()));
            }
            // To the row it is indented under.
            Act::Left if i != own => {
                let up = rows[..i].iter().rfind(|r| r.level < rows[i].level);
                self.view.selected = up.map(|r| r.pick.clone());
            }
            // Nothing to fold, now: jobs that start later must not be hidden.
            _ if !rows[own].children => return,
            Act::Left => {
                folded.insert(name);
            }
            Act::Right => {
                folded.remove(&name);
            }
            _ => {
                if !folded.remove(&name) {
                    folded.insert(name);
                }
            }
        }
        self.view.follow = true;
        self.reconcile();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        render,
        tests::{agents_fixture, process_fixture, shown},
    };
    use super::*;
    use std::path::Path;

    fn send(s: &mut Snapshot, bytes: &[u8]) {
        let mut decoder = Decoder::default();
        for &byte in bytes {
            if let Some(key) = decoder.feed(Some(byte)) {
                assert!(!s.handle(key, Path::new("tests/fixtures/top")));
            }
        }
    }

    #[test]
    fn the_help_goes_by_screens_and_to_both_ends() {
        let mut s = process_fixture();
        s.reconcile();
        for panels in [false, true] {
            s.view.board =
                panels.then(|| super::super::board::Board::new(super::super::panels::Depth::None));
            s.resize((80, 24));
            send(&mut s, b"?");
            let first = render(&s).0;
            send(&mut s, b"\x1b[6~");
            let second = render(&s).0;
            assert_ne!(first, second);
            send(&mut s, b"\x1b[F");
            let end = render(&s).0;
            assert!(end.contains("a minute more often, down to 1"), "{end}");
            // Nothing is behind the end: one key goes back one line.
            send(&mut s, b"jjj");
            assert_eq!(render(&s).0, end);
            send(&mut s, b"k");
            assert_ne!(render(&s).0, end);
            send(&mut s, b"\x1b[H\x1b[6~");
            assert_eq!(render(&s).0, second);
            send(&mut s, b"\x1b[5~");
            assert_eq!(render(&s).0, first);
            send(&mut s, b"?");
        }
    }

    #[test]
    fn a_page_is_a_screen_of_rows() {
        let mut s = process_fixture();
        let trees = &mut s.agents.as_mut().unwrap().trees;
        let first = *trees.keys().next().unwrap();
        for pid in 10..=15 {
            trees.insert(
                crate::Lifetime { pid, ..first },
                (crate::Agent::Codex, crate::Tree::default()),
            );
        }
        s.resize((40, 3));
        s.reconcile();
        // The provider, its jobs, then the other providers.
        let picks = s.picks();
        for (keys, at) in [
            (b"\x1b[6~".as_slice(), 3),
            (b"\x1b[6~", 6),
            (b"\x1b[5~", 3),
            (b"\x1b[H", 0),
            (b"\x1b[F", picks.len() - 1),
        ] {
            send(&mut s, keys);
            assert_eq!(s.view.selected.as_ref(), Some(&picks[at]), "{keys:?}");
            assert!(render(&s).0.contains('>'), "{}", render(&s).0);
        }
    }

    #[test]
    fn fallback_detail_reflows_at_both_boundaries() {
        let mut s = process_fixture();
        s.reconcile();
        send(&mut s, b"j\r");
        let selected = s.view.selected.clone();
        s.resize((79, 24));
        let frame = render(&s).0;
        assert!(
            frame.starts_with("Codex #7\r\nState active\r\nBalance unknown  "),
            "{frame}"
        );
        // Its CPU stands in the table of its processes, under the heading.
        let table: Vec<_> = frame
            .lines()
            .skip_while(|l| !l.contains("PROCESS"))
            .collect();
        let cpu = table[0].find("CPU").unwrap() + 3;
        assert!(table[1][..cpu].ends_with(" 25.0%"), "{frame}");
        assert!(table[2][..cpu].ends_with(" 25.0%"), "{frame}");
        assert!(!frame.contains("Page "));
        s.resize((79, 23));
        assert!(render(&s).0.contains("Page 2/7"));
        s.resize((80, 23));
        let frame = render(&s).0;
        assert!(frame.contains("Runs by agent") && frame.contains("Page 2/7"));
        s.resize((80, 24));
        assert!(!render(&s).0.contains("Page "));
        assert_eq!(s.view.selected, selected);
    }

    #[test]
    fn fallback_keys_page_and_reload_selected_detail() {
        let mut s = process_fixture();
        s.reconcile();
        s.resize((40, 8));
        send(&mut s, b"j\r\x1b[6~\x1b[6~");
        let frame = render(&s).0;
        assert!(
            frame.contains("Grok #8") && frame.contains("Page 4/7"),
            "{frame}"
        );
        let selected = s.view.selected.clone();
        s.resize((120, 40));
        assert!(render(&s).0.contains("Grok #8"));
        s.resize((40, 8));
        assert_eq!(s.view.selected, selected);
        let picks = s.picks();
        for (keys, at) in [
            (b"\x1b[6~".as_slice(), 4),
            (b"\x1b[5~", 3),
            (b"\x1b[F", 6),
            (b"\x1b[H", 0),
            (b"\x1b[5~", 0),
            (b"j", 1),
            (b"k", 0),
            (b"\x1b[4~", 6),
            (b"\x1b[1~", 0),
            (b"\x1bOF", 6),
            (b"\x1bOH", 0),
        ] {
            send(&mut s, keys);
            assert_eq!(s.view.selected.as_ref(), Some(&picks[at]), "{keys:?}");
        }
    }

    /// The codes a terminal's bytes come to, fed one by one with no pause.
    fn codes(bytes: &[u8]) -> Vec<u8> {
        let mut decoder = Decoder::default();
        bytes
            .iter()
            .filter_map(|&b| decoder.feed(Some(b)))
            .collect()
    }

    fn pick(s: &Snapshot) -> Pick {
        s.view.selected.clone().unwrap()
    }

    #[test]
    fn function_keys_of_every_terminal_do_what_their_letters_do() {
        // xterm and Windows, tmux and screen; then rxvt; then the Linux console.
        for (letter, sent) in [
            (b'?', [b"\x1bOP".as_slice(), b"\x1b[11~", b"\x1b[[A"]),
            (b'/', [b"\x1bOQ", b"\x1b[12~", b"\x1b[[B"]),
            (b'q', [b"\x1b[21~", b"\x1b[21~", b"\x1b[21~"]),
        ] {
            for bytes in sent {
                let code = codes(bytes);
                assert_eq!(code.len(), 1, "{bytes:?}");
                assert_eq!(act(code[0]), act(letter), "{bytes:?}");
                assert!(act(letter).is_some());
            }
        }
        for (bytes, does) in [
            (b"\x1bOR".as_slice(), Act::Actions),
            (b"\x1b[13~", Act::Actions),
            (b"\x1b[[C", Act::Actions),
            (b"\x1bOS", Act::View),
            (b"\x1b[14~", Act::View),
            (b"\x1b[15~", Act::Reload),
            (b"\x1b[[E", Act::Reload),
            (b"\x1b[17~", Act::Freeze),
            (b"\x1b[18~", Act::Halt),
            (b"\x1b[19~", Act::Strike),
            (b"\x1b[20~", Act::Priority),
        ] {
            assert_eq!(act(codes(bytes)[0]), Some(does), "{bytes:?}");
        }
        // F11 is known and does nothing; F12 is admin mode.
        assert_eq!(act(codes(b"\x1b[23~")[0]), None);
        assert_eq!(act(codes(b"\x1b[24~")[0]), Some(Act::Admin));
        // With Shift or Ctrl, and what no key sends: nothing, and no letters.
        for bytes in [
            b"\x1b[1;2P".as_slice(),
            b"\x1b[1;5D",
            b"\x1b[15;2~",
            b"\x1b[200~",
            b"\x1b[99~",
        ] {
            assert_eq!(codes(bytes), b"", "{bytes:?}");
        }
        assert_eq!(codes("\u{e9}\u{10d0}q".as_bytes()), *b"q");
        // The wheel is the arrows; a release or another button is nothing.
        assert_eq!(codes(b"\x1b[<64;5;6M\x1b[<65;5;6M"), [UP, DOWN]);
        assert_eq!(codes(b"\x1b[<0;5;6m\x1b[<2;5;6M\x1b[<0;5M"), b"");
    }

    #[test]
    fn a_sequence_in_pieces_is_neither_escape_nor_letters() {
        for (bytes, code) in [
            (b"\x1b[D".as_slice(), LEFT),
            (b"\x1bOC", RIGHT),
            (b"\x1b[A", UP),
            (b"\x1b[15~", F0 + 5),
            (b"\x1b[21~", F0 + 10),
            (b"\x1b[[E", F0 + 5),
            (b"\x1b[6~", PAGE_DOWN),
        ] {
            for cut in 2..bytes.len() {
                let mut decoder = Decoder::default();
                let mut got = vec![];
                for (i, &b) in bytes.iter().enumerate() {
                    if i == cut {
                        assert!(!decoder.pausing());
                        got.extend(decoder.feed(None));
                    }
                    got.extend(decoder.feed(Some(b)));
                }
                assert_eq!(got, [code], "{bytes:?} cut at {cut}");
            }
            // A pause right after Escape reads as the key first; the rest is
            // the sequence all the same: F2 (`OQ`) must not come out as `Q`.
            let mut decoder = Decoder::default();
            decoder.feed(Some(27));
            assert!(decoder.pausing());
            assert_eq!(decoder.feed(None), Some(ESC));
            assert!(!decoder.pausing());
            let rest = bytes[1..].iter().filter_map(|&b| decoder.feed(Some(b)));
            assert_eq!(rest.collect::<Vec<_>>(), [code]);
        }
        // After the Escape key other keys are themselves.
        let mut decoder = Decoder::default();
        decoder.feed(Some(27));
        decoder.feed(None);
        assert_eq!(decoder.feed(Some(b'j')), Some(b'j'));
        // In the table Escape ends nothing, so a slow arrow cannot either.
        let mut s = process_fixture();
        s.reconcile();
        let before = pick(&s);
        assert!(!s.handle(ESC, Path::new("tests/fixtures/top")));
        assert_eq!(pick(&s), before);
        assert!(s.view.detail.is_none());
    }

    #[test]
    fn arrows_and_space_fold_the_provider_of_any_row() {
        let mut s = agents_fixture();
        s.size = (120, 60);
        s.reconcile();
        let claude = "Claude (Anthropic)";
        let own = Pick::Provider(claude.into());
        let open = s.picks();
        let under: Vec<_> = open
            .iter()
            .filter(|p| p.provider() == claude)
            .cloned()
            .collect();
        assert!(under.len() > 3 && under.contains(&Pick::App(claude.into())));
        let (left, right) = (b"\x1b[D".as_slice(), b"\x1b[C".as_slice());
        // On the provider.
        s.view.selected = Some(own.clone());
        for (keys, folded) in [
            (left, true),
            (left, true),
            (right, false),
            (right, false),
            (b" ", true),
            (b" ", false),
        ] {
            send(&mut s, keys);
            assert_eq!(s.view.folded.contains(claude), folded, "{keys:?}");
            assert_eq!(pick(&s), own);
            let hidden = if folded { under.len() - 1 } else { 0 };
            assert_eq!(s.picks().len(), open.len() - hidden);
        }
        // On every row under it: app, model, job and agent.
        for row in &under[1..] {
            s.view.selected = Some(row.clone());
            send(&mut s, right);
            assert_eq!(pick(&s), *row);
            assert_eq!(s.picks(), open);
            send(&mut s, b" ");
            assert_eq!(pick(&s), own, "{row:?}");
            assert!(!s.picks().contains(row));
            send(&mut s, b" ");
            assert_eq!(s.picks(), open);
            // Left goes up one level at a time and folds nothing on the way.
            s.view.selected = Some(row.clone());
            let level = |s: &Snapshot| {
                let rows = jobs::rows(s);
                rows.iter().find(|r| r.pick == pick(s)).unwrap().level
            };
            for up in (0..level(&s)).rev() {
                send(&mut s, left);
                assert!(level(&s) <= up && s.view.folded.is_empty(), "{row:?}");
                if level(&s) == 0 {
                    break;
                }
            }
            assert_eq!(pick(&s), own);
        }
        // An agent's parent is its session, whose parent is its model.
        let agent = Pick::Job(claude.into(), "200/T1505a".into());
        s.view.selected = Some(agent);
        send(&mut s, left);
        assert_eq!(pick(&s), Pick::Job(claude.into(), "200".into()));
        send(&mut s, left);
        assert!(matches!(pick(&s), Pick::Model(p, ..) if p == claude));
        // In a detail they fold nothing.
        s.view.selected = Some(own);
        send(&mut s, b"\r \x1b[Dp");
        assert!(s.view.detail.is_some() && s.view.folded.is_empty());
    }

    #[test]
    fn a_provider_without_rows_does_not_fold() {
        let mut s = agents_fixture();
        s.size = (120, 60);
        let idle = "Gemini-AG (Google)";
        s.view.selected = Some(Pick::Provider(idle.into()));
        let line = |s: &Snapshot| {
            let rows = shown(s);
            rows.into_iter().find(|l| l.contains(idle)).unwrap()
        };
        assert!(line(&s).starts_with(">    Gemini-AG (Google) "));
        send(&mut s, b" \x1b[Dp");
        assert!(!s.view.folded.contains(idle));
        // The letter folded the others: all are, so it opens all.
        assert_eq!(s.view.folded.len(), 4, "{:?}", s.view.folded);
        send(&mut s, b"p");
        assert!(s.view.folded.is_empty());
    }

    #[test]
    fn a_folded_provider_keeps_its_totals_says_what_it_hides_and_stays_folded() {
        let mut s = agents_fixture();
        s.size = (120, 60);
        s.reconcile();
        let codex = "Codex (OpenAI)";
        let figures = |s: &Snapshot, name: &str| {
            let rows = shown(s);
            let at = rows.iter().position(|l| l.contains(name)).unwrap();
            let line = rows[at].split_once("unknown").unwrap().1.to_owned();
            (rows[at].clone(), line, rows[at + 1].clone())
        };
        let (row, totals, _) = figures(&s, codex);
        assert!(row.contains("[-] Codex (OpenAI) "));
        s.view.selected = Some(Pick::Provider(codex.into()));
        send(&mut s, b" ");
        let (row, after, count) = figures(&s, codex);
        assert!(row.starts_with(">[+] Codex (OpenAI) "), "{row}");
        assert_eq!(after, totals);
        assert_eq!(count, "       1 model, 1 job");
        s.view.unicode = true;
        assert!(
            figures(&s, codex)
                .0
                .starts_with(">\u{25b8} Codex (OpenAI) ")
        );
        assert!(figures(&s, "Grok").0.starts_with(" \u{25be} Grok"));
        s.view.folded.insert("Claude (Anthropic)".into());
        assert_eq!(figures(&s, "Claude").2, "     1 app, 1 model, 4 jobs");
        // The next refresh is a new snapshot with the same view.
        let mut next = agents_fixture();
        next.size = s.size;
        next.view = std::mem::take(&mut s.view);
        next.reconcile();
        assert_eq!(figures(&next, codex).2, "     1 model, 1 job");
        // Its jobs end and others start: still folded.
        let (live, agents) = (std::mem::take(&mut next.live), next.agents.take());
        next.reconcile();
        assert!(!figures(&next, codex).0.contains('\u{25b8}'));
        (next.live, next.agents) = (live, agents);
        next.reconcile();
        assert_eq!(figures(&next, codex).2, "     1 model, 1 job");
        assert_eq!(pick(&next), Pick::Provider(codex.into()));
        // A plain print shows everything, without marks.
        next.size = (0, 0);
        let plain = render(&next).0;
        assert!(plain.contains("T1400") && !plain.contains("1 job"));
        assert!(!plain.contains('\u{25be}') && !plain.contains('\x1b'));
    }

    #[test]
    fn the_bar_fits_and_always_has_help_and_quit() {
        let mut s = agents_fixture();
        s.view.actions = true;
        let bar = |s: &mut Snapshot, width| {
            s.size = (width, 24);
            s.reconcile();
            let rows = shown(s);
            assert_eq!(rows.len(), 24);
            let bar = rows.last().unwrap().clone();
            assert!(bar.replace(['[', ']'], "").chars().count() < usize::from(width));
            bar
        };
        let full = "F1[ Help ] F2[ Search ] F3[ Actions ] F4[ View ] F9[ Pause ] F12[ Admin ] +/-[ 2000ms ] Enter[ Details ] F10[ Quit ] ";
        for (width, expected) in [
            (150, full),
            (100, full),
            // Shorter words before a missing key.
            (
                91,
                "F1[ Help ] F2[ Find ] F3[ Act ] F4[ View ] F9[ Pause ] F12[ Admin ] +/-[ 2000ms ] Enter[ Info ] F10[ Quit ] ",
            ),
            (
                80,
                "F1[ Help ] F2[ Find ] F3[ Act ] F4[ View ] F9[ Pause ] +/-[ 2000ms ] Enter[ Info ] F10[ Quit ] ",
            ),
            (
                60,
                "F1[ Help ] F2[ Find ] F3[ Act ] F9[ Pause ] Enter[ Info ] F10[ Quit ] ",
            ),
            (
                50,
                "F1[ Help ] F3[ Act ] F9[ Pause ] Enter[ Info ] F10[ Quit ] ",
            ),
            (40, "F1[ Help ] F3[ Act ] F9[ Pause ] F10[ Quit ] "),
            (30, "F1[ Help ] F9[ Pause ] F10[ Quit ] "),
            (17, "F1[Help ]F10[Quit ]"),
        ] {
            assert_eq!(bar(&mut s, width), expected, "{width}");
        }
        // What a key does depends on where the view is.
        send(&mut s, b"\r");
        let back = "F1[ Help ] Esc[ Back ] F10[ Quit ] ";
        let detail = "F1[ Help ] F3[ Actions ] +/-[ 2000ms ] Esc[ Back ] F10[ Quit ] ";
        assert_eq!(bar(&mut s, 150), detail);
        send(&mut s, b"?");
        assert_eq!(bar(&mut s, 150), back);
        send(&mut s, b"??");
        send(&mut s, b"\x1b");
        assert!(!s.handle(ESC, Path::new("")));
        assert!(s.view.help.is_none() && s.view.detail.is_some());
        assert!(!s.handle(ESC, Path::new("")));
        assert!(s.view.detail.is_none());
        send(&mut s, b"/");
        assert_eq!(
            bar(&mut s, 150),
            "F1[ Help ] Enter[ Keep ] Esc[ Clear ] F10[ Quit ] "
        );
        // Letters are text there; F1 and F10 are not.
        send(&mut s, b"p?");
        assert_eq!(s.view.filter, "p?");
        send(&mut s, b"\x1bOP");
        assert!(s.view.help.is_some() && s.view.editing);
        send(&mut s, b"\x1bOP");
        assert!(s.view.help.is_none() && s.view.editing);
        assert!(s.handle(F0 + 10, Path::new("")));
        // Seven rows are all for the table; so is a plain print.
        s.size = (80, 8);
        assert!(shown(&s).last().unwrap().contains("F10["));
        for size in [(80, 7), (0, 0)] {
            s.size = size;
            assert!(!render(&s).0.contains("F10"), "{size:?}");
        }
    }

    #[test]
    fn a_click_closes_the_help() {
        let mut s = agents_fixture();
        s.size = (150, 40);
        // On F1, on Esc behind it, and on a line of the help.
        for (x, y) in [(2, 40), (15, 40), (30, 10)] {
            assert!(!s.click(2, 40, Path::new("")));
            assert!(s.view.help.is_some());
            assert!(!s.click(x, y, Path::new("")));
            assert!(
                s.view.help.is_none() && s.view.selected.is_none(),
                "{x} {y}"
            );
        }
    }

    #[test]
    fn the_help_lists_every_key_that_does_something() {
        let mut s = agents_fixture();
        s.size = (120, 60);
        send(&mut s, b"?");
        let help = shown(&s);
        s.size.0 = 80;
        assert_eq!(
            shown(&s)[..=KEYS.len()],
            help[..=KEYS.len()],
            "no line wraps"
        );
        s.size.0 = 120;
        let named = |code: u8| match code {
            1 | 5 | 2 | 6 | 14 | 16 => None, // Home to Down, by their codes
            3 => Some("Ctrl-C".to_owned()),
            10 | ENTER => Some("Enter".into()),
            ESC => Some("Esc".into()),
            b' ' => Some("Space".into()),
            LEFT => Some("Left".into()),
            RIGHT => Some("Right".into()),
            b'Q' => Some("q".into()),
            c if c > F0 => Some(format!("F{}", c - F0)),
            c => Some((c as char).to_string()),
        };
        let mut seen = std::collections::BTreeSet::new();
        for (i, key) in KEYS.iter().enumerate() {
            let line = &help[i + 1];
            let words: Vec<_> = line.split_whitespace().collect();
            assert!(
                words.contains(&key.bar) && line.contains(key.help),
                "{line}"
            );
            for &code in key.codes {
                assert!(seen.insert(code), "{code} is bound twice");
                assert_eq!(act(code), Some(key.act));
                if let Some(name) = named(code) {
                    let names: Vec<_> = key.names.split(' ').collect();
                    assert!(names.contains(&name.as_str()), "{name}: {line}");
                }
            }
        }
        // On a short screen it scrolls to its end and no further.
        s.size = (60, 6);
        for _ in 0..99 {
            send(&mut s, b"j");
        }
        let end = render(&s).0;
        assert!(end.contains("the mouse is"), "{end}");
        assert!(!s.handle(b' ', Path::new("")) && s.view.folded.is_empty());
    }
}
