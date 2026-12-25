// SPDX-License-Identifier: BSD-3-Clause
//! The key bars on the last rows: each key, then what it does now on a bright
//! ground. A second one, over it and in grey, holds what can be done to the
//! selected row, or how the table is shown. A narrow screen shortens the words first and only then
//! leaves out whole keys, never Help and Quit.
use super::{
    Snapshot,
    keys::{self, Act, KEYS},
    label, panes,
};
use crate::run::acts::Level;
use std::ops::Range;

/// Rows below which the table needs every one of them.
const LEAST: u16 = 8;
const ON: &str = "\x1b[7m";
const OFF: &str = "\x1b[27m";

/// What a narrow screen leaves out, first to last.
const DROPPED: [Act; 7] = [
    Act::Reload,
    Act::View,
    Act::Search,
    Act::Details,
    Act::Back,
    Act::Actions,
    Act::Priority,
];
/// The same of a second bar, but never the item that is highlighted.
const LAST: [Act; 13] = [
    Act::Settings,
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
}

struct Item {
    act: Act,
    key: &'static str,
    label: String,
}

/// The word for a narrow screen.
fn short(label: &str) -> &str {
    match label {
        "Actions" => "Act",
        "Search" => "Find",
        "Sort by CPU: on" => "CPU:on",
        "Sort by CPU: off" => "CPU:off",
        "Collapse" => "Fold",
        "Expand tree" => "Open",
        "Settings" => "Set",
        "Freeze" => "Frz",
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

/// The items as they fit: with room around the words, without, with short
/// words, then without some items. True when there is room; `edge` is what
/// an item takes beside its key and word.
fn fit(
    mut items: Vec<Item>,
    width: usize,
    edge: [usize; 2],
    dropped: impl Iterator<Item = Act>,
) -> (Vec<Item>, bool) {
    let cells = |items: &[Item], edge: usize| -> usize {
        let one = |i: &Item| i.key.len() + i.label.len() + edge;
        items.iter().map(one).sum()
    };
    let [roomy, tight] = edge;
    if cells(&items, roomy) <= width {
        return (items, true);
    }
    if cells(&items, tight) > width {
        for item in &mut items {
            item.label = short(&item.label).to_owned();
        }
    }
    for act in dropped {
        if cells(&items, tight) <= width {
            break;
        }
        items.retain(|i| i.act != act);
    }
    (items, false)
}

/// The bar as it is now.
pub(super) fn bar(s: &Snapshot) -> Line {
    let width = panes::width(s.size);
    if s.view.form.is_some() {
        return Line::plain("Enter Save  Esc Cancel", width);
    }
    let shown = |k: &keys::Key| {
        Some(Item {
            act: k.act,
            key: k.bar,
            label: keys::label(s, k.act)?,
        })
    };
    let items = KEYS.iter().filter_map(shown).collect();
    let (items, roomy) = fit(items, width, [3, 1], DROPPED.into_iter());
    let room = if roomy { " " } else { "" };
    let mut line = Line::default();
    let mut at = 0;
    for i in items {
        let cells = i.key.len() + room.len() + i.label.len() + 1;
        line.spans.push((i.act, at..at + cells));
        at += cells + room.len();
        let (key, label) = (i.key, i.label);
        line.text
            .push_str(&match i.act == Act::Actions && !s.view.actions {
                // As an item of the second bar that can't be used.
                true => format!("\x1b[2m{key}{room}{label} \x1b[22m{room}"),
                false => format!("{key}{ON}{room}{label} {OFF}{room}"),
            });
    }
    line
}

/// The second bar: what can be done to the selected row, then which that is.
/// A question or an answer takes its place until the next key.
pub(super) fn menu(s: &Snapshot) -> Line {
    let width = panes::width(s.size);
    let Some(menu) = &s.view.menu else {
        return Line::default();
    };
    if let Some(text) = s.question().or_else(|| s.view.said.clone()) {
        return Line::plain(&label(&text, width), width);
    }
    let subject = s.subject();
    let mut title = "";
    let (words, chosen) = match s.levels() {
        Some(levels) => {
            if width > 40 {
                title = "Priority ";
            }
            levels
        }
        None => (s.actions(), menu.chosen()),
    };
    let width = width - title.len();
    let item = |(act, label)| Item {
        act,
        key: menu_key(act),
        label,
    };
    let items: Vec<_> = words.into_iter().map(item).collect();
    let dropped = LAST.into_iter().filter(|act| *act != chosen);
    // Short words before the name of the row goes; a long one is cut, so that
    // the items stand still from row to row.
    let name = subject.chars().count().min(16) + 1;
    let (items, roomy) = match width > name + 24 {
        true => fit(items, width - name, [4, 2], dropped),
        false => fit(items, width, [4, 2], dropped),
    };
    let room = if roomy { " " } else { "" };
    let mut line = Line {
        text: title.into(),
        ..Line::default()
    };
    let mut at = 0;
    for i in items {
        // The mark stands before the key: it needs no colour.
        let cells = 1 + i.key.len() + room.len() + i.label.len() + 1;
        let from = title.len() + at;
        line.spans.push((i.act, from..from + cells));
        at += cells;
        let (mark, (on, off)) = match i.act == chosen {
            true => (">", (ON, OFF)),
            false => (" ", s.view.shade.ground()),
        };
        let usable = s.usable(i.act).is_ok();
        let (key, label) = (i.key, i.label);
        line.text.push_str(&match (usable, i.act == chosen) {
            (true, true) => format!("{mark}\x1b[1m{key}{on}{room}{label} {off}\x1b[22m"),
            (true, false) => format!("{mark}{key}{on}{room}{label} {off}"),
            (false, true) => format!("{mark}\x1b[2m{key}{on}{room}{label} {off}\x1b[22m"),
            // No ground: it is no button.
            (false, false) => format!("{mark}\x1b[2m{key}{room}{label} \x1b[22m"),
        });
        if roomy {
            line.text.push(' ');
            at += 1;
        }
    }
    let left = width.saturating_sub(at + 1);
    // The first letter of a name says nothing.
    if !subject.is_empty() && left >= subject.chars().count().min(14) {
        line.text.push_str(&format!(" {}", label(&subject, left)));
    }
    line
}

/// The key code that does an item of the second bar.
pub(super) fn second_code(act: Act) -> Option<u8> {
    match act {
        Act::Slow => Some(keys::F10),
        Act::SortCpu => keys::code(Act::Freeze),
        Act::Collapse => keys::code(Act::Halt),
        Act::Expand => keys::code(Act::Strike),
        Act::Settings => keys::code(Act::Priority),
        act => keys::code(act),
    }
}

/// The key an item of the second bar shows; a priority has none.
pub(super) fn menu_key(act: Act) -> &'static str {
    let act = match act {
        Act::SortCpu => Act::Freeze,
        Act::Collapse => Act::Halt,
        Act::Expand => Act::Strike,
        Act::Settings => Act::Priority,
        act => act,
    };
    KEYS.iter().find(|k| k.act == act).map_or("", |k| k.bar)
}
