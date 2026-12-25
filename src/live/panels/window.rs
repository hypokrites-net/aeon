// SPDX-License-Identifier: BSD-3-Clause
//! A window over the panels. The keys, the colours, a run's record, the
//! settings and the steps of `aeon setup` are each one of these: how it looks
//! and what a key or a click means to it is said here alone, and what comes
//! of that is its owner's.
use super::{
    super::keys::{self, Act},
    Hit,
    canvas::{Canvas, Rect, Style, rows_note, width},
    draw::Hits,
    theme::Ink,
};

/// The most letters that a line takes.
const LONGEST: usize = 500;
/// What a page of rows is.
const PAGE: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Window {
    pub title: String,
    /// Where it stands among others, such as `step 2 of 7`.
    pub place: String,
    /// What it says. A key at the front of a line ends where two blanks begin.
    pub lines: Vec<String>,
    /// The first of its lines that shows, where nothing is chosen or typed.
    pub at: usize,
    /// What there is to choose from, and the one that is chosen.
    pub rows: Vec<String>,
    pub on: usize,
    pub typed: Option<Typed>,
    /// What its keys do, in its lower line.
    pub foot: String,
    /// The columns that its text has at least, so that the windows of one row
    /// are equally wide.
    pub wide: usize,
    /// It stands at the side, so that what it changes can be seen.
    pub aside: bool,
    /// It asks whether what was typed may be lost.
    pub asks: bool,
}

/// The line of a window that is typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Typed {
    /// Before the line; without one it begins with `>`.
    pub name: String,
    pub text: String,
    /// What stood there at first.
    pub was: String,
    /// Nothing was typed yet: a letter takes the place of what stands there,
    /// and is not added to it.
    pub fresh: bool,
}

/// What a key or a click means to a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Meant {
    Nothing,
    /// Its text from this line on.
    At(usize),
    /// This row is the chosen one now.
    On(usize),
    /// The line reads like this now.
    Typed(String),
    /// What is chosen or typed holds.
    Take,
    /// Something typed would be lost: ask first.
    Ask,
    /// It is not to be lost.
    Stay,
    /// Escape: back to what was before.
    Back,
    /// A click beside it.
    Beside,
}

/// A line of what stands in the frame.
enum Part<'a> {
    Text(&'a str),
    Gap,
    Typed(&'a Typed),
    Row(usize),
    Lost,
}

const LOST: &str = "What you typed would be lost. Leave it?";

impl Typed {
    /// A line where `was` stands, or what was typed in its place.
    pub fn new(name: &str, was: &str, typed: Option<&str>) -> Self {
        Self {
            name: name.into(),
            text: typed.unwrap_or(was).into(),
            was: was.into(),
            fresh: typed.is_none(),
        }
    }

    fn head(&self) -> String {
        match self.name.as_str() {
            "" => "> ".into(),
            name => format!("{name}: "),
        }
    }

    /// What is typed in `room` cells, its end always, and never a password.
    fn end(&self, room: usize) -> String {
        let text = crate::secrets::blank(&self.text);
        let mut from = 0;
        while width(&text[from..]) > room {
            from += text[from..].chars().next().map_or(1, char::len_utf8);
        }
        text[from..].to_owned()
    }
}

impl Window {
    fn parts(&self) -> Vec<Part<'_>> {
        let mut parts: Vec<_> = self.lines.iter().map(|l| Part::Text(l)).collect();
        if self.takes() && !parts.is_empty() {
            parts.push(Part::Gap);
        }
        parts.extend(self.typed.iter().map(Part::Typed));
        parts.extend((0..self.rows.len()).map(Part::Row));
        if self.asks {
            parts.extend([Part::Gap, Part::Lost]);
        }
        parts
    }

    /// All of it as plain lines, for a screen without windows.
    pub fn text(&self, room: usize) -> Vec<String> {
        let line = |part| match part {
            Part::Text(line) => line.to_owned(),
            Part::Gap => String::new(),
            Part::Typed(typed) => {
                let head = typed.head();
                let end = typed.end(room.saturating_sub(width(&head) + 1));
                format!("{head}{end}_")
            }
            Part::Row(i) if i == self.on => format!("> {}", self.rows[i]),
            Part::Row(i) => format!("  {}", self.rows[i]),
            Part::Lost => LOST.to_owned(),
        };
        self.parts().into_iter().map(line).collect()
    }

    /// The part that has to be seen.
    fn focus(&self, parts: &[Part]) -> Option<usize> {
        let place = |found: fn(&Part, usize) -> bool| parts.iter().position(|p| found(p, self.on));
        place(|p, _| matches!(p, Part::Lost))
            .or_else(|| place(|p, _| matches!(p, Part::Typed(_))))
            .or_else(|| place(|p, on| matches!(p, Part::Row(i) if *i == on)))
    }

    /// It asks for something, and does not only tell.
    pub fn takes(&self) -> bool {
        self.typed.is_some() || !self.rows.is_empty()
    }

    fn foot(&self) -> &str {
        match self.asks {
            true => "Esc leaves it, any other key goes on",
            false => &self.foot,
        }
    }

    /// Draws it in the middle of `r`; gives the first line as it fits.
    pub(in crate::live) fn draw(&self, c: &mut Canvas, hits: &mut Hits, r: Rect) -> usize {
        if r.w < 4 || r.h < 3 {
            return 0;
        }
        let parts = self.parts();
        let widest = parts.iter().map(|part| match part {
            Part::Text(line) => width(line),
            Part::Typed(typed) => width(&typed.head()) + 50,
            Part::Row(i) => width(&self.rows[*i]) + 1,
            Part::Gap => 0,
            Part::Lost => width(LOST),
        });
        let head = width(&self.title) + width(&self.place) + 8;
        let least = if self.aside { 40 } else { 44 };
        let least = least.max(head).max(width(self.foot()) + 16);
        let widest = widest.max().unwrap_or(0).max(self.wide);
        let w = (widest + 4).max(least).min(r.w);
        let h = (parts.len() + 2).min(r.h);
        let shown = h.saturating_sub(2);
        let hidden = parts.len().saturating_sub(shown);
        // What is chosen or typed in the middle, as far as that goes.
        let at = self
            .focus(&parts)
            .map_or(self.at, |on| on.saturating_sub(shown / 2))
            .min(hidden);
        let x = match self.aside {
            true => r.right() - w,
            false => r.x + (r.w - w) / 2,
        };
        let r = Rect::new(x, r.y + (r.h - h) / 2, w, h);
        c.clear(r);
        c.frame(r, Ink::Focus, "", &self.title, None);
        if !self.place.is_empty() {
            c.on_frame(r, r.y, &self.place);
        }
        let area = r.inner();
        let key = Style::from(Ink::Key).bold();
        for (i, part) in parts.iter().skip(at).take(area.h).enumerate() {
            let y = area.y + i;
            match part {
                Part::Gap => {}
                Part::Lost => {
                    c.put((area.x, y), LOST, Style::from(Ink::WARN).bold(), area.w);
                }
                Part::Typed(typed) => {
                    let head = typed.head();
                    let from = c.put((area.x, y), &head, Ink::Dim, area.w);
                    let room = area.w.saturating_sub(from);
                    let end = typed.end(room.saturating_sub(1));
                    if typed.fresh {
                        c.choose(Rect::new(area.x + from, y, width(&end), 1));
                    }
                    let bold = Style::default().bold();
                    let n = c.put((area.x + from, y), &end, bold, room);
                    c.put((area.x + from + n, y), "_", bold, 1);
                }
                Part::Text(line) => {
                    let (keys, rest) = match line.split_once("  ") {
                        Some((keys, rest)) if !keys.is_empty() => (keys, rest),
                        _ => ("", *line),
                    };
                    c.put((area.x, y), keys, key, area.w);
                    let from = (width(line) - width(rest)).min(area.w);
                    c.put((area.x + from, y), rest, Ink::Text, area.w - from);
                }
                Part::Row(row) => {
                    let room = area.w.saturating_sub(1);
                    c.put((area.x + 1, y), &self.rows[*row], Ink::Text, room);
                    let edge = Rect::new(area.x - 1, y, area.w + 2, 1);
                    hits.push((edge, Hit::Choice(*row)));
                    if *row == self.on {
                        c.choose(edge);
                        c.put((area.x - 1, y), "▸", key, 1);
                    }
                }
            }
        }
        // A click on it is no click beside it.
        hits.push((r, Hit::Window));
        let lines = [at, area.h, parts.len()];
        c.scroll(r, lines);
        // Which lines show, behind what the keys do: whole, or not there.
        let keys: &[&str] = match self.takes() {
            true => &[],
            false => &["Up Down scroll"],
        };
        let foot = self.foot();
        let with = |more: String| match foot.is_empty() {
            true => more,
            false => format!("{foot} · {more}"),
        };
        let tries = rows_note("lines", lines, keys).into_iter().map(with);
        let text = tries.into_iter().find(|text| width(text) + 16 <= w);
        let text = text.as_deref().unwrap_or(foot);
        if !text.is_empty() {
            c.on_frame(r, r.y + r.h - 1, text);
        }
        at
    }

    /// Whether something typed is lost when it closes.
    fn loses(&self) -> bool {
        self.typed.as_ref().is_some_and(|t| t.text != t.was)
    }

    /// What this key means to it. `height` lines of it show.
    pub fn key(&self, code: u8, height: usize) -> Meant {
        if self.asks {
            return match code {
                keys::ESC => Meant::Back,
                _ => Meant::Stay,
            };
        }
        if let (true, 32..=126) = (self.typed.is_some(), code) {
            return self.letter(char::from(code));
        }
        match (keys::act(code), &self.typed) {
            (Some(Act::Back), _) if self.loses() => Meant::Ask,
            (Some(Act::Back), _) => Meant::Back,
            (Some(Act::Details), _) => Meant::Take,
            (_, Some(typed)) if matches!(code, 8 | 127) => {
                let mut text = typed.text.clone();
                text.pop();
                Meant::Typed(text)
            }
            (Some(act), None) if !self.rows.is_empty() => self.chosen(act),
            (act, None) if self.rows.is_empty() => {
                Meant::At(keys::scrolled(act, self.at, self.lines.len(), height))
            }
            _ => Meant::Nothing,
        }
    }

    /// A letter that was typed, also one that is no key.
    pub fn letter(&self, c: char) -> Meant {
        match &self.typed {
            _ if self.asks => Meant::Stay,
            Some(typed) if typed.fresh && !c.is_control() => Meant::Typed(c.into()),
            Some(typed) if typed.text.len() + c.len_utf8() <= LONGEST && !c.is_control() => {
                Meant::Typed(format!("{}{c}", typed.text))
            }
            _ => Meant::Nothing,
        }
    }

    fn chosen(&self, act: Act) -> Meant {
        let last = self.rows.len() - 1;
        Meant::On(match act {
            Act::Down if self.on >= last => 0,
            Act::Down => self.on + 1,
            Act::Up => self.on.checked_sub(1).unwrap_or(last),
            Act::PageDown => (self.on + PAGE).min(last),
            Act::PageUp => self.on.saturating_sub(PAGE),
            Act::First => 0,
            Act::Last => last,
            _ => return Meant::Nothing,
        })
    }

    /// What a click means to it; None is one beside it.
    pub(in crate::live) fn click(&self, hit: Option<Hit>) -> Meant {
        match hit {
            Some(Hit::Choice(_) | Hit::Window) if self.asks => Meant::Stay,
            // The first click chooses, and one on what is chosen takes it.
            Some(Hit::Choice(i)) if i == self.on => Meant::Take,
            Some(Hit::Choice(i)) => Meant::On(i),
            Some(Hit::Window) => Meant::Nothing,
            _ => self.beside(),
        }
    }

    /// A click beside it.
    pub fn beside(&self) -> Meant {
        match !self.asks && self.loses() {
            true => Meant::Ask,
            false => Meant::Beside,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Depth, THEMES};
    use super::*;

    const ENTER: u8 = 13;

    fn typed(window: &mut Window, code: u8) -> Meant {
        let meant = window.key(code, 5);
        window.asks = meant == Meant::Ask;
        if let (Meant::Typed(text), Some(line)) = (&meant, &mut window.typed) {
            (line.text, line.fresh) = (text.clone(), false);
        }
        meant
    }

    #[test]
    fn a_line_is_taken_replaced_and_added_to() {
        let mut w = Window {
            typed: Some(Typed::new("New", "~/a", None)),
            ..Window::default()
        };
        assert_eq!(w.key(ENTER, 5), Meant::Take);
        // Escape loses nothing yet.
        assert_eq!(w.key(keys::ESC, 5), Meant::Back);
        assert_eq!(w.beside(), Meant::Beside);
        // The first letter takes the place of what stood there; the next ones
        // are added, also when it reads as it did in between.
        for (c, text) in [("~", "~"), ("/", "~/"), ("a", "~/a"), ("b", "~/ab")] {
            typed(&mut w, c.as_bytes()[0]);
            assert_eq!(w.typed.as_ref().unwrap().text, text);
        }
        assert_eq!(w.letter('é'), Meant::Typed("~/abé".into()));
        assert_eq!(typed(&mut w, 127), Meant::Typed("~/a".into()));
        assert_eq!(w.key(keys::ESC, 5), Meant::Back, "it is as it was");
        // A wiped end is changed, not begun anew.
        w.typed = Some(Typed::new("New", "~/a", None));
        assert_eq!(typed(&mut w, 8), Meant::Typed("~/".into()));
        assert_eq!(typed(&mut w, keys::ESC), Meant::Ask);
        assert!(w.text(40).iter().any(|l| l == LOST));
        assert_eq!(w.letter('x'), Meant::Stay);
        assert_eq!(w.click(Some(Hit::Window)), Meant::Stay);
        assert_eq!(w.beside(), Meant::Beside);
        assert_eq!(w.key(keys::ESC, 5), Meant::Back);
        assert_eq!(typed(&mut w, b'x'), Meant::Stay);
        assert_eq!(w.click(None), Meant::Ask);
        // It has an end.
        w.typed.as_mut().unwrap().text = "a".repeat(LONGEST - 1);
        assert_eq!(w.letter('é'), Meant::Nothing);
        assert!(matches!(w.letter('e'), Meant::Typed(_)));
    }

    #[test]
    fn rows_go_round_and_lines_stop_at_both_ends() {
        let mut w = Window {
            rows: (0..30).map(|i| format!("row {i}")).collect(),
            ..Window::default()
        };
        assert_eq!(w.key(keys::UP, 5), Meant::On(29));
        assert_eq!(w.key(keys::DOWN, 5), Meant::On(1));
        w.on = 29;
        assert_eq!(w.key(keys::DOWN, 5), Meant::On(0));
        assert_eq!(w.key(2, 5), Meant::On(19), "a page up");
        assert_eq!(w.key(b'x', 5), Meant::Nothing);
        assert_eq!(w.click(Some(Hit::Choice(3))), Meant::On(3));
        assert_eq!(w.click(Some(Hit::Choice(29))), Meant::Take);
        assert_eq!(w.click(Some(Hit::Window)), Meant::Nothing);
        let mut w = Window {
            lines: w.rows,
            ..Window::default()
        };
        assert_eq!(w.key(keys::UP, 5), Meant::At(0));
        w.at = 25;
        assert_eq!(w.key(keys::DOWN, 5), Meant::At(25));
        assert_eq!(w.key(ENTER, 5), Meant::Take);
    }

    /// The keys of a window stand beside how much of it does not show.
    #[test]
    fn what_does_not_show_is_counted() {
        let mut w = Window {
            lines: (0..40).map(|i| format!("line {i}")).collect(),
            foot: "Enter ends it".into(),
            wide: 74,
            ..Window::default()
        };
        let foot = |w: &Window, width: usize| {
            let mut c = Canvas::new(width, 12);
            w.draw(&mut c, &mut Hits::new(), Rect::new(0, 0, width, 12));
            c.rows(&THEMES[0], Depth::None).pop().unwrap()
        };
        let whole = "Enter ends it · lines 1-10 of 40 · Up Down scroll";
        assert!(foot(&w, 80).contains(whole), "{}", foot(&w, 80));
        let small = foot(&w, 30);
        assert!(small.contains("Enter ends it ") && !small.contains("of 40"));
        // Ever shorter, and never a part of a word.
        let mut forms = std::collections::BTreeSet::new();
        for width in 30..80 {
            let foot = foot(&w, width);
            assert!(!foot.contains('…'), "{foot}");
            let said = foot.split('\x1b').map(|part| match part.split_once('m') {
                Some((code, text)) if code.starts_with('[') => text,
                _ => part,
            });
            let said = said.collect::<String>();
            forms.insert(said.trim_matches(['╰', '╯', '─', ' ']).to_owned());
        }
        let forms: Vec<_> = forms.iter().map(String::as_str).collect();
        let all = [
            "Enter ends it",
            "Enter ends it · 1-10 of 40",
            "Enter ends it · lines 1-10 of 40",
            "Enter ends it · lines 1-10 of 40 · Up Down scroll",
        ];
        assert_eq!(forms, all);
        w.at = 30;
        assert!(foot(&w, 80).contains("lines 31-40 of 40 · Up Down scroll"));
        w.foot.clear();
        assert!(foot(&w, 80).contains(" lines 31-40 of 40 · Up Down scroll "));
        w.lines.truncate(10);
        assert!(!foot(&w, 80).contains("lines"));
    }

    /// Whatever the screen: what is typed or chosen shows, and a password
    /// does not.
    #[test]
    fn what_counts_is_on_the_screen_at_every_size() {
        let mut w = Window {
            title: "a window".into(),
            lines: (0..40).map(|i| format!("line {i}")).collect(),
            rows: (0..40).map(|i| format!("row {i} ")).collect(),
            ..Window::default()
        };
        let shown = |w: &Window, size: (usize, usize)| {
            let mut c = Canvas::new(size.0, size.1);
            let mut hits = Hits::new();
            w.draw(&mut c, &mut hits, Rect::new(0, 0, size.0, size.1));
            assert!(
                hits.iter()
                    .all(|(r, _)| r.right() <= size.0 && r.y < size.1)
            );
            c.rows(&THEMES[0], Depth::None).join("\n")
        };
        for size in [(1, 1), (3, 2), (20, 3), (43, 9), (80, 22), (200, 60)] {
            for on in [0, 17, 39] {
                w.on = on;
                let all = shown(&w, size);
                assert!(size.0 < 20 || all.contains(&format!("row {on} ")), "{all}");
            }
        }
        let key = ["sk-ant-", "api03-", &"aB3dE5fG7h".repeat(4)].concat();
        w.typed = Some(Typed::new("", "", Some(&key)));
        w.rows.clear();
        assert!(!shown(&w, (80, 22)).contains("aB3d") && !w.text(80).join("").contains("aB3d"));
        w.typed = Some(Typed::new("", "", Some(&format!("{}END", "x/".repeat(99)))));
        for width in [20, 44, 80] {
            assert!(
                shown(&w, (width, 9)).contains("END"),
                "the end that is typed at"
            );
        }
    }
}
