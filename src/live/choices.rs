// SPDX-License-Identifier: BSD-3-Clause
//! What the user chose in the view and finds again at the next start.
use super::{
    accounts,
    delay::Delay,
    feed,
    panels::{Edge, Panel, Sizes, THEMES},
};
use crate::settings::{self, Settings};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, io, path::Path};

const FILE: &str = "view.json";
const DELAY: &str = "refresh_ms";
const MINUTES: &str = "account_minutes";
const THEME: &str = "theme";
const HIDDEN: &str = "hidden_panels";
const SIZES: &str = "panel_sizes";

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Choices {
    pub delay: Option<Delay>,
    /// How many minutes the account figures of a provider stand.
    pub minutes: BTreeMap<String, u32>,
    /// The colours of the panels, and which of these show.
    pub theme: Option<usize>,
    pub shown: Option<[bool; 5]>,
    /// Where the borders between them were moved to.
    pub sizes: Option<Sizes>,
}

impl Choices {
    /// The last ones; nothing where nothing valid is kept.
    pub fn kept(state: &Path) -> Self {
        let all = read(state);
        let delay = all.get(DELAY).and_then(Value::as_u64);
        let minutes = all.get(MINUTES).and_then(Value::as_object);
        let name = all.get(THEME).and_then(Value::as_str);
        let theme = |name| THEMES.iter().position(|t| t.name == name);
        let hidden = all.get(HIDDEN).and_then(Value::as_array);
        let shown = |hidden: &Vec<Value>| [1, 2, 3, 4, 5].map(|n| !hidden.iter().any(|h| *h == n));
        let sizes = |all: &Map<String, Value>| {
            let size = |&(edge, name): &(Edge, &str)| {
                let share = all.get(name)?.as_u64().filter(|n| *n <= 1000)?;
                Some((edge, share as u16))
            };
            Edge::ALL.iter().filter_map(size).collect()
        };
        let valid =
            |(name, n): (&String, &Value)| Some((name.clone(), accounts::valid(n.as_u64()?)?));
        Self {
            delay: delay.and_then(|ms| Delay::new(ms.try_into().ok()?)),
            minutes: minutes.into_iter().flatten().filter_map(valid).collect(),
            theme: name.and_then(theme),
            shown: hidden.map(shown),
            sizes: all.get(SIZES).and_then(Value::as_object).map(sizes),
        }
    }

    /// With what the settings file of the account says, which goes first.
    pub fn with(mut self, settings: &Settings) -> Self {
        let theme = settings.value("screen.theme");
        let theme = theme.and_then(|name| THEMES.iter().position(|t| t.name == name));
        let delay = settings.value("screen.delay").and_then(Delay::parse);
        let shown = settings.values("screen.panels");
        let shown = shown.map(|names| {
            Panel::ALL.map(|p| {
                names
                    .iter()
                    .any(|name| *name == settings::panel(p as usize))
            })
        });
        self.theme = theme.or(self.theme);
        self.delay = delay.or(self.delay);
        self.shown = shown.or(self.shown);
        for (title, own) in feed::minutes() {
            let said = settings.value(own).or(settings.value("screen.minutes"));
            let said = said.and_then(|n| accounts::valid(n.parse().ok()?));
            self.minutes.extend(said.map(|n| (title.to_owned(), n)));
        }
        self
    }

    /// Those of the settings that these are, by their names there.
    pub fn named(&self) -> BTreeMap<&'static str, String> {
        let mut out = BTreeMap::new();
        out.extend(self.delay.map(|d| ("screen.delay", d.to_string())));
        let theme = self.theme.and_then(|i| THEMES.get(i));
        out.extend(theme.map(|t| ("screen.theme", t.name.to_owned())));
        out.extend(
            self.shown
                .map(|shown| ("screen.panels", panels(shown).join(", "))),
        );
        for (title, name) in feed::minutes() {
            out.extend(self.minutes.get(title).map(|n| (name, n.to_string())));
        }
        out
    }

    /// Take out those that the settings file has a line for, as they are
    /// changed there: each choice is kept in one place.
    fn of_file(&mut self, settings: &Settings) -> Vec<(&'static str, Option<Vec<String>>)> {
        let mut out = Vec::new();
        if settings.has("screen.delay") {
            let delay = self.delay.take().map(|d| vec![d.to_string()]);
            out.extend(delay.map(|d| ("screen.delay", Some(d))));
        }
        if settings.has("screen.theme") {
            let theme = self.theme.take().and_then(|i| THEMES.get(i));
            out.extend(theme.map(|t| ("screen.theme", Some(vec![t.name.to_owned()]))));
        }
        if settings.has("screen.panels") {
            let shown = self.shown.take().map(panels);
            out.extend(shown.map(|names| ("screen.panels", Some(names))));
        }
        for (title, name) in feed::minutes() {
            if settings.has(name) || settings.has("screen.minutes") {
                let minutes = self.minutes.remove(title).map(|n| n.to_string());
                // A line of its own only for what that of all does not say.
                let said = settings.value(name).or(settings.value("screen.minutes"));
                let new = minutes.filter(|n| Some(&**n) != said);
                out.extend(new.map(|n| (name, Some(vec![n]))));
            }
        }
        out
    }

    /// Those that `old` does not hold.
    pub fn since(&self, old: &Self) -> Self {
        let new = self
            .minutes
            .iter()
            .filter(|(p, n)| old.minutes.get(*p) != Some(n));
        Self {
            delay: self.delay.filter(|_| self.delay != old.delay),
            minutes: new.map(|(p, n)| (p.clone(), *n)).collect(),
            theme: self.theme.filter(|_| self.theme != old.theme),
            shown: self.shown.filter(|_| self.shown != old.shown),
            sizes: self.sizes.clone().filter(|_| self.sizes != old.sizes),
        }
    }

    /// Go along from `old` to `new`, where these two differ.
    pub fn follow(&mut self, old: &Self, new: &Self) {
        let changed = new.since(old);
        self.delay = changed.delay.or(self.delay);
        self.theme = changed.theme.or(self.theme);
        self.shown = changed.shown.or(self.shown);
        let gone =
            |name: &String| old.minutes.contains_key(name) && !new.minutes.contains_key(name);
        self.minutes.retain(|name, _| !gone(name));
        self.minutes.extend(changed.minutes);
    }

    /// Where each is kept: in the settings file, when that sets it, else in
    /// the state folder beside what else its file holds.
    pub fn keep(mut self, state: &Path) -> io::Result<()> {
        let there = self.of_file(&Settings::now());
        let done = match there.is_empty() {
            true => Ok(()),
            false => settings::set(&there).map_err(io::Error::other),
        };
        if self == Self::default() {
            return done;
        }
        let mut all = read(state);
        if let Some(delay) = self.delay {
            all.insert(DELAY.into(), delay.ms().into());
        }
        if let Some(theme) = self.theme.and_then(|i| THEMES.get(i)) {
            all.insert(THEME.into(), theme.name.into());
        }
        if let Some(shown) = self.shown {
            let hidden = (1..=5).filter(|n| !shown[n - 1]).map(Value::from);
            all.insert(HIDDEN.into(), hidden.collect());
        }
        if let Some(sizes) = self.sizes {
            let named = Edge::ALL.iter().filter_map(|(edge, name)| {
                let share = *sizes.get(edge)?;
                Some(((*name).to_owned(), Value::from(share)))
            });
            all.insert(SIZES.into(), Value::Object(named.collect()));
        }
        if !self.minutes.is_empty() {
            let old = all.get(MINUTES).and_then(Value::as_object);
            let mut minutes = old.cloned().unwrap_or_default();
            minutes.extend(self.minutes.into_iter().map(|(p, n)| (p, n.into())));
            all.insert(MINUTES.into(), minutes.into());
        }
        let text = format!("{}\n", Value::Object(all));
        crate::files::replace(&state.join(FILE), text.as_bytes())?;
        done
    }
}

/// The names of the panels that show.
fn panels(shown: [bool; 5]) -> Vec<String> {
    let all = Panel::ALL.into_iter().map(|p| p as usize);
    all.filter(|at| shown[*at])
        .map(|at| settings::panel(at).to_owned())
        .collect()
}

fn read(state: &Path) -> Map<String, Value> {
    let text = std::fs::read(state.join(FILE)).ok();
    let all = text.and_then(|t| serde_json::from_slice(&t).ok());
    all.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_choices_are_kept_beside_what_the_file_holds() {
        let dir = crate::scratch::test_dir("choices");
        let delay = |ms| Choices {
            delay: Delay::new(ms),
            ..Default::default()
        };
        let of = |p: &str, n| Choices {
            minutes: BTreeMap::from([(p.to_owned(), n)]),
            ..Default::default()
        };
        assert_eq!(Choices::kept(&dir), Choices::default());
        let path = dir.join(FILE);
        let odd = r#"{"later":[1],"refresh_ms":50,
            "account_minutes":{"a":0,"b":91,"c":"5","d":1.5,"e":90,"f":-1}}"#;
        std::fs::write(&path, odd).unwrap();
        assert_eq!(Choices::kept(&dir), of("e", 90), "out of range");
        delay(700).keep(&dir).unwrap();
        of("e", 1).keep(&dir).unwrap();
        // Another view chose for another provider: both stand.
        of("g", 30).keep(&dir).unwrap();
        let kept = Choices::kept(&dir);
        assert_eq!(kept.delay, Delay::new(700));
        let minutes = kept.minutes.iter().map(|(p, n)| (p.as_str(), *n));
        assert_eq!(minutes.collect::<Vec<_>>(), [("e", 1), ("g", 30)]);
        assert!(std::fs::read_to_string(&path).unwrap().contains("later"));
        std::fs::write(&path, "{").unwrap();
        assert_eq!(Choices::kept(&dir), Choices::default());
        delay(800).keep(&dir).unwrap();
        assert_eq!(Choices::kept(&dir), delay(800));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What the settings file says goes first, for all providers or for one.
    #[test]
    fn the_settings_file_goes_before_what_the_screen_keeps() {
        let home = crate::scratch::test_dir("choices-settings");
        let text = "[screen]\ndelay = 3s\ntheme = light\npanels = agents, ledger\nminutes = 20\n\
                    minutes-grok = 5";
        let trial = crate::settings::tests::trial(&home, text);
        let kept = Choices {
            delay: Delay::new(700),
            theme: Some(0),
            shown: Some([true; 5]),
            minutes: BTreeMap::from([("Codex (OpenAI)".into(), 9), ("other".into(), 8)]),
            sizes: Some(Sizes::from([(Edge::Columns, 620)])),
        };
        let with = kept.clone().with(settings::here());
        assert_eq!(with.delay, Delay::new(3000));
        assert_eq!(THEMES[with.theme.unwrap()].name, "light");
        assert_eq!(with.shown, Some([false, false, true, false, true]));
        assert_eq!(with.sizes, kept.sizes);
        let minutes = with.minutes.iter().map(|(p, n)| (p.as_str(), *n));
        let minutes: Vec<_> = minutes.collect();
        let all = [
            ("Codex (OpenAI)", 20),
            ("Gemini-AG (Google)", 20),
            ("Grok (xAI)", 5),
            ("other", 8),
        ];
        assert_eq!(minutes, all);
        drop(trial);
        let _trial = crate::settings::tests::trial(&home, "");
        assert_eq!(kept.clone().with(settings::here()), kept);
        let named = kept.named();
        assert_eq!(
            named["screen.panels"],
            "computer, providers, agents, events, ledger"
        );
        assert_eq!(named["screen.minutes-codex"], "9");
        assert_eq!(
            (&*named["screen.delay"], &*named["screen.theme"]),
            ("700ms", "btop")
        );
    }

    /// The minutes of all that the file says already need no line for each.
    #[test]
    fn a_provider_has_its_own_line_only_when_it_differs() {
        let home = crate::scratch::test_dir("choices-minutes");
        let _trial = crate::settings::tests::trial(&home, "[screen]\nminutes = 20\n");
        let of = |codex, grok| Choices {
            minutes: BTreeMap::from([
                ("Codex (OpenAI)".into(), codex),
                ("Grok (xAI)".into(), grok),
            ]),
            ..Choices::default()
        };
        let file = || std::fs::read_to_string(home.join(".aeonrc")).unwrap();
        of(20, 20).keep(&home.join("state")).unwrap();
        assert_eq!(file(), "[screen]\nminutes = 20\n");
        of(20, 7).keep(&home.join("state")).unwrap();
        assert!(!file().contains("minutes-codex = ") && file().contains("minutes-grok = 7"));
        // Back to that of all: its own line says it.
        of(20, 20).keep(&home.join("state")).unwrap();
        assert!(file().contains("minutes-grok = 20"), "{}", file());
        assert!(!home.join("state").exists());
    }

    /// What was changed elsewhere is gone along with, and all else stays.
    #[test]
    fn only_what_differs_is_followed() {
        let of = |delay, theme, minutes: &[(&str, u32)]| Choices {
            delay: Delay::new(delay),
            theme: Some(theme),
            minutes: minutes.iter().map(|(p, n)| ((*p).to_owned(), *n)).collect(),
            ..Choices::default()
        };
        let old = of(1000, 0, &[("a", 1), ("b", 2), ("c", 3)]);
        let shown = Some([true, false, true, false, true]);
        let new = Choices {
            shown,
            ..of(1000, 1, &[("a", 1), ("b", 9)])
        };
        let mut known = of(700, 0, &[("a", 5), ("b", 2), ("c", 3), ("d", 4)]);
        known.follow(&old, &new);
        let expected = Choices {
            shown,
            ..of(700, 1, &[("a", 5), ("b", 9), ("d", 4)])
        };
        assert_eq!(known, expected);
    }

    /// Each choice stands in one place: in the settings file when that has a
    /// line for it, which is changed, else in the state folder.
    #[test]
    fn a_choice_is_kept_where_it_stands() {
        let home = crate::scratch::test_dir("choices-place");
        let text = "[screen]\ntheme = light # nice\nminutes = 20\npanels = agents\n";
        let _trial = crate::settings::tests::trial(&home, text);
        let state = home.join("state");
        let new = || Choices {
            delay: Delay::new(700),
            theme: THEMES.iter().position(|t| t.name == "dark"),
            shown: Some([true, false, true, false, false]),
            minutes: BTreeMap::from([("Grok (xAI)".into(), 7)]),
            sizes: Some(Sizes::new()),
        };
        new().keep(&state).unwrap();
        let file = std::fs::read_to_string(home.join(".aeonrc")).unwrap();
        let start = "[screen]\ntheme = dark # nice\nminutes = 20\npanels = computer, agents\n";
        assert!(file.starts_with(start), "{file}");
        assert!(file.ends_with("\nminutes-grok = 7\n"), "{file}");
        let kept = Choices::kept(&state);
        assert_eq!(kept.delay, Delay::new(700));
        assert_eq!((kept.theme, kept.shown), (None, None));
        assert!(kept.minutes.is_empty() && kept.sizes.is_some());
        // Without a line in it the file stays as it is, or away.
        std::fs::remove_file(home.join(".aeonrc")).unwrap();
        new().keep(&state).unwrap();
        assert_eq!(Choices::kept(&state), new());
        let all = std::fs::read_dir(&*home)
            .unwrap()
            .map(|e| e.unwrap().file_name());
        let mut all: Vec<_> = all.collect();
        all.sort();
        assert_eq!(all, [".aeonrc.lock", "state"]);
    }

    #[test]
    fn only_what_changed_is_kept() {
        let old = Choices {
            delay: Delay::new(500),
            minutes: BTreeMap::from([("a".into(), 5), ("b".into(), 6)]),
            theme: None,
            shown: None,
            sizes: None,
        };
        assert_eq!(old.since(&old), Choices::default());
        let mut new = old.clone();
        new.minutes.insert("b".into(), 7);
        let changed = new.since(&old);
        assert_eq!(changed.delay, None, "`--refresh` is for this time only");
        assert_eq!(changed.minutes, BTreeMap::from([("b".into(), 7)]));
        new.delay = Delay::new(600);
        assert_eq!(new.since(&old).delay, Delay::new(600));
    }

    #[test]
    fn moved_borders_are_found_again_and_a_reset_forgets_them() {
        let dir = crate::scratch::test_dir("choices-sizes");
        let of = |sizes: Sizes| Choices {
            sizes: Some(sizes),
            ..Default::default()
        };
        let moved = Sizes::from([(Edge::Columns, 620), (Edge::NarrowLists, 1000)]);
        of(moved.clone()).keep(&dir).unwrap();
        assert_eq!(Choices::kept(&dir).sizes, Some(moved));
        of(Sizes::new()).keep(&dir).unwrap();
        assert_eq!(Choices::kept(&dir).sizes, Some(Sizes::new()));
        let odd = r#"{"panel_sizes":{"columns":1001,"events":-1,"later":5,"computer":300}}"#;
        std::fs::write(dir.join(FILE), odd).unwrap();
        let kept = Choices::kept(&dir).sizes.unwrap();
        assert_eq!(kept, Sizes::from([(Edge::Computer, 300)]));
    }
}
