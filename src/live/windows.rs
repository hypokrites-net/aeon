// SPDX-License-Identifier: BSD-3-Clause
//! The windows over the view, and what comes of what is done in them: a run's
//! record, the keys, the settings and the colours. One is open at a time, and
//! [`Window`] says what a key or a click means to it.
use super::{
    Snapshot,
    choices::Choices,
    errand::Errand,
    keys,
    panels::{self, Depth, Hit, Meant, Screen, Typed, Window},
    panes,
};
use crate::settings::{self, SECTIONS, Shown};
use std::path::Path;

/// Whose window is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Over {
    Record,
    Help,
    Settings,
    Colours,
    /// What F9 asks or lists.
    Pause,
}

/// What the settings are now, read beside the view.
#[derive(Debug, Default)]
pub(super) struct Held {
    pub file: String,
    pub wrong: Vec<String>,
    pub all: Vec<Shown>,
    pub choices: Choices,
}

impl Held {
    pub fn read() -> Self {
        let (file, wrong, all) = settings::shown();
        // The ledger of this screen, also where the file names another now.
        let state = crate::history::storage::state_of(settings::here(), settings::var);
        let kept = state.map(|state| Choices::kept(&state)).unwrap_or_default();
        Self {
            file,
            wrong,
            all,
            choices: kept.with(&settings::Settings::now()),
        }
    }
}

/// The settings as windows: the sections of their file, the settings of one,
/// and one by itself.
#[derive(Default)]
pub(super) struct Settings {
    /// None: not read yet.
    held: Option<Held>,
    /// The rows that are chosen in the two lists.
    section: usize,
    row: usize,
    at: At,
    /// What came of the last change, or why there was none.
    said: Vec<String>,
    /// It is written now.
    saving: bool,
    asks: bool,
}

#[derive(Default)]
enum At {
    #[default]
    Sections,
    Section,
    /// The chosen row of its values, or what was typed so far.
    One(usize, Option<String>),
}

const USUAL: &str = "Leave the line empty for what is usual.";

/// The row of what holds now; the last one says that nothing is set.
fn first(one: &Shown) -> usize {
    let now = one.words.iter().position(|w| *w == one.value);
    now.filter(|_| !one.by_default).unwrap_or(one.words.len())
}

impl Settings {
    /// The settings of the chosen section.
    fn rows(&self) -> Vec<&Shown> {
        let all = self.held.iter().flat_map(|h| &h.all);
        let (section, _) = SECTIONS[self.section];
        let of = |s: &&Shown| s.name.split('.').next() == Some(section);
        all.filter(of).collect()
    }

    fn one(&self) -> Option<&Shown> {
        self.rows().get(self.row).copied()
    }

    /// The setting, and the value that was chosen or typed for it. None for
    /// the usual one.
    fn chosen(&self) -> Option<(&'static str, Option<String>)> {
        let one = self.one()?;
        let value = match &self.at {
            At::One(on, _) if !one.words.is_empty() => one.words.get(*on).map(|w| (*w).to_owned()),
            At::One(_, Some(text)) => Some(text.trim().to_owned()).filter(|t| !t.is_empty()),
            _ => return None,
        };
        Some((one.name, value))
    }

    /// The row or the line is what it was at first: Enter changes nothing.
    fn same(&self) -> bool {
        let (At::One(on, typed), Some(one)) = (&self.at, self.one()) else {
            return false;
        };
        match one.words.is_empty() {
            true => typed.as_ref().is_none_or(|t| *t == one.value),
            false => *on == first(one),
        }
    }

    /// `room` cells for its text.
    fn window(&self, room: usize) -> Window {
        let wrap = |lines: &mut Vec<String>, text: &str| panes::wrap(lines, text, room);
        let mut lines = Vec::new();
        for said in &self.said {
            wrap(&mut lines, said);
        }
        if self.saving {
            lines.push("Saving...".into());
        }
        let Some(held) = &self.held else {
            return Window {
                title: "settings".into(),
                lines: vec!["Reading...".into()],
                ..Window::default()
            };
        };
        let mut window = Window {
            asks: self.asks,
            ..Window::default()
        };
        let one = self.one();
        match (&self.at, one) {
            (At::One(on, typed), Some(one)) => {
                window.title = one.name.into();
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                for line in one.about.lines() {
                    wrap(&mut lines, line);
                }
                let now = match one.value.as_str() {
                    "" => "not set",
                    now => now,
                };
                wrap(&mut lines, &format!("Now: {now} ({})", one.from));
                if one.words.is_empty() {
                    wrap(&mut lines, USUAL);
                    let line = Typed::new("New", &one.value, typed.as_deref());
                    window.typed = (!self.saving).then_some(line);
                } else if !self.saving {
                    let rows = one.words.iter().map(|w| (*w).to_owned());
                    window.rows = rows.chain([format!("as usual: {}", one.usual)]).collect();
                    window.on = *on;
                }
                window.foot = "Enter sets it, Esc goes back".into();
            }
            (At::Sections, _) | (_, None) => {
                window.title = "settings".into();
                for wrong in &held.wrong {
                    wrap(&mut lines, wrong);
                }
                wrap(&mut lines, &held.file);
                let row = |(name, about): &(&str, &str)| format!("{name:<11}{about}");
                window.rows = SECTIONS.iter().map(row).collect();
                window.on = self.section;
                window.foot = "Enter opens, Esc closes".into();
            }
            (At::Section, _) => {
                window.title = format!("settings of [{}]", SECTIONS[self.section].0);
                let row = |s: &&Shown| {
                    let name = s.name.split('.').nth(1).unwrap_or(s.name);
                    let value = match s.value.as_str() {
                        "" => "-",
                        value => value,
                    };
                    // The end of a path says more than its beginning.
                    let n = value.chars().count();
                    let value: String = match n > 30 {
                        true => std::iter::once('…')
                            .chain(value.chars().skip(n - 29))
                            .collect(),
                        false => value.into(),
                    };
                    format!("{name:<19}{value:<31}{}", s.from)
                };
                window.rows = self.rows().iter().map(row).collect();
                window.on = self.row;
                window.foot = "Enter changes it, Esc goes back".into();
            }
        }
        window.lines = lines;
        window
    }

    /// The chosen setting by itself, with what holds for it now.
    fn open(&mut self) {
        let Some(one) = self.one() else {
            return;
        };
        self.at = At::One(first(one), None);
    }

    /// What is to be written, if anything; true: the windows close.
    fn meant(&mut self, meant: Meant) -> (Option<Errand>, bool) {
        let asked = std::mem::replace(&mut self.asks, meant == Meant::Ask);
        match (&mut self.at, meant) {
            (At::Sections, Meant::On(i)) => self.section = i,
            (At::Section, Meant::On(i)) => self.row = i,
            (At::One(on, _), Meant::On(i)) => *on = i,
            (At::One(_, typed), Meant::Typed(text)) => {
                *typed = Some(text);
                self.said.clear();
            }
            (_, Meant::Beside) => return (None, true),
            (at, Meant::Back) => {
                self.said.clear();
                match at {
                    At::Sections => return (None, true),
                    At::Section => self.at = At::Sections,
                    At::One(..) => self.at = At::Section,
                }
            }
            (_, Meant::Take) if self.saving || self.held.is_none() || asked => {}
            (At::Sections, Meant::Take) => {
                (self.at, self.row) = (At::Section, 0);
                self.said.clear();
            }
            (At::Section, Meant::Take) => {
                self.said.clear();
                self.open();
            }
            (At::One(..), Meant::Take) => {
                if self.same() {
                    self.at = At::Section;
                } else if let Some((name, value)) = self.chosen() {
                    self.saving = true;
                    self.said.clear();
                    return (Some(Errand::Settings(Some((name, value)))), false);
                }
            }
            _ => {}
        }
        (None, false)
    }
}

/// What of the view follows a setting at once. All else is read when a
/// program starts.
fn followed(name: &str) -> bool {
    let own = ["screen.theme", "screen.delay", "screen.panels"];
    own.contains(&name) || name.starts_with("screen.minutes")
}

impl Snapshot {
    /// The window that is open over all else.
    pub(super) fn over(&self) -> Option<(Over, Window)> {
        let v = &self.view;
        if let Some(window) = self.hold_window() {
            return Some((Over::Pause, window));
        }
        if let Some(form) = &v.form {
            return Some((Over::Record, form.window(self)));
        }
        let board = self.board();
        if let Some(at) = v.help {
            let window = Window {
                title: "keys".into(),
                lines: match board {
                    Some(_) => keys::board_help(self.size),
                    None => keys::wrapped_help(self.size),
                },
                at,
                ..Window::default()
            };
            return Some((Over::Help, window));
        }
        if let Some(open) = &v.settings {
            let room = panes::width(self.size).saturating_sub(4);
            return Some((Over::Settings, open.window(room.min(76))));
        }
        let window = Window {
            title: "colours".into(),
            rows: panels::THEMES.iter().map(|t| t.name.into()).collect(),
            on: board.filter(|b| b.picks())?.theme,
            foot: "Enter keeps, Esc undoes".into(),
            aside: true,
            ..Window::default()
        };
        Some((Over::Colours, window))
    }

    /// The lines of a window that show at most.
    fn within(&self) -> usize {
        match self.board() {
            // Under the first line, over the menu, and in a frame.
            Some(_) => usize::from(self.size.1) - 4,
            None => usize::from(self.rows()),
        }
    }

    /// A key for the open window. False: there is none.
    pub(super) fn over_key(&mut self, code: u8, logs: &Path) -> bool {
        let Some((over, window)) = self.over() else {
            return false;
        };
        let meant = window.key(code, self.within());
        self.over_meant(over, meant, logs);
        true
    }

    /// A letter that is no key, such as one of a name.
    pub(super) fn letter(&mut self, c: char, logs: &Path) {
        if let Some((over, window)) = self.over() {
            self.over_meant(over, window.letter(c), logs);
        }
    }

    /// What the owner of a window makes of what was meant.
    pub(super) fn over_meant(&mut self, over: Over, meant: Meant, logs: &Path) {
        match over {
            Over::Pause => self.hold_meant(meant),
            Over::Record => self.form_meant(meant, logs),
            Over::Help => match meant {
                Meant::At(to) => self.view.help = Some(to),
                Meant::Take | Meant::Back | Meant::Beside => self.view.help = None,
                _ => {}
            },
            Over::Colours => {
                if let Some(board) = &mut self.view.board {
                    board.pick(meant);
                }
            }
            Over::Settings => {
                let Some(open) = &mut self.view.settings else {
                    return;
                };
                let (errand, closes) = open.meant(meant);
                self.view.wants.extend(errand);
                if closes {
                    self.view.settings = None;
                }
            }
        }
    }

    /// The settings, over all that shows.
    pub(super) fn open_settings(&mut self) {
        let (w, h) = panels::LEAST;
        if usize::from(self.size.0) < w || usize::from(self.size.1) < h {
            self.view.said = Some("Too small a screen for the settings: aeon config".into());
            return;
        }
        self.close_menu();
        self.view.settings = Some(Settings::default());
        self.view.wants.push(Errand::Settings(None));
    }

    /// The settings were read, after this change of one if there was any.
    pub(super) fn set(
        &mut self,
        change: Option<(&'static str, Result<Vec<String>, String>)>,
        held: Held,
    ) {
        let open = self.view.settings.as_mut();
        let Some((name, result)) = change else {
            if let Some(open) = open {
                open.held = Some(held);
            }
            return;
        };
        let said = match result {
            Ok(mut said) => {
                if followed(name) {
                    self.follow(name, &held.choices);
                } else {
                    said.push("This screen takes it up when it starts again.".into());
                }
                Ok(said)
            }
            Err(why) => Err(why),
        };
        match self.view.settings.as_mut() {
            Some(open) => {
                (open.held, open.saving) = (Some(held), false);
                if said.is_ok() && matches!(open.at, At::One(..)) {
                    open.at = At::Section;
                }
                open.said = said.unwrap_or_else(|why| vec![why]);
            }
            None => self.view.said = Some(said.map_or_else(|why| why, |said| said.join("  "))),
        }
    }

    /// What is chosen nowhere is as usual again.
    fn follow(&mut self, name: &str, new: &Choices) {
        let roomy = panels::roomy(self.size);
        let v = &mut self.view;
        // Also the panels that wait for a terminal which can show them.
        match (name, v.board.as_mut().or(v.spare.as_mut())) {
            ("screen.delay", _) => v.delay = new.delay.unwrap_or_default(),
            ("screen.theme", Some(board)) => board.theme = new.theme.unwrap_or_default(),
            ("screen.panels", Some(board)) => {
                board.shown = new.shown.unwrap_or([true, true, true, true, roomy]);
            }
            ("screen.theme" | "screen.panels", None) => {}
            _ => v.accounts.minutes = new.minutes.clone(),
        }
    }

    /// The open settings by themselves, where no panels are behind them.
    pub(super) fn settings_screen(&self) -> Option<Screen> {
        let v = &self.view;
        if v.settings.is_none() || v.form.is_some() || v.help.is_some() || self.board().is_some() {
            return None;
        }
        let (_, window) = self.over()?;
        let size = (usize::from(self.size.0), usize::from(self.rows()));
        let mut screen = panels::alone(&window, size, 0, Depth::None, v.unicode);
        if self.has_bar() {
            screen.rows.push(super::bar::bar(self).text);
        }
        Some(screen)
    }

    /// A click where a window is open. False: it is not the window's.
    pub(super) fn over_click(&mut self, hit: Option<Hit>, logs: &Path) -> bool {
        let Some((over, window)) = self.over() else {
            return false;
        };
        self.view.said = None;
        self.over_meant(over, window.click(hit), logs);
        true
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
