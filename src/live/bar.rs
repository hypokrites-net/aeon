// SPDX-License-Identifier: BSD-3-Clause
//! The key bars of the plain table, on its last rows: each key, then what it
//! does now on a bright ground. A second one, over it and in grey, holds what
//! can be done to the selected row, or how the table is shown. Which entries
//! they have, and which of them a narrow screen leaves out, says `menu`, for
//! the panels too: here is only how they look.
use super::{
    Snapshot,
    keys::Act,
    label,
    menu::{Entry, First},
    panes,
};
use std::ops::Range;

/// Rows below which the table needs every one of them.
const LEAST: u16 = 8;
const ON: &str = "\x1b[7m";
const OFF: &str = "\x1b[27m";

/// The colours the terminal surely has, for the grey of the second bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Shade {
    /// None: the second bar looks like the first.
    #[default]
    Plain,
    Sixteen,
    Many,
}

impl Shade {
    pub fn of(var: impl Fn(&str) -> Option<String>, windows: bool) -> Self {
        let set = |name: &str| var(name).filter(|v| !v.is_empty());
        let term = set("TERM").unwrap_or_default();
        if set("NO_COLOR").is_some() || term == "dumb" || term.starts_with("vt") {
            return Shade::Plain;
        }
        let known = ["WT_SESSION", "COLORTERM"];
        if windows || term.contains("256color") || known.into_iter().any(|n| set(n).is_some()) {
            return Shade::Many;
        }
        match term.is_empty() {
            true => Shade::Plain,
            false => Shade::Sixteen,
        }
    }

    /// What the letter of a word that is its key stands between: the colour
    /// that the panels have for it, else a line under it.
    pub fn letter(self) -> (&'static str, &'static str) {
        match self {
            Shade::Plain => ("\x1b[1;4m", "\x1b[22;24m"),
            Shade::Sixteen => ("\x1b[1;91m", "\x1b[22;39m"),
            Shade::Many => ("\x1b[1;38;5;167m", "\x1b[22;39m"),
        }
    }

    /// What a word of the second bar stands between: a light grey ground
    /// under black, or of 16 colours the dark grey under white.
    fn ground(self) -> (&'static str, &'static str) {
        match self {
            Shade::Plain => (ON, OFF),
            Shade::Sixteen => ("\x1b[97;100m", "\x1b[39;49m"),
            Shade::Many => ("\x1b[38;5;16;48;5;248m", "\x1b[39;49m"),
        }
    }
}

impl Snapshot {
    pub(super) fn has_bar(&self) -> bool {
        self.size.0 > 0 && self.size.1 >= LEAST
    }

    /// The second bar shows: also on a screen too short for the first.
    pub(super) fn has_menu(&self) -> bool {
        self.view.menu.is_some() && self.size.0 > 0 && self.size.1 > 1
    }

    /// The rows above the bars.
    pub(super) fn rows(&self) -> u16 {
        self.size.1 - u16::from(self.has_bar()) - u16::from(self.has_menu())
    }
}

/// A bar as it is written, and the cells each item stands in.
#[derive(Default)]
pub(super) struct Line {
    pub text: String,
    pub(super) spans: Vec<(Act, Range<usize>)>,
}

impl Line {
    /// The item in this column, counted from 1.
    pub fn at(&self, x: u16) -> Option<Act> {
        let x = usize::from(x).checked_sub(1)?;
        let found = self.spans.iter().find(|(_, cells)| cells.contains(&x));
        found.map(|(act, _)| *act)
    }

    fn plain(text: &str, width: usize) -> Self {
        Self {
            text: text.chars().take(width).collect(),
            spans: Vec::new(),
        }
    }

    /// An entry stands in these cells, its key from the cell `key` on: a
    /// click there does what the entry says of each cell.
    fn span(&mut self, entry: &Entry, key: usize, cells: Range<usize>) {
        for cell in cells {
            let Some(act) = entry.at(cell.saturating_sub(key)) else {
                continue;
            };
            match self.spans.last_mut() {
                Some((last, range)) if *last == act && range.end == cell => range.end += 1,
                _ => self.spans.push((act, cell..cell + 1)),
            }
        }
    }
}

/// The bar as it is now.
pub(super) fn bar(s: &Snapshot) -> Line {
    let width = panes::width(s.size);
    let entries = match s.first_line() {
        First::Says(text) => return Line::plain(&text, width),
        First::Entries(line) => line.entries,
    };
    // Only Help and Quit on a tiny screen have no room around the words.
    let cells = |e: &Entry| e.key.len() + e.word.len() + 3;
    let roomy = entries.iter().map(cells).sum::<usize>() <= width;
    let room = if roomy { " " } else { "" };
    let mut line = Line::default();
    let mut at = 0;
    for entry in &entries {
        let cells = entry.key.len() + room.len() + entry.word.len() + 1;
        line.span(entry, at, at..at + cells);
        at += cells + room.len();
        let (key, word) = (entry.key, &entry.word);
        line.text.push_str(&match entry.usable {
            // As an entry of the second bar that can't be used.
            false => format!("\x1b[2m{key}{room}{word} \x1b[22m{room}"),
            true => format!("{key}{ON}{room}{word} {OFF}{room}"),
        });
    }
    line
}

/// The second bar: what can be done to the selected row, then which that is.
/// A question or an answer takes its place until the next key.
pub(super) fn menu(s: &Snapshot) -> Line {
    let width = panes::width(s.size);
    let Some(second) = s.second_line() else {
        return Line::default();
    };
    if let Some(text) = s.question().or_else(|| s.view.said.clone()) {
        return Line::plain(&label(&text, width), width);
    }
    let title = match second.title {
        "" => String::new(),
        title => format!("{title} "),
    };
    let room = if second.roomy { " " } else { "" };
    let mut at = title.len();
    let mut line = Line {
        text: title,
        ..Line::default()
    };
    for entry in &second.entries {
        // The mark stands before the key: it needs no colour.
        let cells = 1 + entry.key.len() + room.len() + entry.word.len() + 1;
        line.span(entry, at + 1, at..at + cells);
        at += cells + room.len();
        let (mark, (on, off)) = match entry.chosen {
            true => (">", (ON, OFF)),
            false => (" ", s.view.shade.ground()),
        };
        let (key, word) = (entry.key, &entry.word);
        line.text.push_str(&match (entry.usable, entry.chosen) {
            (true, true) => format!("{mark}\x1b[1m{key}{on}{room}{word} {off}\x1b[22m{room}"),
            (true, false) => format!("{mark}{key}{on}{room}{word} {off}{room}"),
            (false, true) => format!("{mark}\x1b[2m{key}{on}{room}{word} {off}\x1b[22m{room}"),
            // No ground: it is no button.
            (false, false) => format!("{mark}\x1b[2m{key}{room}{word} \x1b[22m{room}"),
        });
    }
    if !second.subject.is_empty() {
        let name = label(&second.subject, second.subject.len());
        line.text.push_str(&format!(" {name}"));
    }
    line
}
