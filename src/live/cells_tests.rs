// SPDX-License-Identifier: BSD-3-Clause
//! The frames go to a terminal of the tests that keeps cells and knows
//! nothing of how a frame is read: it counts characters, moves, erases and
//! styles by itself. What it shows after the changes of a frame is held
//! against what a terminal shows that got the whole frame as it is.
use super::super::{keys, render, screen::FrameDiff, tests::agents_fixture};
use super::*;
use std::collections::BTreeSet;
use std::io;

/// How the terminal of the tests writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Look {
    /// The marks that are on, by their codes.
    on: BTreeSet<u8>,
    /// The codes of the colours; none: the terminal's own.
    text: Vec<u8>,
    ground: Vec<u8>,
}

impl Look {
    fn take(&mut self, codes: &str) {
        let number = |c: &str| if c.is_empty() { 0 } else { c.parse().unwrap() };
        let codes: Vec<u8> = codes.split(';').map(number).collect();
        let mut i = 0;
        while i < codes.len() {
            let code = codes[i];
            match code {
                0 => *self = Self::default(),
                1..=5 | 7..=9 => {
                    self.on.insert(code);
                }
                22 => self.on.retain(|on| *on > 2),
                23..=25 | 27..=29 => {
                    self.on.remove(&(code - 20));
                }
                30..=37 | 90..=97 => self.text = vec![code],
                40..=47 | 100..=107 => self.ground = vec![code],
                39 => self.text.clear(),
                49 => self.ground.clear(),
                38 | 48 => {
                    let n = if codes[i + 1] == 5 { 3 } else { 5 };
                    let colour = codes[i + 1..i + n].to_vec();
                    match code {
                        38 => self.text = colour,
                        _ => self.ground = colour,
                    }
                    i += n - 1;
                }
                _ => panic!("the terminal of the tests does not know the code {code}"),
            }
            i += 1;
        }
    }
}

/// A cell as the terminal of the tests keeps it. A blank one has a space, the
/// second cell of a wide character has nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
    text: String,
    look: Look,
    wide: bool,
}

impl Shown {
    fn empty() -> Self {
        Self {
            text: " ".into(),
            look: Look::default(),
            wide: false,
        }
    }

    fn blank(&self) -> bool {
        *self == Self::empty()
    }
}

/// The terminal of the tests. It fails where a row would wrap or the screen
/// would scroll, at a move to a place it does not have, and at whatever a
/// drawing has no use for: clearing the screen is one of that. Told not to
/// wrap, it keeps on its last cell what comes after the end of a row.
pub(in crate::live) struct Term {
    w: usize,
    h: usize,
    cells: Vec<Shown>,
    at: (usize, usize),
    /// The last cell of the row was written: one more would go to the next.
    edge: bool,
    /// It was told not to go to the next row.
    unwrapped: bool,
    /// The character that a mark joins: the one written last, until the
    /// cursor is moved.
    joins: Option<usize>,
    look: Look,
    /// The cells a character takes on this terminal, and whether that is
    /// otherwise than the view counts.
    width: fn(char) -> usize,
    otherwise: bool,
    /// Since [`Term::watch`]: the cells that got a character, the cells that
    /// became blank, and where a row was erased from.
    written: BTreeSet<(usize, usize)>,
    emptied: Vec<(usize, usize)>,
    erased: Vec<(usize, usize)>,
    /// An update is under way, and how many there were.
    open: bool,
    updates: usize,
}

impl Term {
    pub(in crate::live) fn new((w, h): (usize, usize), width: fn(char) -> usize) -> Self {
        Self {
            w,
            h,
            cells: vec![Shown::empty(); w * h],
            at: (0, 0),
            edge: false,
            unwrapped: false,
            joins: None,
            look: Look::default(),
            width,
            otherwise: false,
            written: BTreeSet::new(),
            emptied: Vec::new(),
            erased: Vec::new(),
            open: false,
            updates: 0,
        }
    }

    /// One that counts otherwise than the view.
    fn odd(size: (usize, usize)) -> Self {
        Self {
            otherwise: true,
            ..Self::new(size, odd)
        }
    }

    /// One like this that got the whole frame as it is, from its first cell
    /// on. Where it counts otherwise, a row may be longer than the screen is
    /// wide: what it has beyond its end stays on its last cell.
    fn full(&self, frame: &str) -> Self {
        let mut term = Self {
            otherwise: self.otherwise,
            ..Self::new((self.w, self.h), self.width)
        };
        term.feed("\x1b[H");
        term.unwrapped = self.otherwise;
        term.feed(frame);
        term.unwrapped = false;
        term
    }

    /// Something in every cell, as after another program or another size.
    fn litter(&mut self) {
        for (i, cell) in self.cells.iter_mut().enumerate() {
            cell.text = ["#", "@", "%"][i % 3].into();
            cell.look.take(["7", "0;41", "1;38;5;9"][i % 3]);
            cell.wide = false;
        }
    }

    fn watch(&mut self) {
        self.written.clear();
        self.emptied.clear();
        self.erased.clear();
    }

    pub(in crate::live) fn rows(&self) -> Vec<String> {
        let row = |cells: &[Shown]| cells.iter().map(|c| c.text.as_str()).collect();
        self.cells.chunks(self.w.max(1)).map(row).collect()
    }

    /// The other half of a wide character goes with the half that is lost,
    /// unless it is one of the cells `over` that get something new anyway.
    fn part(&mut self, x: usize, y: usize, over: std::ops::Range<usize>) {
        let i = y * self.w + x;
        let other = match &self.cells[i] {
            cell if cell.wide => x + 1,
            cell if cell.text.is_empty() => x - 1,
            _ => return,
        };
        if !over.contains(&other) {
            self.cells[y * self.w + other] = Shown::empty();
            self.emptied.push((other, y));
        }
    }

    fn put(&mut self, c: char) {
        let (mut x, y) = self.at;
        let mut n = (self.width)(c);
        if n == 0 {
            // It joins the character before it.
            if let Some(i) = self.joins {
                self.cells[i].text.push(c);
            }
            return;
        }
        if self.unwrapped && x + n > self.w {
            // What has no room stays on the last cell.
            (x, n) = (self.w - 1, 1);
        }
        assert!(!self.edge, "{c:?} after the last cell of row {y}: it wraps");
        assert!(x + n <= self.w, "{c:?} over the edge of row {y}");
        for k in 0..n {
            self.part(x + k, y, x..x + n);
        }
        let i = y * self.w + x;
        self.joins = Some(i);
        let was = self.cells[i].blank();
        self.cells[i] = Shown {
            text: c.into(),
            look: self.look.clone(),
            wide: n == 2,
        };
        if self.cells[i].blank() && !was {
            self.emptied.push((x, y));
        }
        self.written.insert((x, y));
        if n == 2 {
            self.cells[i + 1] = Shown {
                text: String::new(),
                look: self.look.clone(),
                wide: false,
            };
            self.written.insert((x + 1, y));
        }
        self.at.0 = (x + n).min(self.w - 1);
        self.edge = !self.unwrapped && x + n == self.w;
    }

    /// From the cursor to the end of the row, in the ground that is set.
    fn erase(&mut self) {
        let (x, y) = self.at;
        self.erased.push((x, y));
        self.joins = None;
        self.part(x, y, x..self.w);
        for x in x..self.w {
            let i = y * self.w + x;
            let was = self.cells[i].blank();
            self.cells[i] = Shown::empty();
            self.cells[i].look.ground = self.look.ground.clone();
            if self.cells[i].blank() && !was {
                self.emptied.push((x, y));
            }
        }
    }

    pub(in crate::live) fn feed(&mut self, bytes: &str) {
        let mut chars = bytes.chars();
        while let Some(c) = chars.next() {
            match c {
                '\r' => (self.at.0, self.edge, self.joins) = (0, false, None),
                '\n' => {
                    self.joins = None;
                    assert!(
                        self.at.1 + 1 < self.h,
                        "a new line in the last row: it scrolls"
                    );
                    self.at.1 += 1;
                }
                '\x1b' => {
                    assert_eq!(chars.next(), Some('['), "an escape that is no CSI");
                    let rest = chars.as_str();
                    let end = rest.find(|c: char| c.is_ascii_alphabetic()).unwrap();
                    let (codes, last) = (&rest[..end], &rest[end..=end]);
                    chars = rest[end + 1..].chars();
                    let place = |code: Option<&str>, most: usize| {
                        let n = code
                            .filter(|c| !c.is_empty())
                            .map_or(1, |c| c.parse().unwrap());
                        assert!((1..=most).contains(&n), "a move to {n} of {most}");
                        n - 1
                    };
                    match (codes, last) {
                        ("?2026", "h") => {
                            assert!(!self.open, "an update in an update");
                            self.open = true;
                            self.updates += 1;
                        }
                        ("?2026", "l") => {
                            assert!(self.open, "the end of no update");
                            assert!(!self.unwrapped, "left without the wrap at a row's end");
                            self.open = false;
                        }
                        ("?7", "l") => (self.unwrapped, self.edge) = (true, false),
                        ("?7", "h") => self.unwrapped = false,
                        (_, "H") => {
                            let mut codes = codes.split(';');
                            let y = place(codes.next(), self.h);
                            self.at = (place(codes.next(), self.w), y);
                            (self.edge, self.joins) = (false, None);
                        }
                        (_, "G") => {
                            self.at.0 = place(Some(codes), self.w);
                            (self.edge, self.joins) = (false, None);
                        }
                        ("", "K") => self.erase(),
                        (_, "m") => self.look.take(codes),
                        _ => panic!("the terminal of the tests does not know ESC[{codes}{last}"),
                    }
                }
                c => self.put(c),
            }
        }
    }
}

/// Counts as the view does.
pub(in crate::live) fn same(c: char) -> usize {
    columns(c)
}

/// A terminal that counts otherwise: emoji take one cell, the lightning two,
/// and a mark that should join stands by itself.
fn odd(c: char) -> usize {
    match c {
        '🦀' => 1,
        '⚡' => 2,
        '\u{301}' => 1,
        c => columns(c),
    }
}

/// What a writer got: each write, and how often it was flushed.
#[derive(Default)]
struct Sink {
    writes: Vec<Vec<u8>>,
    flushes: usize,
    fails: bool,
}

impl io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.fails {
            return Err(io::Error::other("no terminal"));
        }
        self.writes.push(bytes.to_vec());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

/// Draws a frame and gives the bytes of it: one write and one flush, or none.
fn bytes(drawn: &mut FrameDiff, frame: &str, (w, h): (usize, usize)) -> String {
    let mut sink = Sink::default();
    drawn.draw(&mut sink, frame, (w as u16, h as u16)).unwrap();
    assert!(
        sink.writes.len() <= 1,
        "{} writes for a frame",
        sink.writes.len()
    );
    assert_eq!(sink.flushes, sink.writes.len());
    let bytes = String::from_utf8(sink.writes.concat()).unwrap();
    if !bytes.is_empty() {
        let inner = bytes
            .strip_prefix("\x1b[?2026h")
            .and_then(|b| b.strip_suffix("\x1b[?2026l"));
        assert!(inner.is_some_and(|b| !b.is_empty()), "{bytes:?}");
    }
    bytes
}

/// The same without the marks of the update around it.
fn inner(drawn: &mut FrameDiff, frame: &str, size: (usize, usize)) -> String {
    let bytes = bytes(drawn, frame, size);
    let inner = bytes.strip_prefix("\x1b[?2026h").unwrap_or(&bytes);
    inner
        .strip_suffix("\x1b[?2026l")
        .unwrap_or(inner)
        .to_owned()
}

/// The characters that take one cell on every terminal.
const SURE: [&str; 20] = [
    "a", "b", "x", "y", "0", "1", "8", "9", "%", " ", " ", "│", "─", "╭", "█", "▄", "⣿", "⡇", "·",
    "✓",
];
/// And those that terminals count differently: wide ones, emoji, one with a
/// joined mark, one whose form is chosen by a mark, two that are joined.
const UNSURE: [&str; 8] = [
    "日",
    "本",
    "🦀",
    "e\u{301}",
    "⚡",
    "☀\u{fe0f}",
    "👨\u{200d}👩",
    "ｆ",
];
const CODES: [&str; 26] = [
    "",
    "",
    "",
    "",
    "",
    "\x1b[0m",
    "\x1b[m",
    "\x1b[1m",
    "\x1b[2m",
    "\x1b[22m",
    "\x1b[7m",
    "\x1b[27m",
    "\x1b[1;4m",
    "\x1b[22;24m",
    "\x1b[1;91m",
    "\x1b[22;39m",
    "\x1b[1;38;5;167m",
    "\x1b[97;100m",
    "\x1b[39;49m",
    "\x1b[38;5;16;48;5;248m",
    "\x1b[0;1;38;2;80;250;123;48;2;40;42;54m",
    "\x1b[0;38;2;98;114;164;48;2;40;42;54m",
    "\x1b[0;7;2;4m",
    "\x1b[3;5;8;9m",
    "\x1b[23;25;28;29m",
    "\x1b[48;2;1;2;3m",
];

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }

    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// A piece of a made-up row: the codes before it, and its character.
type Piece = (&'static str, &'static str);

fn width(text: &str) -> usize {
    text.chars().map(columns).sum()
}

/// Made-up frames, each a few changes away from the one before.
struct Frames {
    dice: Dice,
    rows: Vec<Vec<Piece>>,
    size: (usize, usize),
    /// Of ten characters so many are unsure ones.
    wild: usize,
}

impl Frames {
    fn piece(&mut self) -> Piece {
        let text = match self.dice.below(10) < self.wild {
            true => self.dice.of(&UNSURE),
            false => self.dice.of(&SURE),
        };
        (self.dice.of(&CODES), text)
    }

    fn fits(&self, row: &[Piece]) -> bool {
        width_of(row) <= self.size.0
    }

    fn row(&mut self) -> Vec<Piece> {
        let mut row = Vec::new();
        // Many are full, some are empty.
        let most = match self.dice.below(4) {
            0 => self.dice.below(self.size.0 + 1),
            _ => self.size.0,
        };
        loop {
            let piece = self.piece();
            row.push(piece);
            if !self.fits(&row) || width_of(&row) > most {
                row.pop();
                return row;
            }
        }
    }

    fn change(&mut self) {
        let (w, h) = self.size;
        match self.dice.below(12) {
            0 => self.rows = (0..self.dice.below(h + 1)).map(|_| self.row()).collect(),
            1 if self.rows.len() < h => {
                let row = self.row();
                self.rows.push(row);
            }
            2 => {
                self.rows.pop();
            }
            n => {
                let Some(y) = (!self.rows.is_empty()).then(|| self.dice.below(self.rows.len()))
                else {
                    return;
                };
                let len = self.rows[y].len();
                match n {
                    3 => self.rows[y] = self.row(),
                    4 => self.rows[y].truncate(self.dice.below(len + 1)),
                    5 => {
                        for _ in 0..self.dice.below(w) {
                            let piece = self.piece();
                            self.rows[y].push(piece);
                        }
                    }
                    6 if len > 0 => {
                        let x = self.dice.below(len);
                        self.rows[y][x].0 = self.dice.of(&CODES);
                    }
                    // A figure that changes: some characters near each other.
                    _ if len > 0 => {
                        let x = self.dice.below(len);
                        for x in x..(x + 1 + self.dice.below(4)).min(len) {
                            if self.dice.below(3) > 0 {
                                self.rows[y][x].1 = self.piece().1;
                            }
                        }
                    }
                    _ => {}
                }
                while !self.fits(&self.rows[y]) {
                    self.rows[y].pop();
                }
            }
        }
    }

    fn text(&self) -> String {
        let row = |row: &Vec<Piece>| row.iter().flat_map(|p| [p.0, p.1]).collect::<String>();
        self.rows.iter().map(row).collect::<Vec<_>>().join("\r\n")
    }

    /// The same without the spaces at the end of a row; their codes stay,
    /// for the rows that follow. On a terminal that gives a row more cells
    /// than it has, such a space would come to stand on the last character.
    fn bare(&self) -> String {
        let row = |row: &Vec<Piece>| {
            let end = row.iter().rposition(|p| p.1 != " ").map_or(0, |x| x + 1);
            let text = row[..end].iter().flat_map(|p| [p.0, p.1]);
            text.chain(row[end..].iter().map(|p| p.0))
                .collect::<String>()
        };
        self.rows.iter().map(row).collect::<Vec<_>>().join("\r\n")
    }
}

fn width_of(row: &[Piece]) -> usize {
    row.iter().map(|p| width(p.1)).sum()
}

/// Draws the frame to the terminal and holds its screen against that of the
/// whole frame. Gives the screen before, and that of the whole frame.
fn step(term: &mut Term, drawn: &mut FrameDiff, frame: &str) -> (Vec<Shown>, Term) {
    let size = (term.w, term.h);
    let before = term.cells.clone();
    term.watch();
    let updates = term.updates;
    let bytes = bytes(drawn, frame, size);
    term.feed(&bytes);
    assert!(!term.open && term.updates - updates == usize::from(!bytes.is_empty()));
    let whole = term.full(frame);
    assert_eq!(term.rows(), whole.rows(), "after {frame:?} by {bytes:?}");
    assert!(
        term.cells == whole.cells,
        "the styles after {frame:?} by {bytes:?}"
    );
    (before, whole)
}

/// One cell on every terminal, as the tests know it.
fn sure(cell: &Shown) -> bool {
    SURE.contains(&cell.text.as_str()) && !cell.wide
}

/// No cell is blank at any time that is not blank before or after. But two:
/// a wide character has no half, so the cell beside one that is written over
/// is empty until it is written itself. And a row with a character that
/// terminals count differently, which may end on the last cell of one of
/// them, is erased before its last character is written: that one is empty
/// for a moment.
fn never_blank_between(term: &Term, before: &[Shown], whole: &Term, frame: &str) {
    for (x, y) in term.emptied.iter().copied() {
        let i = y * term.w + x;
        if before[i].blank() || whole.cells[i].blank() {
            continue;
        }
        let half = before[i].wide || before[i].text.is_empty();
        let row = &whole.cells[y * term.w..(y + 1) * term.w];
        let end = row.iter().rposition(|c| !c.blank()).map_or(0, |x| x + 1);
        let last = match end {
            0 => 0,
            end if row[end - 1].text.is_empty() => end - 2,
            end => end - 1,
        };
        let unsure = row.iter().any(|c| !sure(c));
        assert!(
            half || unsure && x >= last,
            "cell {x} of row {y} was emptied on the way to {frame:?}"
        );
    }
}

/// No cell that did not change was written: but for the few between two
/// changes that are written with them, and for what follows a character that
/// terminals count differently, which is written to the end or not at all.
fn only_changes_written(term: &Term, before: &[Shown], whole: &Term, frame: &str) {
    for y in 0..term.h {
        let at = |x: usize| y * term.w + x;
        let changed = |x: usize| before[at(x)] != whole.cells[at(x)];
        let known = (0..term.w).find(|x| !sure(&before[at(*x)]) || !sure(&whole.cells[at(*x)]));
        let known = known.unwrap_or(term.w);
        let rest = (known..term.w).any(changed);
        let erased: Vec<_> = term.erased.iter().filter(|e| e.1 == y).collect();
        assert!(erased.len() <= 1, "row {y} was erased twice for {frame:?}");
        for x in 0..term.w {
            if !term.written.contains(&(x, y)) || changed(x) {
                continue;
            }
            assert!(
                x < known || rest,
                "cell {x} of row {y} follows an unsure one that stayed, for {frame:?}"
            );
            if x >= known {
                continue;
            }
            let left = (0..x).rev().find(|x| changed(*x));
            let next = (x + 1..known).find(|x| changed(*x));
            let ends = [next, rest.then_some(known), erased.first().map(|e| e.0)];
            let right = ends.into_iter().flatten().filter(|end| *end > x).min();
            let near = left.zip(right).is_some_and(|(l, r)| r - l - 1 <= JOIN);
            assert!(near, "cell {x} of row {y} did not change, for {frame:?}");
        }
    }
}

fn made_up(seed: u64, wild: usize, turns: usize) {
    let mut dice = Dice(seed);
    let mut size = (1 + dice.below(40), 1 + dice.below(12));
    let mut frames = Frames {
        dice,
        rows: Vec::new(),
        size,
        wild,
    };
    let mut term = Term::new(size, same);
    let mut drawn = FrameDiff::default();
    for turn in 0..turns {
        let mut all = turn == 0;
        match frames.dice.below(25) {
            // Another size: what the terminal shows then is anything.
            0 => {
                size = (1 + frames.dice.below(40), 1 + frames.dice.below(12));
                frames.size = size;
                frames.rows.truncate(size.1);
                for y in 0..frames.rows.len() {
                    while !frames.fits(&frames.rows[y]) {
                        frames.rows[y].pop();
                    }
                }
                term = Term::new(size, same);
                term.litter();
                all = true;
            }
            // Back from another program.
            1 => {
                drawn = FrameDiff::default();
                term.litter();
                all = true;
            }
            _ => frames.change(),
        }
        let frame = frames.text();
        let (before, whole) = step(&mut term, &mut drawn, &frame);
        never_blank_between(&term, &before, &whole, &frame);
        if all {
            // Every cell was written or erased, whatever stood there.
            let (w, erased) = (term.w, &term.erased);
            let cleared = |x: usize, y: usize| erased.iter().any(|e| e.1 == y && e.0 <= x);
            let cells = (0..term.h).flat_map(|y| (0..w).map(move |x| (x, y)));
            let left: Vec<_> = cells
                .filter(|(x, y)| !term.written.contains(&(*x, *y)) && !cleared(*x, *y))
                .collect();
            assert!(left.is_empty(), "not drawn: {left:?} of {frame:?}");
        } else {
            only_changes_written(&term, &before, &whole, &frame);
        }
    }
}

#[test]
fn after_made_up_frames_the_screen_is_that_of_the_whole_frame() {
    for seed in 1..=60 {
        made_up(seed * 7919, 0, 120);
    }
}

#[test]
fn so_it_is_with_wide_characters_emoji_and_joined_marks() {
    for seed in 1..=60 {
        made_up(seed * 104_729, 2, 120);
    }
}

#[test]
fn a_terminal_that_counts_otherwise_shows_what_the_whole_frame_gives_it() {
    for seed in 1..=40 {
        let size = (30, 6);
        let mut frames = Frames {
            dice: Dice(seed * 15_485_863),
            rows: Vec::new(),
            size,
            wild: 2,
        };
        let mut term = Term::odd(size);
        let mut drawn = FrameDiff::default();
        for turn in 0..100 {
            if turn % 23 == 22 {
                drawn = FrameDiff::default();
                term.litter();
            }
            frames.change();
            step(&mut term, &mut drawn, &frames.bare());
        }
    }
}

#[test]
fn a_figure_that_changes_is_all_that_is_written() {
    let size = (40, 3);
    let mut drawn = FrameDiff::default();
    let frame = |cpu: &str, memory: &str| {
        format!("│ Processor {cpu} ⣀⣠⣴⣿ │\r\n│ Memory    {memory} ⣿⣿⣿⣿ │\r\n╰──────────────────╯")
    };
    inner(&mut drawn, &frame("12%", "61%"), size);
    // Nothing for the same frame.
    assert_eq!(bytes(&mut drawn, &frame("12%", "61%"), size), "");
    assert_eq!(
        inner(&mut drawn, &frame("13%", "61%"), size),
        "\x1b[1;14H\x1b[0m3"
    );
    assert_eq!(
        inner(&mut drawn, &frame("47%", "62%"), size),
        "\x1b[1;13H\x1b[0m47\x1b[2;14H2"
    );
    // One that grows moves what follows it, and only that is written.
    assert_eq!(
        inner(&mut drawn, &frame("100%", "62%"), size),
        "\x1b[1;13H\x1b[0m100% ⣀⣠⣴⣿ │"
    );
    // And the cell that it leaves when it shrinks is written as a space.
    assert_eq!(
        inner(&mut drawn, &frame("9%", "62%"), size),
        "\x1b[1;13H\x1b[0m9% ⣀⣠⣴⣿ │  "
    );
}

#[test]
fn two_changes_are_one_only_where_that_is_shorter() {
    let size = (40, 1);
    let turn = |from: &str, to: &str| {
        let mut drawn = FrameDiff::default();
        inner(&mut drawn, from, size);
        inner(&mut drawn, to, size)
    };
    // Three cells between take fewer bytes than the move over them.
    assert_eq!(turn("a...b", "x...y"), "\x1b[1;1H\x1b[0mx...y");
    // Four take as many: a cell that did not change is not written for that.
    assert_eq!(turn("a....b", "x....y"), "\x1b[1;1H\x1b[0mx\x1b[6Gy");
    // Their bytes count, not their cells.
    assert_eq!(turn("a⣿b", "x⣿y"), "\x1b[1;1H\x1b[0mx⣿y");
    assert_eq!(turn("a⣿⣿b", "x⣿⣿y"), "\x1b[1;1H\x1b[0mx\x1b[4Gy");
    // And the codes of another style between them count as well.
    let dim = |a: &str, b: &str| format!("{a}\x1b[2m.\x1b[22m{b}");
    assert_eq!(
        turn(&dim("a", "b"), &dim("x", "y")),
        "\x1b[1;1H\x1b[0mx\x1b[3Gy"
    );
    // Far apart they are two.
    let far = |a: &str, b: &str| format!("{a}{}{b}", ".".repeat(JOIN + 1));
    let bytes = turn(&far("a", "b"), &far("x", "y"));
    assert_eq!(bytes, format!("\x1b[1;1H\x1b[0mx\x1b[{}Gy", JOIN + 3));
}

#[test]
fn a_row_that_became_shorter_is_erased_after_its_text() {
    let size = (20, 2);
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "one two thirteen\r\nfour", size);
    assert_eq!(
        inner(&mut drawn, "one twelve\r\nfour", size),
        "\x1b[1;7H\x1b[0melve\x1b[K"
    );
    // A row that is no more is only erased, and nothing is cleared at once.
    let bytes = inner(&mut drawn, "one twelve", size);
    assert_eq!(bytes, "\x1b[2;1H\x1b[0m\x1b[K");
    // In the terminal's own colours, whatever the text before it had.
    inner(&mut drawn, "\x1b[97;100mone twelve", size);
    let bytes = inner(&mut drawn, "\x1b[97;100mone", size);
    assert_eq!(bytes, "\x1b[1;4H\x1b[0m\x1b[K");
    let bytes = inner(&mut drawn, "\x1b[97;100mon", size);
    assert_eq!(bytes, "\x1b[1;3H\x1b[0m ");
    // A few cells are spaces, more are erased: and spaces of a colour are
    // written, since an erased cell has the terminal's own.
    inner(&mut drawn, "abcdefgh", size);
    assert_eq!(inner(&mut drawn, "abcde", size), "\x1b[1;6H\x1b[0m   ");
    inner(&mut drawn, "abcdefgh", size);
    assert_eq!(inner(&mut drawn, "abcd", size), "\x1b[1;5H\x1b[0m\x1b[K");
    let bytes = inner(&mut drawn, "abcd\x1b[41m      \x1b[0m", size);
    assert_eq!(bytes, "\x1b[1;5H\x1b[0;41m      \x1b[0m");
}

#[test]
fn what_follows_an_unsure_character_is_written_to_the_end_or_not_at_all() {
    let size = (20, 1);
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "ab日本cd", size);
    // Before it, a cell is written by itself.
    assert_eq!(inner(&mut drawn, "xb日本cd", size), "\x1b[1;1H\x1b[0mx");
    // Behind it nobody knows where a cell is: from it on, and the row's end
    // erased, which a terminal that gave it fewer cells still has.
    assert_eq!(
        inner(&mut drawn, "xb日本ce", size),
        "\x1b[1;3H\x1b[0m日本ce\x1b[K"
    );
    // A wide one is never left as a half.
    assert_eq!(
        inner(&mut drawn, "xb日.ce", size),
        "\x1b[1;3H\x1b[0m日.ce\x1b[K"
    );
    assert_eq!(
        inner(&mut drawn, "xb..ce", size),
        "\x1b[1;3H\x1b[0m..ce\x1b[K"
    );
    // One that all terminals know is no reason for any of this.
    assert_eq!(inner(&mut drawn, "xb..cf", size), "\x1b[1;6H\x1b[0mf");
    // Joined marks stay with their character, and make it unsure.
    inner(&mut drawn, "e\u{301}=1", size);
    assert_eq!(
        inner(&mut drawn, "e\u{301}=2", size),
        "\x1b[1;1H\x1b[0me\u{301}=2\x1b[K"
    );
    // So does a mark that is counted as a cell here and joins on terminals.
    inner(&mut drawn, "\u{442}\u{483} 12%", size);
    assert_eq!(
        inner(&mut drawn, "\u{442}\u{483} 13%", size),
        "\x1b[1;2H\x1b[0m\u{483} 13%\x1b[K"
    );
    // A row that some terminal may have up to its last cell is erased before
    // its last character, not behind it, and does not go on in the next row.
    let size = (6, 1);
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "ab日本", size);
    assert_eq!(
        inner(&mut drawn, "ab日語", size),
        "\x1b[1;3H\x1b[0m\x1b[?7l日\x1b[K語\x1b[?7h"
    );
    let size = (8, 1);
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "⚡ 12345", size);
    assert_eq!(
        inner(&mut drawn, "⚡ 12346", size),
        "\x1b[1;1H\x1b[0m\x1b[?7l⚡ 1234\x1b[K6\x1b[?7h"
    );
    // With room for all that a terminal may give it, it is erased behind.
    let size = (9, 1);
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "⚡ 12345", size);
    assert_eq!(
        inner(&mut drawn, "⚡ 12346", size),
        "\x1b[1;1H\x1b[0m⚡ 12346\x1b[K"
    );
}

#[test]
fn at_its_edge_a_terminal_that_counts_otherwise_keeps_its_rows_and_no_old_cell() {
    // The lightning has two cells there. The row is longer than it is
    // counted here: the one under it stays as it is.
    let mut term = Term::odd((10, 2));
    let mut drawn = FrameDiff::default();
    step(&mut term, &mut drawn, "one\r\nsecond row");
    step(&mut term, &mut drawn, "⚡⚡abcdefg\r\nsecond row");
    assert_eq!(term.rows(), ["⚡⚡abcdeg", "second row"]);
    // A text that ends on its last cell keeps its last character.
    step(&mut term, &mut drawn, "⚡abcdefgh\r\nsecond row");
    assert_eq!(term.rows(), ["⚡abcdefgh", "second row"]);
    // The crab has one cell there. The row is shorter than it is counted
    // here: nothing of the row before stays behind it.
    let mut term = Term::odd((6, 1));
    let mut drawn = FrameDiff::default();
    step(&mut term, &mut drawn, "│abcd│");
    step(&mut term, &mut drawn, "│🦀ab│");
    assert_eq!(term.rows(), ["│🦀ab│ "]);
    // And so after all of a frame was written over whatever stood there.
    term.litter();
    step(&mut term, &mut FrameDiff::default(), "│🦀ab│");
    assert_eq!(term.rows(), ["│🦀ab│ "]);
}

#[test]
fn the_last_cell_of_the_screen_is_written_without_a_new_row() {
    let size = (6, 2);
    let mut term = Term::new(size, same);
    let mut drawn = FrameDiff::default();
    let bytes = bytes(&mut drawn, "123456\r\nabcdef", size);
    assert_eq!(
        bytes,
        "\x1b[?2026h\x1b[1;1H\x1b[0m123456\x1b[2;1Habcdef\x1b[?2026l"
    );
    // The terminal of the tests fails where a row wraps or the screen scrolls.
    term.feed(&bytes);
    assert_eq!(term.rows(), ["123456", "abcdef"]);
    step(&mut term, &mut drawn, "123456\r\nabcdeF");
    assert_eq!(term.rows(), ["123456", "abcdeF"]);
    // Erased before its last cell, never on it.
    step(&mut term, &mut drawn, "1\r\nab");
    assert_eq!(term.rows(), ["1     ", "ab    "]);
}

#[test]
fn what_does_not_fit_the_screen_is_left_out() {
    let size = (6, 2);
    let mut term = Term::new(size, same);
    let mut drawn = FrameDiff::default();
    // A longer row, a wide character on the edge, a third row.
    term.feed(&bytes(&mut drawn, "1234567890\r\nabcde日f\r\nthird", size));
    assert_eq!(term.rows(), ["123456", "abcde "]);
    // A tab goes to the next stop, and other signs take no cell.
    let mut term = Term::new((12, 1), same);
    term.feed(&bytes(
        &mut FrameDiff::default(),
        "a\tb\x07c\u{7f}",
        (12, 1),
    ));
    assert_eq!(term.rows(), ["a       bc  "]);
}

#[test]
fn only_styles_reach_the_terminal_of_what_a_frame_has_in_escapes() {
    let size = (12, 2);
    let mut drawn = FrameDiff::default();
    let frame = "a\x1b[2Jb\x1b]0;title\x07c\x1b[5;5Hd\x1b(Be\x1b[?25hf\x1b[>4;2mg\r\n\x1b[1mh\x1b";
    assert_eq!(
        inner(&mut drawn, frame, size),
        "\x1b[1;1H\x1b[0mabcdefg\x1b[K\x1b[2;1H\x1b[1mh\x1b[0m\x1b[K"
    );
}

#[test]
fn a_style_is_set_by_what_differs_or_anew_whichever_is_shorter() {
    let size = (20, 1);
    let draw = |frame: &str| inner(&mut FrameDiff::default(), frame, size);
    // As in the plain view: a mark is set and taken away again.
    assert_eq!(
        draw("a\x1b[2mb\x1b[22mc\x1b[7md\x1b[27me"),
        "\x1b[1;1H\x1b[0ma\x1b[2mb\x1b[0mc\x1b[7md\x1b[0me\x1b[K"
    );
    // As in the panels: every style after a reset.
    let panel = "\x1b[0;1;38;2;1;2;3;48;2;4;5;6ma\x1b[0;38;2;9;9;9;48;2;4;5;6mb\x1b[0m";
    assert_eq!(
        draw(panel),
        "\x1b[1;1H\x1b[0;1;38;2;1;2;3;48;2;4;5;6ma\x1b[22;38;2;9;9;9mb\x1b[0m\x1b[K"
    );
    // Bold and dim go by one code, so the one that stays is set again.
    assert_eq!(
        draw("\x1b[1;2;4;38;5;9;48;5;7ma\x1b[22;1mb"),
        "\x1b[1;1H\x1b[0;1;2;4;38;5;9;48;5;7ma\x1b[22;1mb\x1b[0m\x1b[K"
    );
    assert_eq!(
        draw("\x1b[91;104ma\x1b[39;44mb\x1b[39;103mc"),
        "\x1b[1;1H\x1b[0;91;104ma\x1b[0;44mb\x1b[103mc\x1b[0m\x1b[K"
    );
    // A row whose text stayed is written when the style before it is another.
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "a\r\nb", (8, 2));
    assert_eq!(
        inner(&mut drawn, "\x1b[1ma\r\nb", (8, 2)),
        "\x1b[1;1H\x1b[0;1ma\x1b[2;1Hb\x1b[0m"
    );
    // A style that stays over the end of a row is that of the next.
    let two = inner(&mut FrameDiff::default(), "\x1b[1ma\r\nb\x1b[0m", (8, 2));
    assert_eq!(
        two,
        "\x1b[1;1H\x1b[0;1ma\x1b[0m\x1b[K\x1b[2;1H\x1b[1mb\x1b[0m\x1b[K"
    );
}

#[test]
fn all_is_drawn_at_first_after_another_size_and_after_another_program() {
    let size = (8, 3);
    let frame = "one\r\n\r\nthree";
    let all = "\x1b[1;1H\x1b[0mone\x1b[K\x1b[2;1H\x1b[K\x1b[3;1Hthree   ";
    let mut drawn = FrameDiff::default();
    assert_eq!(inner(&mut drawn, frame, size), all);
    assert_eq!(inner(&mut drawn, frame, size), "");
    // Another size: every row again, also one that the frame does not have.
    let wider = inner(&mut drawn, frame, (9, 4));
    assert_eq!(
        wider,
        "\x1b[1;1H\x1b[0mone\x1b[K\x1b[2;1H\x1b[K\x1b[3;1Hthree\x1b[K\x1b[4;1H\x1b[K"
    );
    // As many rows and one cell more in each: all again as well.
    let wider = inner(&mut drawn, frame, (10, 4));
    assert!(
        wider.starts_with("\x1b[1;1H\x1b[0mone\x1b[K\x1b[2;1H\x1b[K"),
        "{wider:?}"
    );
    // A new one, as after another program had the terminal.
    assert_eq!(inner(&mut FrameDiff::default(), frame, size), all);
    // The screen is never cleared for it.
    for bytes in [all, &wider] {
        assert!(
            !bytes.contains("\x1b[2J") && !bytes.contains("\x1b[J"),
            "{bytes:?}"
        );
    }
}

#[test]
fn after_a_write_that_failed_all_is_drawn_again() {
    let size = (8, 1);
    let mut drawn = FrameDiff::default();
    inner(&mut drawn, "one", size);
    let mut broken = Sink {
        fails: true,
        ..Sink::default()
    };
    assert!(drawn.draw(&mut broken, "two", (8, 1)).is_err());
    assert_eq!(inner(&mut drawn, "two", size), "\x1b[1;1H\x1b[0mtwo\x1b[K");
    assert_eq!(inner(&mut drawn, "twi", size), "\x1b[1;3H\x1b[0mi");
}

fn press(s: &mut super::super::Snapshot, bytes: &[u8]) {
    let logs = std::path::Path::new("tests/fixtures/top");
    let mut decoder = keys::Decoder::default();
    for byte in bytes.iter().copied().map(Some).chain([None]) {
        if let Some(key) = decoder.feed(byte) {
            assert!(!s.handle(key, logs), "{bytes:?} ended the view");
        }
    }
}

/// Both looks with their menus and windows, one after the other on one
/// terminal: after each the screen is that of the whole frame.
#[test]
fn both_looks_with_their_menus_and_windows_are_shown_as_they_are() {
    use super::super::{board::Board, panels::Depth};
    for depth in [
        None,
        Some(Depth::None),
        Some(Depth::Many),
        Some(Depth::True),
    ] {
        let mut s = agents_fixture();
        s.size = (120, 40);
        s.view.board = depth.map(Board::new);
        s.reconcile();
        let mut term = Term::new((120, 40), same);
        let mut drawn = FrameDiff::default();
        let keys: [&[u8]; 14] = [
            b"",
            b"j",
            b"j",
            b"\r",
            b"\x1b",
            b"?",
            b"j",
            b"\x1b",
            b"\x1b[19~",
            b"\x1b",
            b"m",
            b"j",
            b"\x1b",
            b"/co",
        ];
        for key in keys {
            press(&mut s, key);
            let frame = render(&s).0;
            let (before, whole) = step(&mut term, &mut drawn, &frame);
            never_blank_between(&term, &before, &whole, &frame);
        }
        // Rows of a smaller screen, and back.
        for size in [(80, 24), (200, 60)] {
            s.resize(size);
            s.reconcile();
            let mut term = Term::new((usize::from(size.0), usize::from(size.1)), same);
            term.litter();
            step(&mut term, &mut drawn, &render(&s).0);
        }
    }
}

/// The way before this one, for the figures of `measure`: a row that changed
/// was cleared and written whole, through a writer that sends what it has
/// whenever it is full.
fn by_rows(
    kept: &mut (Vec<String>, Option<(u16, u16)>),
    out: &mut impl io::Write,
    frame: &str,
    size: (u16, u16),
) {
    use crossterm::{
        cursor, queue,
        style::Print,
        terminal::{self, ClearType},
    };
    let lines: Vec<_> = frame
        .split('\n')
        .map(|s| s.trim_end_matches('\r'))
        .collect();
    let redraw = kept.1 != Some(size) || lines.len() < kept.0.len();
    let rows = lines.len().max(kept.0.len()).min(usize::from(size.1));
    let differs = |i: usize| redraw || lines.get(i).copied() != kept.0.get(i).map(String::as_str);
    if !(0..rows).any(differs) {
        return;
    }
    queue!(out, terminal::BeginSynchronizedUpdate).unwrap();
    for i in (0..rows).filter(|i| differs(*i)) {
        queue!(
            out,
            cursor::MoveTo(0, i as u16),
            terminal::Clear(ClearType::UntilNewLine),
            Print(lines.get(i).copied().unwrap_or(""))
        )
        .unwrap();
    }
    queue!(out, terminal::EndSynchronizedUpdate).unwrap();
    out.flush().unwrap();
    *kept = (lines.into_iter().map(str::to_owned).collect(), Some(size));
}

/// Counts what reaches the terminal.
#[derive(Default)]
struct Counter {
    writes: usize,
    bytes: usize,
}

impl io::Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writes += 1;
        self.bytes += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The figures of both ways for the panels at 200x60 with graphs that move:
/// `cargo test --release measure -- --ignored --nocapture`.
#[test]
#[ignore = "measures, and says what it found"]
fn measure() {
    use super::super::{board::Board, panels::Depth, pulse::Beat};
    use std::{io::LineWriter, sync::Arc, time::Instant};
    let size = (200, 60);
    let mut s = agents_fixture();
    s.size = size;
    s.view.board = Some(Board::new(Depth::True));
    s.reconcile();
    let frames: Vec<String> = (0..600)
        .map(|i| {
            let wave = |speed: f64, from: f64| from + 0.2 * (f64::from(i) * speed).sin();
            let mut beat = Beat::default();
            (beat.cpu, beat.memory) = (Some(wave(0.07, 0.5)), Some(wave(0.01, 0.6)));
            s.view.beat = Some(beat);
            s.sample(Arc::new(crate::machine::Reading::default()));
            render(&s).0
        })
        .collect();
    // The terminal's writer of the standard library keeps 1024 bytes. Once
    // each write is only counted, once it is a call to the system for the
    // file that costs least: a terminal takes longer for each.
    let both = |out: &mut dyn io::Write| {
        let mut kept = (Vec::new(), None);
        let start = Instant::now();
        for frame in &frames {
            by_rows(&mut kept, &mut &mut *out, frame, size);
        }
        let rows = start.elapsed();
        let mut drawn = FrameDiff::default();
        let start = Instant::now();
        for frame in &frames {
            drawn.draw(&mut &mut *out, frame, size).unwrap();
        }
        [rows, start.elapsed()].map(|took| took.as_secs_f64() * 1e6 / frames.len() as f64)
    };
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    for _ in 0..3 {
        let mut counted = [(); 2].map(|()| LineWriter::with_capacity(1024, Counter::default()));
        let mut kept = (Vec::new(), None);
        let mut drawn = FrameDiff::default();
        for frame in &frames {
            by_rows(&mut kept, &mut counted[0], frame, size);
            drawn.draw(&mut counted[1], frame, size).unwrap();
        }
        let [free_rows, free_cells] = both(&mut LineWriter::with_capacity(1024, io::sink()));
        let file = std::fs::File::create(null).unwrap();
        let [file_rows, file_cells] = both(&mut LineWriter::with_capacity(1024, file));
        let times = [(free_rows, file_rows), (free_cells, file_cells)];
        for ((name, out), (free, file)) in
            ["by rows ", "by cells"].into_iter().zip(counted).zip(times)
        {
            let out = out.into_inner().ok().unwrap();
            println!(
                "{name}: {:.0} bytes and {:.1} writes a frame; {free:.1} us a frame with writes \
                 that cost nothing, {file:.1} us with writes to {null}",
                out.bytes as f64 / frames.len() as f64,
                out.writes as f64 / frames.len() as f64,
            );
        }
    }
}
