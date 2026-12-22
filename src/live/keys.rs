// SPDX-License-Identifier: BSD-3-Clause
//! The keys of the view: one table says what each does, and the key bar, the
//! help and the view itself all read it.
use super::{
    Snapshot,
    jobs::{self, Pick},
};
use std::collections::BTreeSet;

#[derive(Default, Debug)]
pub(super) enum Sort {
    #[default]
    Cpu,
    Memory,
    Context,
}

impl Sort {
    fn name(&self) -> &'static str {
        match self {
            Sort::Cpu => "CPU",
            Sort::Memory => "memory",
            Sort::Context => "context",
        }
    }
}

#[derive(Default)]
pub(super) struct View {
    pub selected: Option<Pick>,
    pub sort: Sort,
    pub filter: String,
    pub editing: bool,
    /// Providers whose rows are folded into their own.
    pub folded: BTreeSet<String>,
    pub follow: bool,
    pub detail: Option<Vec<String>>,
    pub detail_state: Option<String>,
    /// The first line of the help shown, while it is open.
    pub help: Option<usize>,
    /// The terminal shows characters beyond ASCII.
    pub unicode: bool,
}

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Help,
    Search,
    FoldAll,
    Sort,
    Details,
    Fold,
    Back,
    Quit,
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

const ENTER: u8 = 13;
pub(super) const ESC: u8 = 27;
const CTRL_C: u8 = 3;

/// In the order of the bar.
#[rustfmt::skip]
pub(super) const KEYS: [Key; 18] = [
    key(Act::Help, &[F0 + 1, b'?', b'h'], "F1", "F1 ? h", "this list; again to close it"),
    key(Act::Search, &[F0 + 3, b'/'], "F3", "F3 /", "only providers with the typed text; Enter keeps, Esc clears"),
    key(Act::FoldAll, &[F0 + 5, b'p'], "F5", "F5 p", "collapse every provider, or expand all"),
    key(Act::Sort, &[F0 + 6, b's'], "F6", "F6 s", "sort by CPU, memory, then context"),
    key(Act::Details, &[ENTER, 10], "Enter", "Enter", "details of the selected row; again to go back"),
    key(Act::Fold, b" ", "Space", "Space", "collapse or expand the provider of the selected row"),
    key(Act::Back, &[ESC], "Esc", "Esc", "back from the details or this list"),
    key(Act::Quit, &[F0 + 10, b'q', b'Q', CTRL_C], "F10", "F10 q Ctrl-C", "quit"),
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
];

fn act(code: u8) -> Option<Act> {
    let found = KEYS.iter().find(|k| k.codes.contains(&code));
    found.map(|k| k.act)
}

/// What the bar calls a key now; None where it would do nothing.
pub(super) fn label(s: &Snapshot, act: Act, rows: &[jobs::Row]) -> Option<String> {
    let v = &s.view;
    let folds = |r: &&jobs::Row| r.level == 0 && r.children;
    let picked = || rows.iter().find(|r| Some(&r.pick) == v.selected.as_ref());
    let label = match act {
        Act::Help => "Help".into(),
        Act::Quit => "Quit".into(),
        Act::Back if v.help.is_some() || v.detail.is_some() => "Back".into(),
        Act::Back if v.editing => "Clear".into(),
        Act::Details if v.editing && v.help.is_none() => "Keep".into(),
        _ if v.help.is_some() || v.detail.is_some() || v.editing => return None,
        Act::Search => "Search".into(),
        Act::Sort => format!("Sort {}", v.sort.name()),
        Act::Details => picked().map(|_| "Details".into())?,
        Act::Fold => {
            let provider = picked()?.pick.provider();
            let row = rows.iter().filter(folds);
            row.map(|r| r.pick.provider()).find(|p| *p == provider)?;
            let folded = v.folded.contains(provider);
            if folded { "Unfold" } else { "Fold" }.into()
        }
        Act::FoldAll => {
            rows.iter().find(folds)?;
            let all = all_folded(s, rows);
            if all { "Expand all" } else { "Collapse all" }.into()
        }
        _ => return None,
    };
    Some(label)
}

fn all_folded(s: &Snapshot, rows: &[jobs::Row]) -> bool {
    rows.iter()
        .filter(|r| r.level == 0 && r.children)
        .all(|r| s.view.folded.contains(r.pick.provider()))
}

/// The keys as the help shows them.
pub(super) fn help() -> Vec<String> {
    let mut lines = vec!["Aeon keys".to_owned()];
    lines.extend(KEYS.iter().map(|k| format!("{:<13}{}", k.names, k.help)));
    lines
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
}

// ASCII Ctrl-P and Ctrl-N also navigate without inserting letters in a filter.
const UP: u8 = 16;
const DOWN: u8 = 14;
const HOME: u8 = 1;
const END: u8 = 5;
const PAGE_UP: u8 = 2;
const PAGE_DOWN: u8 = 6;
// Above ASCII, which the decoder lets nothing typed through.
const LEFT: u8 = 0x80;
const RIGHT: u8 = 0x81;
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
            (Start, b'A') => UP,
            (Start, b'B') => DOWN,
            (Start, b'C') => RIGHT,
            (Start, b'D') => LEFT,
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

impl Snapshot {
    pub(super) fn reconcile(&mut self) {
        let picks = self.picks();
        let gone = match &self.view.selected {
            Some(pick) => !picks.contains(pick),
            None => !picks.is_empty(),
        };
        if gone {
            // What ended or was folded leaves the selection on its provider.
            let old = self.view.selected.take();
            let provider = old.map(|pick| Pick::Provider(pick.provider().to_owned()));
            self.view.selected = provider
                .filter(|p| picks.contains(p))
                .or_else(|| picks.first().cloned());
            self.view.detail = None;
            self.view.follow = true;
            self.offset = 0;
        }
    }

    /// Whether the key ends the view.
    pub(super) fn handle(&mut self, code: u8, logs: &std::path::Path) -> bool {
        // While a filter is typed only keys that type nothing keep a meaning.
        let typed = self.view.editing && self.view.help.is_none() && code < LEFT && code != CTRL_C;
        let act = act(code).filter(|_| !typed);
        match act {
            Some(Act::Quit) => return true,
            Some(Act::Help) => {
                self.view.help = match self.view.help {
                    Some(_) => None,
                    None => Some(0),
                };
                return false;
            }
            _ => {}
        }
        if let Some(at) = self.view.help {
            let last = help().len() - 1;
            self.view.help = match act {
                Some(Act::Back | Act::Details) => None,
                Some(Act::Up | Act::LineUp) => Some(at.saturating_sub(1)),
                Some(Act::Down | Act::LineDown) => Some((at + 1).min(last)),
                _ => Some(at),
            };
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
        }
        false
    }

    /// Every row that can be selected, in screen order.
    pub(super) fn picks(&self) -> Vec<Pick> {
        jobs::table(self).1.into_iter().map(|r| r.pick).collect()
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
        let v = &mut self.view;
        match act {
            Act::Search => {
                v.filter.clear();
                self.offset = 0;
                v.follow = true;
                v.editing = true;
                v.detail = None;
                self.reconcile();
            }
            Act::Sort => {
                v.sort = match v.sort {
                    Sort::Cpu => Sort::Memory,
                    Sort::Memory => Sort::Context,
                    Sort::Context => Sort::Cpu,
                };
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
            Act::Fold | Act::FoldAll | Act::Left | Act::Right if v.detail.is_none() => {
                self.fold(act)
            }
            Act::LineDown | Act::LineUp => {
                v.follow = false;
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
        let rows = jobs::table(self).1;
        let at = |r: &jobs::Row| Some(&r.pick) == self.view.selected.as_ref();
        let Some(i) = rows.iter().position(at) else {
            return;
        };
        let name = rows[i].pick.provider().to_owned();
        let own = rows[..=i].iter().rposition(|r| r.level == 0).unwrap_or(i);
        let all = all_folded(self, &rows);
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
            frame.starts_with("Codex #7\r\nState active\r\nCPU 25.0%\r\nContext 23/100 23%"),
            "{frame}"
        );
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
            (b'/', [b"\x1bOR", b"\x1b[13~", b"\x1b[[C"]),
            (b'p', [b"\x1b[15~", b"\x1b[15~", b"\x1b[[E"]),
            (b's', [b"\x1b[17~", b"\x1b[17~", b"\x1b[17~"]),
            (b'q', [b"\x1b[21~", b"\x1b[21~", b"\x1b[21~"]),
        ] {
            for bytes in sent {
                let code = codes(bytes);
                assert_eq!(code.len(), 1, "{bytes:?}");
                assert_eq!(act(code[0]), act(letter), "{bytes:?}");
                assert!(act(letter).is_some());
            }
        }
        // F2, F4, F7 to F9, F11 and F12 are known and do nothing.
        for bytes in [
            b"\x1bOQ".as_slice(),
            b"\x1bOS",
            b"\x1b[18~",
            b"\x1b[19~",
            b"\x1b[20~",
            b"\x1b[23~",
            b"\x1b[24~",
        ] {
            assert_eq!(act(codes(bytes)[0]), None, "{bytes:?}");
        }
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
                let rows = jobs::table(s).1;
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
        assert!(matches!(pick(&s), Pick::Model(p, _) if p == claude));
        // In a detail they fold nothing.
        s.view.selected = Some(own);
        send(&mut s, b"\r \x1b[D\x1b[15~");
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
        send(&mut s, b" \x1b[D\x1b[15~");
        assert!(!s.view.folded.contains(idle));
        assert!(!shown(&s).last().unwrap().contains("Space"));
        // F5 folded the others: all are, so it opens all.
        assert_eq!(s.view.folded.len(), 4, "{:?}", s.view.folded);
        assert!(shown(&s).last().unwrap().contains("F5[ Expand all ]"));
        send(&mut s, b"p");
        assert!(s.view.folded.is_empty());
        assert!(shown(&s).last().unwrap().contains("F5[ Collapse all ]"));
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
        let bar = |s: &mut Snapshot, width| {
            s.size = (width, 24);
            s.reconcile();
            let rows = shown(s);
            assert_eq!(rows.len(), 24);
            let bar = rows.last().unwrap().clone();
            assert!(bar.replace(['[', ']'], "").chars().count() < usize::from(width));
            bar
        };
        for (width, expected) in [
            (
                150,
                "F1[ Help ] F3[ Search ] F5[ Collapse all ] F6[ Sort CPU ] \
                 Enter[ Details ] Space[ Fold ] F10[ Quit ] ",
            ),
            (
                80,
                "F1[Help ]F3[Search ]F5[Collapse all ]F6[Sort CPU ]\
                 Enter[Details ]Space[Fold ]F10[Quit ]",
            ),
            (
                60,
                "F1[Help ]F3[Search ]F5[Collapse all ]Enter[Details ]F10[Quit ]",
            ),
            (30, "F1[Help ]Enter[Details ]F10[Quit ]"),
            (17, "F1[Help ]F10[Quit ]"),
        ] {
            assert_eq!(bar(&mut s, width), expected, "{width}");
        }
        send(&mut s, b"ss");
        assert!(bar(&mut s, 150).contains("F6[ Sort context ]"));
        send(&mut s, b" ");
        assert!(bar(&mut s, 150).contains("Space[ Unfold ]"));
        // What a key does depends on where the view is.
        send(&mut s, b"\r");
        let back = "F1[ Help ] Esc[ Back ] F10[ Quit ] ";
        assert_eq!(bar(&mut s, 150), back);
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
        assert!(render(&s).0.contains("scroll one line up"));
        assert!(!s.handle(b' ', Path::new("")) && s.view.folded.is_empty());
    }
}
