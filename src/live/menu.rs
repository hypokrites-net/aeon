// SPDX-License-Identifier: BSD-3-Clause
//! The menus of both views. One function gives the entries of the first line
//! and one those of the open second line: their order, keys and words, which
//! can be used, which is chosen, and what a narrow screen leaves out. The
//! plain table (`bar`) and the panels (`panels::draw`) draw what these give,
//! each in its own look; neither adds, renames or reorders an entry. A menu
//! that opens under an entry is one more [`Line`] from here, which the same
//! code of each view draws.
use super::{
    Snapshot,
    board::Board,
    keys::{self, Act, KEYS},
};
use crate::run::acts::Level;
use std::path::Path;

/// A key of a menu and what it does now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub act: Act,
    pub key: &'static str,
    pub word: String,
    /// False: it can't be used now, and is dimmed.
    pub usable: bool,
    /// The highlighted one of a second line.
    pub chosen: bool,
}

impl Entry {
    /// What a click on this cell of it does, counted from where its key
    /// begins: the delay has a key for each way.
    pub fn at(&self, cell: usize) -> Option<Act> {
        match (self.act, cell) {
            (Act::Longer, 0) => Some(Act::Longer),
            (Act::Longer, 1 | 2) => Some(Act::Shorter),
            (Act::Longer, _) => None,
            (act, _) => Some(act),
        }
    }

    /// It stands at the right end where a view has two ends: the delay and
    /// what follows it.
    pub fn aside(&self) -> bool {
        matches!(self.act, Act::Longer | Act::Details | Act::Back | Act::Quit)
    }
}

/// The entries of a line as they fit the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Line {
    /// What the entries are, before them.
    pub title: &'static str,
    pub entries: Vec<Entry>,
    /// There is room to keep the entries well apart.
    pub roomy: bool,
    /// What they are for, behind them: the row, as much of it as has room.
    pub subject: String,
}

/// What stands in the place of the first line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum First {
    Entries(Line),
    /// A window has every key: what Enter and Esc do in it.
    Says(String),
}

/// The first line, in its order.
const FIRST: [Act; 11] = [
    Act::Help,
    Act::Search,
    Act::Actions,
    Act::View,
    Act::Reload,
    Act::Priority,
    Act::Admin,
    Act::Longer,
    Act::Details,
    Act::Back,
    Act::Quit,
];

/// What a narrow screen leaves out of the first line, first to last. Help and
/// Quit never leave.
const LEAVE: [Act; 9] = [
    Act::Admin,
    Act::Reload,
    Act::Longer,
    Act::View,
    Act::Search,
    Act::Details,
    Act::Back,
    Act::Actions,
    Act::Priority,
];

/// The same of a second line, but never the entry that is chosen.
const LAST: [Act; 14] = [
    Act::Settings,
    Act::Hibernate,
    Act::Priority,
    Act::Strike,
    Act::Slow,
    Act::Freeze,
    Act::Halt,
    Act::Level(Level::Idle),
    Act::Level(Level::High),
    Act::Level(Level::Low),
    Act::Level(Level::Normal),
    Act::Expand,
    Act::Collapse,
    Act::SortCpu,
];

/// The two keys of the delay, as one entry.
const DELAY: &str = "+/-";

/// The word for a narrow screen.
fn short(word: &str) -> &str {
    match word {
        "Actions" => "Act",
        "Search" => "Find",
        "Details" => "Info",
        "Sort by CPU: on" => "CPU:on",
        "Sort by CPU: off" => "CPU:off",
        "Collapse" => "Fold",
        "Expand tree" => "Open",
        "Settings" => "Set",
        "Freeze" => "Frz",
        "Hibernate" => "Hib",
        "Resume" => "Res",
        "Strike" => "Str",
        "Restore" => "Rst",
        "Review" => "Rev",
        "Priority" => "Pri",
        "Full speed" => "Full",
        "Normal" => "Norm",
        "High (now)" => "High*",
        "Normal (now)" => "Norm*",
        "Low (now)" => "Low*",
        "Idle (now)" => "Idle*",
        other => other,
    }
}

/// The cells the line takes in either look, beside its subject: an entry has
/// up to four beside its key and word, or three where there is little room.
fn need(line: &Line) -> usize {
    let title = match line.title {
        "" => 0,
        title => title.len() + 2,
    };
    let edge = if line.roomy { 4 } else { 3 };
    let cells = |e: &Entry| e.key.len() + e.word.chars().count() + edge;
    title + line.entries.iter().map(cells).sum::<usize>()
}

/// The line in `room` cells: the entries move together first, then they take
/// their short words, then whole ones leave in this order, but never one that
/// is chosen.
fn fit(mut line: Line, room: usize, leave: &[Act]) -> Line {
    line.roomy = true;
    if need(&line) <= room {
        return line;
    }
    line.roomy = false;
    if need(&line) <= room {
        return line;
    }
    // An entry without a key gives way first: its short word may be all it
    // takes to keep the others whole.
    for entry in line.entries.iter_mut().filter(|e| e.key.is_empty()) {
        entry.word = short(&entry.word).to_owned();
    }
    if need(&line) <= room {
        return line;
    }
    for entry in &mut line.entries {
        entry.word = short(&entry.word).to_owned();
    }
    for act in leave {
        if need(&line) <= room {
            break;
        }
        line.entries.retain(|e| e.act != *act || e.chosen);
    }
    line
}

/// The key that an entry of the second line shows; a priority and hibernate
/// have none.
fn second_key(act: Act) -> &'static str {
    let act = match act {
        Act::SortCpu => Act::Freeze,
        Act::Collapse => Act::Halt,
        Act::Expand => Act::Strike,
        Act::Settings => Act::Priority,
        act => act,
    };
    KEYS.iter().find(|k| k.act == act).map_or("", |k| k.bar)
}

/// The key code that does an entry.
fn code(act: Act) -> Option<u8> {
    match act {
        Act::Slow => Some(keys::F10),
        Act::SortCpu => keys::code(Act::Freeze),
        Act::Collapse => keys::code(Act::Halt),
        Act::Expand => keys::code(Act::Strike),
        Act::Settings => keys::code(Act::Priority),
        act => keys::code(act),
    }
}

impl Snapshot {
    /// What the first line calls a key now; None where it would do nothing.
    fn word(&self, act: Act) -> Option<String> {
        let v = &self.view;
        let window = v.window.as_ref();
        let over = v.help.is_some() || v.page.is_some() || v.settings.is_some();
        let word = match act {
            Act::Help => "Help",
            Act::Quit => "Quit",
            _ if v.confirm.is_some() => return None,
            Act::Back if over => "Back",
            _ if over => return None,
            Act::Back if v.editing => "Clear",
            Act::Details if v.editing => "Keep",
            _ if v.editing => return None,
            Act::Longer => return Some(v.delay.to_string()),
            // The runs of a count: Enter opens one, Esc goes back from it.
            Act::Back if window.is_some() => "Back",
            Act::Details if window.is_some_and(|w| !w.open) => "Details",
            _ if window.is_some() => return None,
            // An open second line has them first.
            Act::Back if v.menu.is_some() => "Back",
            Act::Details if self.levels().is_some() => "Set",
            Act::Details if v.menu.is_some() => "Run",
            // The list of colours, which only the panels have.
            Act::Back if self.board().is_some_and(Board::picks) => "Undo",
            Act::Details if self.board().is_some_and(Board::picks) => "Keep",
            Act::Back if v.detail.is_some() => "Back",
            Act::Details if v.detail.is_none() && v.selected.is_some() => "Details",
            Act::Actions => {
                v.selected.as_ref()?;
                "Actions"
            }
            _ if v.detail.is_some() => return None,
            Act::Priority if !self.holds_keys() => self.pause_word(),
            Act::Search => "Search",
            Act::View => "View",
            Act::Reload if v.accounts.on() => "Reload",
            Act::Admin => "Admin",
            _ => return None,
        };
        Some(word.into())
    }

    /// The first line of both views: each key that does something now, with
    /// what it does, as it fits the screen.
    pub(super) fn first_line(&self) -> First {
        if let Some(window) = self.hold_window() {
            return First::Says(window.foot);
        }
        if self.view.form.is_some() {
            return First::Says("Enter Save  Esc Cancel".into());
        }
        let entry = |&act: &Act| {
            let key = match act {
                Act::Longer => DELAY,
                act => KEYS.iter().find(|k| k.act == act)?.bar,
            };
            Some(Entry {
                act,
                key,
                word: self.word(act)?,
                // As an entry of the second line that can't be used.
                usable: act != Act::Actions || self.view.actions,
                chosen: false,
            })
        };
        let line = Line {
            entries: FIRST.iter().filter_map(entry).collect(),
            ..Line::default()
        };
        let room = usize::from(self.size.0).saturating_sub(1);
        First::Entries(fit(line, room, &LEAVE))
    }

    /// The open second line of both views: what can be done to the selected
    /// row, how the table is shown, or the priorities to choose from.
    pub(super) fn second_line(&self) -> Option<Line> {
        let menu = self.view.menu.as_ref()?;
        let width = usize::from(self.size.0).saturating_sub(1);
        let (title, (words, chosen)) = match self.levels() {
            Some(levels) if width > 40 => ("Priority", levels),
            Some(levels) => ("", levels),
            None => ("", (self.actions(), menu.chosen())),
        };
        let entry = |(act, word): (Act, String)| Entry {
            act,
            key: second_key(act),
            word,
            usable: self.usable(act).is_ok(),
            chosen: act == chosen,
        };
        let line = Line {
            title,
            entries: words.into_iter().map(entry).collect(),
            ..Line::default()
        };
        // Short words before the name of the row goes, and the name before an
        // entry; a long one is cut, so that the entries stand still from row
        // to row.
        let subject = self.subject();
        let name = subject.chars().count().min(16) + 1;
        let named = fit(line.clone(), width.saturating_sub(name), &LAST);
        let mut line = match named.entries.len() == line.entries.len() {
            true => named,
            false => fit(line, width, &LAST),
        };
        let left = width.saturating_sub(need(&line) + 1);
        // The first letter of a name says nothing.
        if !subject.is_empty() && left >= subject.chars().count().min(14) {
            line.subject = subject.chars().take(left).collect();
        }
        Some(line)
    }

    /// A click on an entry does what its key does. Whether that ends the
    /// view.
    pub(super) fn press(&mut self, act: Act, logs: &Path) -> bool {
        // A priority has no key of its own.
        if let Act::Level(level) = act {
            self.view.said = None;
            self.set_level(level);
            return false;
        }
        if act == Act::Hibernate {
            self.view.said = None;
            self.run_item(act);
            return false;
        }
        code(act).is_some_and(|code| self.handle(code, logs))
    }
}

#[cfg(test)]
#[path = "menu_tests.rs"]
mod tests;
