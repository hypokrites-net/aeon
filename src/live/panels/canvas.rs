// SPDX-License-Identifier: BSD-3-Clause
//! The cells of a screen: text is put at a place and never leaves it, then
//! every row is written with its colours.
use super::theme::{Depth, Ink, Theme};

/// The cells a character takes. Marks that join the one before take none.
pub fn cells(c: char) -> usize {
    match u32::from(c) {
        0..=0x1f | 0x7f..=0x9f => 0,
        0x300..=0x36f | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2069 => 0,
        0x20d0..=0x20ff | 0xfe00..=0xfe0f | 0xfeff => 0,
        0x1100..=0x115f | 0x231a..=0x231b | 0x2e80..=0x303e | 0x3041..=0x4dbf => 2,
        0x4e00..=0xa4cf | 0xa960..=0xa97f | 0xac00..=0xd7a3 | 0xf900..=0xfaff => 2,
        0xfe30..=0xfe6f | 0xff00..=0xff60 | 0xffe0..=0xffe6 => 2,
        0x1f300..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f900..=0x1faff => 2,
        0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

pub fn width(text: &str) -> usize {
    text.chars().map(cells).sum()
}

/// `text` in at most `room` cells: whole words, then a sign that there is
/// more. Only a first word that is too long by itself is cut.
pub fn fit(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_owned();
    }
    let mut end = 0;
    for (at, _) in text.match_indices(' ') {
        if width(&text[..at]) < room {
            end = at;
        }
    }
    let kept = text[..end].trim_end_matches([' ', ',', ':']);
    if !kept.is_empty() {
        return format!("{kept}…");
    }
    let mut short = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += cells(c);
        if used > room {
            break;
        }
        short.push(c);
    }
    if room > 0 {
        short.push('…');
    }
    short
}

/// The first of these that has room, or nothing.
pub fn first_fit(tries: &[String], room: usize) -> &str {
    let found = tries.iter().find(|t| width(t) <= room);
    found.map_or("", String::as_str)
}

/// What a list says that is longer than its place: which of its `all` rows
/// show, `shown` from `first` on, then the keys that go to the others, as in
/// `rows 1-20 of 41 · J K scroll · Esc closes`. The whole first, then ever
/// shorter ones for less room. Nothing when all of them show.
pub fn rows_note(what: &str, [first, shown, all]: [usize; 3], keys: &[&str]) -> Vec<String> {
    if shown == 0 || all <= shown {
        return Vec::new();
    }
    let last = (first + shown).min(all);
    let (what, range) = match last - first.min(last) {
        0 | 1 => (what.trim_end_matches('s'), format!("{last} of {all}")),
        _ => (what, format!("{}-{last} of {all}", first + 1)),
    };
    let named = format!("{what} {range}");
    let mut forms = Vec::new();
    for n in (0..=keys.len()).rev() {
        let parts = std::iter::once(named.as_str()).chain(keys[..n].iter().copied());
        forms.push(parts.collect::<Vec<_>>().join(" · "));
    }
    forms.push(range);
    forms
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    /// Inside a frame, with a free cell at both sides.
    pub fn inner(self) -> Self {
        Self {
            x: self.x + 2,
            y: self.y + 1,
            w: self.w.saturating_sub(4),
            h: self.h.saturating_sub(2),
        }
    }

    pub fn right(self) -> usize {
        self.x + self.w
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub ink: Ink,
    pub bold: bool,
    pub dim: bool,
    /// Ink and ground change places.
    pub turned: bool,
    /// The row the user is on.
    pub chosen: bool,
}

impl Style {
    pub fn bold(self) -> Self {
        Self { bold: true, ..self }
    }

    pub fn dim(self) -> Self {
        Self { dim: true, ..self }
    }

    pub fn turned(self) -> Self {
        Self {
            turned: true,
            ..self
        }
    }
}

impl From<Ink> for Style {
    fn from(ink: Ink) -> Self {
        Self {
            ink,
            ..Self::default()
        }
    }
}

/// `'\0'` stands for the second cell of a wide character.
type Cell = (char, Style);

pub struct Canvas {
    w: usize,
    h: usize,
    cells: Vec<Cell>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            cells: vec![(' ', Style::default()); w * h],
        }
    }

    pub fn width(&self) -> usize {
        self.w
    }

    fn set(&mut self, x: usize, y: usize, cell: Cell) {
        if x < self.w && y < self.h {
            let old = &mut self.cells[y * self.w + x];
            let chosen = old.1.chosen || cell.1.chosen;
            *old = cell;
            old.1.chosen = chosen;
        }
    }

    /// Puts `text` in at most `room` cells and says how many it took.
    pub fn put(
        &mut self,
        (x, y): (usize, usize),
        text: &str,
        style: impl Into<Style>,
        room: usize,
    ) -> usize {
        let style = style.into();
        let room = room.min(self.w.saturating_sub(x));
        let mut at = 0;
        for c in fit(text, room).chars() {
            let n = cells(c);
            if n == 0 {
                continue;
            }
            self.set(x + at, y, (c, style));
            if n == 2 {
                self.set(x + at + 1, y, ('\0', style));
            }
            at += n;
        }
        at
    }

    /// The same, with its end at `right`.
    pub fn put_right(
        &mut self,
        (right, y): (usize, usize),
        text: &str,
        style: impl Into<Style>,
        room: usize,
    ) -> usize {
        let text = fit(text, room);
        let n = width(&text);
        self.put((right.saturating_sub(n), y), &text, style, n)
    }

    /// Marks a row as the one the user is on. What is put later stays so.
    pub fn choose(&mut self, r: Rect) {
        for y in r.y..(r.y + r.h).min(self.h) {
            for x in r.x..r.right().min(self.w) {
                self.cells[y * self.w + x].1.chosen = true;
            }
        }
    }

    pub fn clear(&mut self, r: Rect) {
        for y in r.y..(r.y + r.h).min(self.h) {
            for x in r.x..r.right().min(self.w) {
                self.cells[y * self.w + x] = (' ', Style::default());
            }
        }
    }

    /// A thin frame. Its title stands between notches, as btop's do: the
    /// number of its key, and one letter of the name, which is a key, too.
    /// Gives the cell of its upper line where the title is over.
    pub fn frame(
        &mut self,
        r: Rect,
        ink: Ink,
        number: &str,
        title: &str,
        letter: Option<char>,
    ) -> usize {
        if r.w < 2 || r.h < 2 {
            return r.x;
        }
        let (right, foot) = (r.right() - 1, r.y + r.h - 1);
        let line = Style::from(ink);
        for x in r.x + 1..right {
            self.set(x, r.y, ('─', line));
            self.set(x, foot, ('─', line));
        }
        for y in r.y + 1..foot {
            self.set(r.x, y, ('│', line));
            self.set(right, y, ('│', line));
        }
        for (x, y, c) in [
            (r.x, r.y, '╭'),
            (right, r.y, '╮'),
            (r.x, foot, '╰'),
            (right, foot, '╯'),
        ] {
            self.set(x, y, (c, line));
        }
        let mut x = r.x + 2;
        let key = Style::from(Ink::Letter).bold();
        x += self.put((x, r.y), "┐", line, 1);
        x += self.put((x, r.y), number, key, 2);
        let from = x;
        let room = r.w.saturating_sub(8);
        x += self.put((x, r.y), title, Style::from(Ink::Title).bold(), room);
        if let Some((at, c)) = letter.and_then(|l| title.char_indices().find(|(_, c)| *c == l)) {
            let mut text = [0; 4];
            let x = from + width(&title[..at]);
            self.put((x, r.y), c.encode_utf8(&mut text), key, 1);
        }
        x + self.put((x, r.y), "┌", line, 1)
    }

    /// How much of a longer list shows, and where in it: the frame's right line
    /// opens to a thin box there. `first` rows are above it.
    /// Gives the cells it can stand in.
    pub fn scroll(&mut self, r: Rect, [first, shown, all]: [usize; 3]) -> Option<Rect> {
        let track = r.h.saturating_sub(2);
        if all <= shown || track < 2 {
            return None;
        }
        // A box has a middle row where there is room for one.
        let least = if track > 5 { 3 } else { 2 };
        let tall = (track * shown / all).clamp(least.min(track - 1), track - 1);
        // Only the first row is at the top, only the last at the foot.
        let room = track - tall;
        let hidden = all - shown;
        let at = match first.min(hidden) {
            0 => 0,
            n if n == hidden => room,
            n => (room * n / hidden).clamp(usize::from(room > 1), room - usize::from(room > 1)),
        };
        let (side, top) = (r.right() - 1, r.y + 1);
        // In the colour of the line that it is a part of.
        let (_, style) = self.cells[top * self.w + side];
        for y in 0..tall {
            let sign = match y {
                _ if tall == 1 => '║',
                0 => '╥',
                y if y + 1 == tall => '╨',
                _ => '║',
            };
            self.set(side, top + at + y, (sign, style));
        }
        Some(Rect::new(side, top, 1, track))
    }

    /// A note in the frame's upper or lower line, at its right end.
    pub fn on_frame(&mut self, r: Rect, y: usize, text: &str) {
        let room = r.w.saturating_sub(14);
        self.put_right((r.right() - 2, y), &format!(" {text} "), Ink::Dim, room);
    }

    /// The first of these notes that is whole between the cells `from` and
    /// `to` of a frame's line, with its end at `to` and a cell of the line
    /// before it. None of them is cut: where none has room, none is there.
    pub fn note(&mut self, (from, to): (usize, usize), y: usize, tries: &[String]) {
        let room = to.saturating_sub(from + 1);
        if let Some(text) = tries.iter().find(|t| width(t) + 2 <= room) {
            self.put_right((to, y), &format!(" {text} "), Ink::Dim, room);
        }
    }

    /// Every row as the terminal gets it.
    pub fn rows(&self, theme: &Theme, depth: Depth) -> Vec<String> {
        let row = |cells: &[Cell]| {
            let mut line = String::with_capacity(4 * self.w);
            let mut last = None;
            for &(c, style) in cells {
                if last != Some(style) {
                    theme.write(&mut line, style, depth);
                    last = Some(style);
                }
                if c != '\0' {
                    line.push(c);
                }
            }
            line.push_str("\x1b[0m");
            line
        };
        self.cells.chunks(self.w.max(1)).map(row).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_characters_take_two_cells_and_joined_marks_none() {
        for (text, n) in [
            ("L104", 4),
            ("日本語", 6),
            ("かな", 4),
            ("한글", 4),
            ("e\u{301}", 1),
            ("ｆ", 2),
            ("⣿│█…", 4),
            ("🦀", 2),
        ] {
            assert_eq!(width(text), n, "{text}");
        }
    }

    #[test]
    fn text_is_cut_between_words() {
        for (text, room, kept) in [
            ("parser rewrite", 14, "parser rewrite"),
            ("parser rewrite", 13, "parser…"),
            ("parser rewrite", 7, "parser…"),
            ("parser rewrite", 5, "pars…"),
            ("built, then tested", 8, "built…"),
            ("日本語 docs", 7, "日本語…"),
            ("日本語", 4, "日…"),
            ("any", 0, ""),
        ] {
            assert_eq!(fit(text, room), kept, "{text} in {room}");
            assert!(width(kept) <= room, "{kept}");
        }
    }

    #[test]
    fn a_longer_list_says_which_rows_show_and_how_to_get_to_the_others() {
        let keys = ["J K scroll", "Esc closes"];
        let forms = rows_note("rows", [0, 20, 41], &keys);
        let all = [
            "rows 1-20 of 41 · J K scroll · Esc closes",
            "rows 1-20 of 41 · J K scroll",
            "rows 1-20 of 41",
            "1-20 of 41",
        ];
        assert_eq!(forms, all);
        assert_eq!(rows_note("rows", [21, 20, 41], &[])[0], "rows 22-41 of 41");
        // The last ones, also where the place would have room for more.
        assert_eq!(
            rows_note("lines", [30, 20, 41], &[])[0],
            "lines 31-41 of 41"
        );
        assert_eq!(
            rows_note("rows", [40, 1, 41], &keys[..1])[0],
            "row 41 of 41 · J K scroll"
        );
        // All of them show: nothing is said.
        for shown in [41, 50] {
            assert_eq!(rows_note("rows", [0, shown, 41], &keys), [""; 0]);
        }
        assert_eq!(rows_note("rows", [0, 0, 41], &keys), [""; 0]);
        // In a frame: the longest that is whole there, and none that is cut.
        let theme = &crate::live::panels::THEMES[0];
        let mut last = usize::MAX;
        for to in (0..60).rev() {
            let mut c = Canvas::new(60, 1);
            c.note((10, to), 0, &forms);
            let row = c.rows(theme, Depth::None).remove(0);
            let mut parts = row.split('\x1b');
            let first = parts.next().unwrap().to_owned();
            let row = parts.fold(first, |row, part| row + part.split_once('m').unwrap().1);
            let said = row.trim();
            let at = forms.iter().position(|f| f == said);
            let at = at.unwrap_or_else(|| forms.len() + usize::from(!said.is_empty()));
            assert!(
                at <= forms.len() && (last == usize::MAX || at >= last),
                "{to} {row:?}"
            );
            if at < forms.len() {
                assert!(row.contains(&format!(" {said} ")) && width(said) + 3 <= to - 10);
            }
            last = at;
        }
        assert_eq!(last, forms.len(), "at last there is no room for any");
    }

    #[test]
    fn a_scroll_bar_is_a_part_of_the_frame_also_in_its_colour() {
        let mut c = Canvas::new(20, 12);
        let r = Rect::new(0, 0, 20, 12);
        c.frame(r, Ink::Focus, "", "list", None);
        assert_eq!(c.scroll(r, [0, 5, 10]), Some(Rect::new(19, 1, 1, 10)));
        let side: Vec<_> = (1..11).map(|y| c.cells[y * 20 + 19]).collect();
        let signs: String = side.iter().map(|(sign, _)| *sign).collect();
        assert_eq!(signs, "╥║║║╨│││││");
        assert!(
            side.iter()
                .all(|(_, style)| *style == Style::from(Ink::Focus))
        );
    }

    #[test]
    fn a_wide_character_leaves_the_columns_behind_it_in_place() {
        let mut c = Canvas::new(8, 1);
        c.put((0, 0), "日本", Ink::Text, 8);
        c.put((6, 0), "ab", Ink::Text, 8);
        let row = &c.rows(&crate::live::panels::THEMES[0], Depth::None)[0];
        assert!(row.contains("日本  ab"), "{row:?}");
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let mut c = Canvas::new(12, 1);
        c.put((0, 0), "a\x1b]0;b\x07c\x07", Ink::Text, 12);
        let row = c
            .rows(&crate::live::panels::THEMES[0], Depth::None)
            .remove(0);
        assert!(row.contains("a]0;bc"), "{row:?}");
        assert!(!row.contains('\x07') && !row.contains("\x1b]"), "{row:?}");
    }
}
