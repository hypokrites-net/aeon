// SPDX-License-Identifier: BSD-3-Clause
//! The key bar on the last row: each key, then what it does now in reverse
//! video. A narrow screen leaves out whole keys, never Help and Quit.
use super::{
    Snapshot, jobs,
    keys::{self, Act, KEYS},
};

/// Rows below which the table needs every one of them.
const LEAST: u16 = 8;
const ON: &str = "\x1b[7m";
const OFF: &str = "\x1b[27m";

/// What a narrow screen leaves out, first to last.
const DROPPED: [Act; 6] = [
    Act::Fold,
    Act::Sort,
    Act::Search,
    Act::FoldAll,
    Act::Details,
    Act::Back,
];

impl Snapshot {
    pub(super) fn has_bar(&self) -> bool {
        self.size.0 > 0 && self.size.1 >= LEAST
    }

    /// The rows above the bar.
    pub(super) fn rows(&self) -> u16 {
        self.size.1 - u16::from(self.has_bar())
    }
}

/// The bar for `rows`, the table as it is shown now.
pub(super) fn bar(s: &Snapshot, rows: &[jobs::Row]) -> String {
    let shown = |k: &keys::Key| Some((k.act, k.bar, keys::label(s, k.act, rows)?));
    let mut items: Vec<_> = KEYS.iter().filter_map(shown).collect();
    let width = super::panes::width(s.size);
    // With room around the words where it fits.
    let cells = |items: &[(Act, &str, String)], room: usize| -> usize {
        let one = |(_, key, label): &(Act, &str, String)| key.len() + label.len() + 1 + room;
        items.iter().map(one).sum()
    };
    let mut drop = DROPPED.iter();
    while cells(&items, 0) > width {
        let Some(act) = drop.next() else { break };
        items.retain(|(a, ..)| a != act);
    }
    let room = if cells(&items, 2) <= width { " " } else { "" };
    items
        .iter()
        .map(|(_, key, label)| format!("{key}{ON}{room}{label} {OFF}{room}"))
        .collect()
}
