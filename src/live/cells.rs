// SPDX-License-Identifier: BSD-3-Clause
//! A frame as the cells of a terminal, and the bytes that make a terminal
//! which shows one frame show the next: only cells that differ are written,
//! and none is emptied before it is written.
use super::panels::columns;
use std::fmt::Write as _;

/// The codes that set a mark of a style and that take it away. 22 takes both
/// bold and dim.
const MARKS: [(u8, u8); 8] = [
    (1, 22),
    (2, 22),
    (3, 23),
    (4, 24),
    (5, 25),
    (7, 27),
    (8, 28),
    (9, 29),
];
const BOLD_AND_DIM: u8 = 0b11;

/// Two changes with at most this many cells between them may be written as
/// one: with those cells, where that takes fewer bytes than a move over them.
pub(super) const JOIN: usize = 8;

/// A row's end that became blank is written as spaces up to this many cells,
/// and erased beyond.
pub(super) const SPACES: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Colour {
    /// The terminal's own.
    #[default]
    Own,
    /// One of the sixteen.
    Named(u8),
    /// One of the 256.
    Listed(u8),
    Rgb(u8, u8, u8),
}

impl Colour {
    /// Its codes, each after a `;`. The ground's are ten above the text's.
    fn codes(self, ground: bool, to: &mut String) {
        let first: u8 = if ground { 40 } else { 30 };
        let _ = match self {
            Colour::Own => write!(to, ";{}", first + 9),
            Colour::Named(n @ 0..=7) => write!(to, ";{}", first + n),
            Colour::Named(n) => write!(to, ";{}", first + 60 + (n & 7)),
            Colour::Listed(n) => write!(to, ";{};5;{n}", first + 8),
            Colour::Rgb(r, g, b) => write!(to, ";{};2;{r};{g};{b}", first + 8),
        };
    }

    /// The colour after a 38 or 48.
    fn read(codes: &mut impl Iterator<Item = Option<u8>>) -> Option<Self> {
        let mut next = || codes.next().flatten();
        match next()? {
            5 => Some(Colour::Listed(next()?)),
            2 => Some(Colour::Rgb(next()?, next()?, next()?)),
            _ => None,
        }
    }
}

/// The numbers between the `;` of a style's codes: none is 0, and one that
/// no code has is None.
struct Codes<'a>(Option<&'a [u8]>);

impl Iterator for Codes<'_> {
    type Item = Option<u8>;

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.0?;
        let end = rest.iter().position(|b| *b == b';');
        let digits = &rest[..end.unwrap_or(rest.len())];
        self.0 = end.map(|end| &rest[end + 1..]);
        let number = digits.iter().try_fold(0u8, |n, digit| {
            n.checked_mul(10)?.checked_add(digit.checked_sub(b'0')?)
        });
        Some(number)
    }
}

/// How a cell looks: what the codes before it have made of the terminal's
/// own look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    /// A bit for each of [`MARKS`].
    marks: u8,
    text: Colour,
    ground: Colour,
}

impl Style {
    /// Takes the codes between `ESC [` and `m`. What it does not know changes
    /// nothing.
    fn take(&mut self, codes: &str) {
        let mut codes = Codes(Some(codes.as_bytes()));
        while let Some(code) = codes.next() {
            match code {
                None => {}
                Some(0) => *self = Self::default(),
                Some(n @ 30..=37) => self.text = Colour::Named(n - 30),
                Some(n @ 40..=47) => self.ground = Colour::Named(n - 40),
                Some(n @ 90..=97) => self.text = Colour::Named(n - 82),
                Some(n @ 100..=107) => self.ground = Colour::Named(n - 92),
                Some(39) => self.text = Colour::Own,
                Some(49) => self.ground = Colour::Own,
                // A colour that is cut short: what follows belongs to it.
                Some(38) => match Colour::read(&mut codes) {
                    Some(colour) => self.text = colour,
                    None => return,
                },
                Some(48) => match Colour::read(&mut codes) {
                    Some(colour) => self.ground = colour,
                    None => return,
                },
                Some(n) => {
                    for (bit, (on, off)) in MARKS.iter().enumerate() {
                        if n == *on {
                            self.marks |= 1 << bit;
                        } else if n == *off {
                            self.marks &= !(1 << bit);
                        }
                    }
                }
            }
        }
    }

    /// The codes that set it after a reset.
    fn whole(self, to: &mut String) {
        to.push_str("\x1b[0");
        for (bit, (on, _)) in MARKS.iter().enumerate() {
            if self.marks >> bit & 1 == 1 {
                let _ = write!(to, ";{on}");
            }
        }
        if self.text != Colour::Own {
            self.text.codes(false, to);
        }
        if self.ground != Colour::Own {
            self.ground.codes(true, to);
        }
        to.push('m');
    }

    /// The codes that make it of `from`, which is another.
    fn change(self, from: Self, to: &mut String) {
        let start = to.len();
        let gone = from.marks & !self.marks;
        let mut new = self.marks & !from.marks;
        if gone & BOLD_AND_DIM != 0 {
            // The one that stays is taken away with the other.
            new |= self.marks & BOLD_AND_DIM;
        }
        let mut last = 0;
        for (bit, (_, off)) in MARKS.iter().enumerate() {
            if gone >> bit & 1 == 1 && *off != last {
                let _ = write!(to, ";{off}");
                last = *off;
            }
        }
        for (bit, (on, _)) in MARKS.iter().enumerate() {
            if new >> bit & 1 == 1 {
                let _ = write!(to, ";{on}");
            }
        }
        if self.text != from.text {
            self.text.codes(false, to);
        }
        if self.ground != from.ground {
            self.ground.codes(true, to);
        }
        to.push('m');
        // In place of the first `;`.
        to.replace_range(start..=start, "\x1b[");
    }

    /// Makes a terminal that writes as `from` write as this: by all of its
    /// codes after a reset or by what differs, whichever is shorter. None: how
    /// the terminal writes is not known.
    fn after(self, from: Option<Self>, to: &mut String) {
        if from == Some(self) {
            return;
        }
        let start = to.len();
        self.whole(to);
        let Some(from) = from else {
            return;
        };
        let end = to.len();
        self.change(from, to);
        if to.len() - end < end - start {
            to.replace_range(start..end, "");
        } else {
            to.truncate(end);
        }
    }
}

/// What stands in a cell.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Glyph {
    One(char),
    /// A character with the marks that join it.
    Joined(Box<str>),
    /// The second cell of a wide character, which is in the cell before.
    Rest,
}

/// A cell of the screen: a character with its joined marks, the cells it
/// takes (a wide one has its [`Glyph::Rest`] behind it), and its style.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Cell {
    glyph: Glyph,
    style: Style,
    /// Every terminal gives it one cell, so what follows it stands where it
    /// is counted here.
    sure: bool,
}

const BLANK: Cell = Cell {
    glyph: Glyph::One(' '),
    style: Style {
        marks: 0,
        text: Colour::Own,
        ground: Colour::Own,
    },
    sure: true,
};

impl Cell {
    /// As a terminal leaves a cell that it erased.
    fn blank(&self) -> bool {
        *self == BLANK
    }

    /// The cells a terminal may give it beyond those counted here: one for
    /// each of its characters that is counted as less than a wide one.
    fn more(&self) -> usize {
        let narrow = |c: char| usize::from(columns(c) < 2);
        match &self.glyph {
            _ if self.sure => 0,
            Glyph::One(c) => narrow(*c),
            Glyph::Joined(text) => text.chars().map(narrow).sum(),
            Glyph::Rest => 0,
        }
    }
}

/// One cell on every terminal. All else may take more or fewer cells on a
/// terminal than are counted here: what is wide, emoji, what has marks
/// joined, and what only newer terminals know.
pub(super) fn plain(c: char) -> bool {
    matches!(
        u32::from(c),
        0x20..=0x7e
            | 0xa0..=0xac
            | 0xae..=0x2ff
            | 0x370..=0x482
            | 0x48a..=0x52f
            | 0x2010..=0x2027
            | 0x2030..=0x205e
            | 0x2070..=0x209f
            | 0x2190..=0x22ff
            | 0x2500..=0x25fc
            | 0x25ff
            | 0x2713
            | 0x273b
            | 0x2800..=0x28ff
    )
}

/// What follows an ESC: the codes if it sets the style, and the text behind
/// it. Nothing else of it reaches a cell: a frame moves no cursor and sets
/// nothing in the terminal.
fn escape(rest: &str) -> (Option<&str>, &str) {
    let mut chars = rest.chars();
    match chars.next() {
        Some('[') => {
            let body = chars.as_str();
            // Its numbers and signs end with one letter.
            let Some(end) = body.find(|c: char| !matches!(c, ' '..='?')) else {
                return (None, "");
            };
            let last = body[end..].chars().next().unwrap_or_default();
            if !matches!(last, '@'..='~') {
                return (None, &body[end..]);
            }
            let codes = &body[..end];
            let style = last == 'm' && codes.bytes().all(|b| b.is_ascii_digit() || b == b';');
            (style.then_some(codes), &body[end + 1..])
        }
        // Words for the terminal: up to a BEL or to `ESC \`.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let body = chars.as_str();
            let after = match body.find(['\x07', '\x1b']) {
                Some(end) if body[end..].starts_with("\x1b\\") => &body[end + 2..],
                Some(end) if body[end..].starts_with('\x07') => &body[end + 1..],
                Some(end) => &body[end..],
                None => "",
            };
            (None, after)
        }
        Some(' '..='~') => {
            let body = chars.as_str();
            // One more follows the signs of a longer one, as in `ESC ( B`.
            let signs = |c: char| matches!(c, ' '..='/');
            let signs = rest.len() - rest.trim_start_matches(signs).len();
            match signs {
                0 => (None, body),
                n => {
                    let mut chars = rest[n..].chars();
                    chars.next();
                    (None, chars.as_str())
                }
            }
        }
        _ => (None, rest),
    }
}

/// Reads a row of a frame into the `w` cells of a row of the screen. What
/// would stand beyond the right edge is left out: nothing wraps. `style` is
/// that before the row, and becomes that after it.
fn read(row: &str, w: usize, style: &mut Style, cells: &mut Vec<Cell>) {
    cells.clear();
    // The cell that marks join, while there is one.
    let mut before = None;
    let mut full = false;
    let mut chars = row.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let (codes, after) = escape(chars.as_str());
            if let Some(codes) = codes {
                style.take(codes);
            }
            chars = after.chars();
            continue;
        }
        let n = columns(c);
        let room = w - cells.len();
        match n {
            // To the next of the stops, which are eight cells apart.
            0 if c == '\t' => {
                before = None;
                let stop = 8 - cells.len() % 8;
                cells.extend(std::iter::repeat_n(BLANK, stop.min(room)));
            }
            0 if c.is_control() => {}
            // A mark with nothing before it in its row joins nothing.
            0 => {
                if let Some(at) = before {
                    let cell: &mut Cell = &mut cells[at];
                    let mut text = match &cell.glyph {
                        Glyph::One(first) => first.to_string(),
                        Glyph::Joined(text) => text.to_string(),
                        Glyph::Rest => String::new(),
                    };
                    text.push(c);
                    cell.glyph = Glyph::Joined(text.into());
                    cell.sure = false;
                }
            }
            _ if full => {}
            n if n > room => {
                // Half of a wide character is none: its cell is empty.
                full = true;
                before = None;
                let empty = Cell {
                    glyph: Glyph::One(' '),
                    style: *style,
                    sure: true,
                };
                cells.extend(std::iter::repeat_n(empty, room));
            }
            n => {
                before = Some(cells.len());
                cells.push(Cell {
                    glyph: Glyph::One(c),
                    style: *style,
                    sure: n == 1 && plain(c),
                });
                if n > 1 {
                    cells.push(Cell {
                        glyph: Glyph::Rest,
                        style: *style,
                        sure: false,
                    });
                }
            }
        }
    }
    cells.resize(w, BLANK);
}

/// A row of the screen.
#[derive(Default)]
struct Row {
    /// Its text in the frame, as it came.
    text: String,
    /// The style before its first character and after its last: a style
    /// stays over the end of a row, as in a terminal.
    style: Style,
    then: Style,
    /// None while nothing is known of what the terminal shows in it.
    cells: Vec<Cell>,
}

/// What a terminal shows: the frame it got last, as its cells.
pub(super) struct Grid {
    w: usize,
    rows: Vec<Row>,
    /// The cells of a row that was read anew, for the next one.
    spare: Vec<Cell>,
}

impl Grid {
    /// A terminal of this size of which nothing is known: all of the first
    /// frame is written to it.
    pub fn new((w, h): (usize, usize)) -> Self {
        Self {
            w,
            rows: std::iter::repeat_with(Row::default).take(h).collect(),
            spare: Vec::new(),
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w, self.rows.len())
    }

    /// Takes `frame` as a terminal that gets it from its first cell on shows
    /// it, and appends to `to` what makes the terminal show it: nothing
    /// where it shows the same already. Only rows whose text is another are
    /// read. Rows under the last one of the screen are left out: nothing
    /// scrolls.
    pub fn take(&mut self, frame: &str, to: &mut String) {
        let Self { w, rows, spare } = self;
        let mut pen = Pen {
            to,
            style: None,
            unwrapped: false,
            other: String::new(),
        };
        let mut style = Style::default();
        let mut texts = frame.split('\n');
        for (y, row) in rows.iter_mut().enumerate() {
            let text = texts.next().unwrap_or_default().trim_end_matches('\r');
            let known = !row.cells.is_empty();
            if known && row.style == style && row.text == text {
                // The same text after the same style: the same cells.
                style = row.then;
                continue;
            }
            row.style = style;
            read(text, *w, &mut style, spare);
            pen.row(y, known.then_some(&row.cells[..]), spare);
            std::mem::swap(&mut row.cells, spare);
            row.text.clear();
            row.text.push_str(text);
            row.then = style;
        }
        // What is written after a frame is written as the terminal does
        // itself.
        if pen.style.is_some_and(|style| style != Style::default()) {
            pen.style(Style::default());
        }
        if pen.unwrapped {
            pen.to.push_str("\x1b[?7h");
        }
    }
}

/// Writes cells and keeps how the terminal writes.
struct Pen<'a> {
    to: &'a mut String,
    /// None: not known.
    style: Option<Style>,
    /// The terminal was told not to go to the next row at the end of one,
    /// and has to be told otherwise at the end of the frame.
    unwrapped: bool,
    /// The other of two ways, while they are compared.
    other: String,
}

impl Pen<'_> {
    fn style(&mut self, style: Style) {
        style.after(self.style, self.to);
        self.style = Some(style);
    }

    fn cells(&mut self, cells: &[Cell]) {
        for cell in cells {
            match &cell.glyph {
                Glyph::Rest => {}
                Glyph::One(c) => {
                    self.style(cell.style);
                    self.to.push(*c);
                }
                Glyph::Joined(text) => {
                    self.style(cell.style);
                    self.to.push_str(text);
                }
            }
        }
    }

    /// Brings the cursor to cell `x` of row `y`, to write as `then` there. It
    /// stands at `at` of this row, or elsewhere. Over a few cells it goes by
    /// writing them again where that takes fewer bytes than a move; all cells
    /// between are sure ones.
    fn reach(&mut self, (x, y): (usize, usize), at: Option<usize>, row: &[Cell], then: Style) {
        match at {
            Some(at) if at == x => {}
            Some(at) if x - at <= JOIN => {
                let (start, style) = (self.to.len(), self.style);
                let _ = write!(self.to, "\x1b[{}G", x + 1);
                then.after(style, self.to);
                self.other.clear();
                self.other.push_str(&self.to[start..]);
                self.to.truncate(start);
                self.cells(&row[at..x]);
                self.style(then);
                if self.to.len() - start >= self.other.len() {
                    self.to.truncate(start);
                    self.to.push_str(&self.other);
                }
            }
            Some(_) => {
                let _ = write!(self.to, "\x1b[{}G", x + 1);
            }
            None => {
                let _ = write!(self.to, "\x1b[{};{}H", y + 1, x + 1);
            }
        }
        self.style(then);
    }

    /// What makes row `y` of a terminal that shows `old` show `new`. None:
    /// what it shows is not known.
    fn row(&mut self, y: usize, old: Option<&[Cell]>, new: &[Cell]) {
        let w = new.len();
        let differs = |x: usize| old.is_none_or(|old| old[x] != new[x]);
        let unsure = |row: &[Cell]| row.iter().position(|c| !c.sure);
        // Up to here every terminal has each cell where it is counted here.
        // From here on a terminal that counts otherwise has them elsewhere,
        // so they are written one after the other, or not at all, and what
        // such a terminal still has behind them is erased.
        let known = unsure(new).into_iter().chain(old.and_then(unsure)).min();
        let known = known.unwrap_or(w);
        let rest = (known..w).any(differs);
        // Behind this all is blank.
        let end = new.iter().rposition(|c| !c.blank()).map_or(0, |x| x + 1);
        // Cells that differ are written up to `single`, each for itself; then
        // those of `after`, all; from `erase` on the row is erased.
        let (single, after, erase) = if rest && end > known {
            (known, known..end, (end < w).then_some(end))
        } else if rest {
            let from = (end..known).find(|x| differs(*x)).unwrap_or(known);
            (from, 0..0, Some(from))
        } else {
            let blank = (end..w).find(|x| differs(*x));
            let last = (end..w).rfind(|x| differs(*x));
            match blank.zip(last) {
                Some((from, last)) if last - from >= SPACES => (from, 0..0, Some(from)),
                _ => (w, 0..0, None),
            }
        };
        let mut at = None;
        let mut x = 0;
        while x < single {
            if !differs(x) {
                x += 1;
                continue;
            }
            let run = (x..single).find(|x| !differs(*x)).unwrap_or(single);
            self.reach((x, y), at, new, new[x].style);
            self.cells(&new[x..run]);
            at = Some(run);
            x = run;
        }
        if !after.is_empty() {
            let cells = &new[after.clone()];
            let more: usize = cells.iter().map(Cell::more).sum();
            let last = cells.iter().rposition(|c| c.glyph != Glyph::Rest);
            let last = after.start + last.unwrap_or(0);
            if cells.iter().any(|c| !c.sure) && after.end + more >= w {
                // A terminal may have the end of this text on its last cell,
                // or beyond: there it must not go to the next row, and an
                // erase behind the text would take its last character. So
                // the row is erased before the last character is written,
                // which is the one cell that is empty for a moment.
                let first = match last == after.start {
                    true => Style::default(),
                    false => cells[0].style,
                };
                self.reach((after.start, y), at, new, first);
                if !self.unwrapped {
                    self.to.push_str("\x1b[?7l");
                    self.unwrapped = true;
                }
                self.cells(&new[after.start..last]);
                self.style(Style::default());
                self.to.push_str("\x1b[K");
                self.cells(&new[last..after.end]);
                return;
            }
            self.reach((after.start, y), at, new, cells[0].style);
            self.cells(cells);
            at = Some(after.end);
        }
        if let Some(from) = erase {
            // Only after its text, and in the terminal's own colours: a cell
            // is never empty between two frames that have something in it.
            self.reach((from, y), at, new, Style::default());
            self.to.push_str("\x1b[K");
        }
    }
}

#[cfg(test)]
#[path = "cells_tests.rs"]
pub(super) mod tests;
