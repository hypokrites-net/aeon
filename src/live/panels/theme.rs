// SPDX-License-Identifier: BSD-3-Clause
//! What each part of the screen means, and the colour a theme gives it.
use super::canvas::Style;
use std::fmt::Write;

/// How many colours the terminal has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// None, or none wanted: bold, dim and turned words only.
    None,
    Many,
    True,
}

impl Depth {
    pub fn of(var: impl Fn(&str) -> Option<String>, windows: bool) -> Self {
        let set = |name: &str| var(name).filter(|v| !v.is_empty());
        let term = set("TERM").unwrap_or_default();
        let color = set("COLORTERM").unwrap_or_default();
        if set("NO_COLOR").is_some() || term == "dumb" || term.starts_with("vt") {
            Depth::None
        } else if windows || matches!(color.as_str(), "truecolor" | "24bit") {
            Depth::True
        } else if term.contains("256color") || !color.is_empty() || set("WT_SESSION").is_some() {
            Depth::Many
        } else {
            Depth::None
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Text,
    /// What is read second: units, times, notes.
    Dim,
    /// The empty part of a bar.
    Track,
    Title,
    Frame,
    Key,
    /// The letter of a title, or of another word, that is its key.
    Letter,
    /// The frame of this panel, and of the one the keys go to.
    Box(u8),
    Focus,
    /// What the agents have no part in, from its foot, 0, to its end, 100.
    Rest(u8),
    /// Received and sent, in the same way.
    Received(u8),
    Sent(u8),
    /// From calm, 0, to a warning, 100.
    Heat(u8),
}

impl Ink {
    pub const CALM: Ink = Ink::Heat(0);
    pub const WARN: Ink = Ink::Heat(60);
    pub const BAD: Ink = Ink::Heat(100);

    pub fn heat(share: f64) -> Self {
        Ink::Heat((100. * share.clamp(0., 1.)) as u8)
    }
}

pub type Rgb = [u8; 3];

/// Gives the terminal the colours back that [`Theme::base`] took. Without the
/// semicolons Windows' console keeps these to itself and the theme stays.
pub fn own_colours(depth: Option<Depth>) -> &'static str {
    match depth {
        Some(Depth::True) => "\x1b]110;\x1b\\\x1b]111;\x1b\\",
        _ => "",
    }
}

pub struct Theme {
    pub name: &'static str,
    pub ground: Rgb,
    pub chosen: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub track: Rgb,
    pub title: Rgb,
    pub frame: Rgb,
    pub key: Rgb,
    pub boxes: [Rgb; 5],
    pub focus: Rgb,
    pub rest: [Rgb; 3],
    pub received: [Rgb; 3],
    pub sent: [Rgb; 3],
    /// Calm, warmer, warning.
    pub heat: [Rgb; 3],
}

pub const fn rgb(hex: u32) -> Rgb {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]
}

fn between(a: Rgb, b: Rgb, share: f64) -> Rgb {
    let mix = |i: usize| (f64::from(a[i]) * (1. - share) + f64::from(b[i]) * share).round() as u8;
    [mix(0), mix(1), mix(2)]
}

/// How far from the first colour, 0, by the second to the third, 100.
fn along([a, b, c]: [Rgb; 3], n: u8) -> Rgb {
    let share = f64::from(n.min(100)) / 50.;
    match share <= 1. {
        true => between(a, b, share),
        false => between(b, c, share - 1.),
    }
}

/// How far two colours are from each other, squared.
fn apart(a: Rgb, b: Rgb) -> u32 {
    let one = |i: usize| u32::from(a[i].abs_diff(b[i])).pow(2);
    one(0) + one(1) + one(2)
}

/// From here on a letter is told apart at a glance from the bright word it
/// is in, and from a dim one.
const APART: [u32; 2] = [80 * 80, 60 * 60];
/// The least of that where the terminal has only 256 colours.
const NEARER: u32 = 50 * 50;

/// The contrast of two colours as WCAG 2 counts it.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let light = |c: Rgb| {
        let one = |v: u8| {
            let v = f64::from(v) / 255.;
            match v <= 0.04045 {
                true => v / 12.92,
                false => ((v + 0.055) / 1.055).powf(2.4),
            }
        };
        0.2126 * one(c[0]) + 0.7152 * one(c[1]) + 0.0722 * one(c[2])
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The nearest of the 240 fixed colours of a terminal with 256.
fn nearest(want: Rgb) -> u8 {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let off = |c: Rgb| apart(c, want);
    let near = |v: u8| (0..6).min_by_key(|&i| STEPS[i].abs_diff(v)).unwrap_or(0);
    let [r, g, b] = want.map(near);
    let cube = [STEPS[r], STEPS[g], STEPS[b]];
    let mean = want.iter().map(|&v| u32::from(v)).sum::<u32>() / 3;
    let step = (mean.saturating_sub(3) / 10).min(23) as u8;
    let grey = [8 + 10 * step; 3];
    match off(grey) < off(cube) {
        true => 232 + step,
        false => (16 + 36 * r + 6 * g + b) as u8,
    }
}

/// The colour that such a terminal gives one of these numbers.
fn fixed(n: u8) -> Rgb {
    let step = |i: u8| if i == 0 { 0 } else { 55 + 40 * i };
    match n {
        232.. => [8 + 10 * (n - 232); 3],
        _ => {
            let n = n.saturating_sub(16);
            [step(n / 36), step(n / 6 % 6), step(n % 6)]
        }
    }
}

impl Theme {
    /// The colour of a letter that is a key: that of the other keys where it
    /// stands out from the words around it, else another one of the theme.
    fn letter(&self) -> Rgb {
        let others = self.heat.iter().rev().chain([&self.focus]);
        let others = others.chain(
            [&self.received, &self.sent, &self.rest]
                .into_iter()
                .flatten(),
        );
        let all = std::iter::once(&self.key).chain(others).copied();
        let off = |c: Rgb, word: Rgb, least: u32| {
            let near = apart(fixed(nearest(c)), fixed(nearest(word)));
            apart(c, word) >= least && near >= NEARER
        };
        let seen = |c: &Rgb| {
            let [title, dim] = APART;
            contrast(*c, self.ground) >= 3. && off(*c, self.title, title) && off(*c, self.dim, dim)
        };
        all.into_iter().find(seen).unwrap_or(self.key)
    }

    pub fn color(&self, ink: Ink) -> Rgb {
        match ink {
            Ink::Letter => self.letter(),
            Ink::Text => self.text,
            Ink::Dim => self.dim,
            Ink::Track => self.track,
            Ink::Title => self.title,
            Ink::Frame => self.frame,
            Ink::Key => self.key,
            Ink::Box(i) => self.boxes[usize::from(i) % 5],
            Ink::Focus => self.focus,
            Ink::Rest(n) => along(self.rest, n),
            Ink::Received(n) => along(self.received, n),
            Ink::Sent(n) => along(self.sent, n),
            Ink::Heat(n) => along(self.heat, n),
        }
    }

    /// Makes text and ground the terminal's own colours. Terminals that keep a
    /// picture of each character in each colour (xterm.js) drop them all then:
    /// without this, a walk through the themes fills their store, and some of
    /// them draw damaged characters from there on.
    pub fn base(&self) -> String {
        let one = |n: u8, [r, g, b]: Rgb| format!("\x1b]{n};rgb:{r:02x}/{g:02x}/{b:02x}\x1b\\");
        one(10, self.text) + &one(11, self.ground)
    }

    /// The codes that make what follows look like `style`.
    pub fn write(&self, line: &mut String, style: Style, depth: Depth) {
        line.push_str("\x1b[0");
        if style.bold {
            line.push_str(";1");
        }
        if depth == Depth::None {
            // The ground of the chosen row can only be the turned one here.
            if style.turned != style.chosen {
                line.push_str(";7");
            }
            if style.dim {
                line.push_str(";2");
            }
            if style.ink == Ink::Letter {
                line.push_str(";4");
            }
            line.push('m');
            return;
        }
        let ground = if style.chosen {
            self.chosen
        } else {
            self.ground
        };
        let mut ink = self.color(style.ink);
        if style.dim {
            ink = between(ink, ground, 0.45);
        }
        let (front, back) = match style.turned {
            true => (ground, ink),
            false => (ink, ground),
        };
        for (what, c) in [(38, front), (48, back)] {
            let _ = match depth {
                Depth::True => write!(line, ";{what};2;{};{};{}", c[0], c[1], c[2]),
                _ => write!(line, ";{what};5;{}", nearest(c)),
            };
        }
        line.push('m');
    }
}

#[cfg(test)]
mod tests {
    use super::super::themes::THEMES;
    use super::*;

    fn own(theme: &Theme) -> bool {
        THEMES[..4].iter().any(|t| t.name == theme.name)
    }

    #[test]
    fn each_theme_has_a_name_of_its_own_and_ours_come_first() {
        let names: std::collections::BTreeSet<_> = THEMES.iter().map(|t| t.name).collect();
        assert_eq!(names.len(), THEMES.len());
        let first: Vec<_> = THEMES[..4].iter().map(|t| t.name).collect();
        assert_eq!(first, ["btop", "dark", "light", "high contrast"]);
        for name in [
            "dracula",
            "nord",
            "gruvbox_dark",
            "tokyo-night",
            "solarized_light",
        ] {
            assert!(names.contains(name), "{name}");
        }
    }

    #[test]
    fn every_word_can_be_read_in_every_theme() {
        for theme in &THEMES {
            // Those of btop keep their colours as far as they can be read.
            let (least, chosen) = match (theme.name, own(theme)) {
                ("high contrast", _) => (7., 4.),
                (_, true) => (4.5, 4.),
                _ => (3., 2.9),
            };
            let inks = [Ink::Text, Ink::Dim, Ink::Title, Ink::Key];
            let heats = (0..=100).step_by(10).map(Ink::Heat);
            for ink in inks.into_iter().chain(heats) {
                let on = contrast(theme.color(ink), theme.ground);
                assert!(on >= least, "{} {ink:?} {on:.1}", theme.name);
                let on = contrast(theme.color(ink), theme.chosen);
                assert!(on >= chosen, "{} {ink:?} chosen {on:.1}", theme.name);
            }
        }
    }

    #[test]
    fn the_letter_of_a_title_stands_out_from_it_in_every_theme() {
        for theme in &THEMES {
            let letter = theme.color(Ink::Letter);
            let on = contrast(letter, theme.ground);
            assert!(on >= 3., "{} {on:.1}", theme.name);
            for (word, least) in [(theme.title, 80 * 80), (theme.dim, 60 * 60)] {
                let off = apart(letter, word);
                assert!(off >= least, "{} {off}", theme.name);
                // Fewer colours bring them nearer to each other.
                let off = apart(fixed(nearest(letter)), fixed(nearest(word)));
                assert!(off >= 50 * 50, "{} of 256: {off}", theme.name);
            }
            // Without colours it is underlined.
            let written = |ink: Ink| {
                let mut line = String::new();
                theme.write(&mut line, Style::from(ink).bold(), Depth::None);
                line
            };
            assert_ne!(written(Ink::Letter), written(Ink::Title));
        }
        // Where the usual colour of keys will do, it stays.
        let usual = THEMES.iter().filter(|t| t.color(Ink::Letter) == t.key);
        let usual: Vec<_> = usual.map(|t| t.name).collect();
        assert!(usual.len() > 30, "{usual:?}");
        assert!(
            ["btop", "dark", "light", "high contrast"]
                .iter()
                .all(|n| usual.contains(n))
        );
        assert!(!usual.contains(&"adapta"), "grey in a white word");
        // The numbers of a terminal are those of the colours.
        assert_eq!(
            [16, 196, 231, 244].map(fixed),
            [0, 0xff0000, 0xffffff, 0x808080].map(rgb)
        );
    }

    #[test]
    fn every_graph_can_be_seen_and_its_halves_told_apart() {
        for theme in &THEMES {
            for n in [0, 50, 100] {
                for ink in [Ink::Rest(n), Ink::Received(n), Ink::Sent(n)] {
                    let on = contrast(theme.color(ink), theme.ground);
                    assert!(on >= 2., "{} {ink:?} {on:.1}", theme.name);
                }
            }
            if !own(theme) {
                continue;
            }
            // By hue: the half below is bluer than it is red and green.
            let [r, g, b] = theme.color(Ink::Rest(50));
            assert!(b > r && b > g, "{}", theme.name);
            let [_, green, blue] = theme.color(Ink::CALM);
            assert!(green >= blue, "{}", theme.name);
        }
    }

    #[test]
    fn the_terminal_says_how_many_colours_it_has() {
        for (vars, windows, depth) in [
            (&[][..], true, Depth::True),
            (&[("NO_COLOR", "1")], true, Depth::None),
            (&[("NO_COLOR", "")], true, Depth::True),
            (&[("TERM", "xterm-256color")], false, Depth::Many),
            (
                &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
                false,
                Depth::True,
            ),
            (
                &[("COLORTERM", "truecolor"), ("NO_COLOR", "1")],
                false,
                Depth::None,
            ),
            (&[("TERM", "vt100")], false, Depth::None),
            (&[("TERM", "xterm")], false, Depth::None),
        ] {
            let var = |name: &str| {
                let found = vars.iter().find(|(n, _)| *n == name);
                found.map(|(_, v)| (*v).to_owned())
            };
            assert_eq!(Depth::of(var, windows), depth, "{vars:?}");
        }
    }

    #[test]
    fn only_who_took_the_colours_gives_them_back_and_the_console_hears_it() {
        let back = own_colours(Some(Depth::True));
        assert_eq!(back, "\x1b]110;\x1b\\\x1b]111;\x1b\\");
        for depth in [None, Some(Depth::None), Some(Depth::Many)] {
            assert_eq!(own_colours(depth), "");
        }
    }

    #[test]
    fn a_colour_finds_its_nearest_of_256() {
        for (hex, n) in [
            (0x000000, 16),
            (0xffffff, 231),
            (0xff0000, 196),
            (0x808080, 244),
            (0x121212, 233),
        ] {
            assert_eq!(nearest(rgb(hex)), n, "{hex:06x}");
        }
    }
}
