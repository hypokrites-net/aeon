// SPDX-License-Identifier: BSD-3-Clause
//! The windows with somebody at them who types what a test says.
use super::super::tests::{Stage, flat, stage_with_rest, state};
use super::super::{ask::SET, look::State, look::look};
use super::*;
use crate::settings;
use std::collections::VecDeque;
use std::fs;

const DOWN: char = '\u{e}';
const ESC: char = '\u{1b}';
/// A click beside the window.
const BESIDE: char = '\u{1}';
const STOP: char = '\u{3}';
/// The key after it is typed before the next window shows.
const AHEAD: char = '\u{2}';

struct Hand {
    keys: VecDeque<char>,
    /// Every window as it was shown, with its title and place.
    seen: Vec<String>,
    /// The windows that were left for something on the terminal.
    aways: Vec<String>,
    /// Those that said that something takes its time.
    busy: Vec<String>,
}

impl Hand {
    fn new(keys: &str) -> Self {
        Self {
            keys: keys.chars().collect(),
            seen: Vec::new(),
            aways: Vec::new(),
            busy: Vec::new(),
        }
    }

    /// The titles in the order in which they came, each once in a row.
    fn titles(&self) -> Vec<&str> {
        let mut all: Vec<_> = self
            .seen
            .iter()
            .map(|w| w.split('|').next().unwrap())
            .collect();
        all.dedup();
        all
    }

    fn last(&self) -> &str {
        self.seen.last().unwrap()
    }
}

impl Show for Hand {
    fn busy(&mut self, window: &Window) -> io::Result<()> {
        assert_eq!(window.text(ROOM), ["Looking. This changes nothing."]);
        self.busy.push(window.title.clone());
        Ok(())
    }

    fn fresh(&mut self) {
        while self.keys.front() == Some(&AHEAD) {
            self.keys.drain(..2);
        }
    }

    fn show(&mut self, window: &Window) -> io::Result<Heard> {
        for line in window.lines.iter().chain(&window.rows) {
            assert!(line.chars().count() <= ROOM, "{line}");
        }
        let text = window.text(ROOM).join("\n");
        self.seen
            .push(format!("{}|{}|{text}", window.title, window.place));
        while let Some(key) = self.keys.pop_front() {
            let meant = match key {
                STOP => return Ok(Heard::Stop),
                '\t' => return Ok(Heard::Skip),
                BESIDE => window.beside(),
                AHEAD => continue,
                key if key.is_ascii() => window.key(key as u8, 18),
                key => window.letter(key),
            };
            if meant != Meant::Nothing {
                return Ok(Heard::Meant(meant));
            }
        }
        Ok(Heard::Stop)
    }

    fn away(&mut self, work: &mut dyn FnMut()) -> io::Result<()> {
        self.aways.push(self.titles().last().unwrap().to_string());
        work();
        Ok(())
    }
}

fn typed(stage: &Stage, keys: &str) -> (Hand, String) {
    let mut hand = Hand::new(keys);
    let set = run(&stage.world, &mut hand).unwrap();
    assert!(hand.keys.is_empty(), "{:?}: {}", hand.keys, hand.last());
    (hand, set.join("\n"))
}

/// Enter to every window does what Enter to every line does.
#[test]
fn enter_alone_sets_the_same_as_the_lines() {
    let lines = Stage::whole("setup-same-lines", None);
    lines.answer(&[""; 9]);
    let file = lines.file();
    let (root, own) = (lines.root(), lines.home.to_path_buf());
    let person = lines.person(&root);
    drop(lines);

    let stage = Stage::whole("setup-same-windows", None);
    let mut hand = Hand::new(&"\r".repeat(20));
    let set = run(&stage.world, &mut hand).unwrap().join("\n");
    assert_eq!(stage.file(), file);
    assert_eq!(stage.person(&stage.root()), person);
    let below = |root: std::path::PathBuf, home: &std::path::Path| {
        root.strip_prefix(home).unwrap().to_owned()
    };
    assert_eq!(below(stage.root(), &stage.home), below(root, &own));
    assert!(look(&stage.world).whole() && set.contains(SET), "{set}");
    assert_eq!(
        hand.titles(),
        [
            "what this Aeon has",
            "where Aeon records",
            "your key",
            "when your key is lost",
            "the screen",
            "a note outside",
            "names for your accounts",
            "what was set",
        ]
    );
    // Before the first window and before the list, which take a while.
    assert_eq!(hand.busy, ["what this Aeon has", "what was set"]);
    // Only the keeper of a key asks on the terminal itself.
    assert_eq!(hand.aways, ["your key", "when your key is lost"]);
    let places = hand.seen.iter().filter_map(|w| w.split('|').nth(1));
    let mut places: Vec<_> = places.filter(|p| !p.is_empty()).collect();
    places.dedup();
    let steps: Vec<_> = (1..=6).map(|n| format!("step {n} of 6")).collect();
    assert_eq!(places, steps);
    // What the terminal keeps is what the last window said.
    let last = hand.last().split('|').nth(2).unwrap();
    assert_eq!(flat(last), flat(&set));
    // A second time there is one window, and nothing to ask.
    let (hand, said) = typed(&stage, "\r");
    assert_eq!(hand.seen.len(), 1);
    assert!(said.starts_with(SET), "{said}");
}

#[test]
fn escape_goes_back_a_question_and_a_step() {
    let stage = stage_with_rest("setup-windows-back");
    // The first window, then the name; back from the next question to it.
    let (hand, _) = typed(&stage, &format!("\rbea\r{ESC}{STOP}"));
    assert_eq!(hand.titles(), ["what this Aeon has", "your key"]);
    assert!(hand.last().contains("> bea_"), "{}", hand.last());
    assert_eq!(stage.person(&stage.root()), None);
    // From the first question of a step to what was found, and out of it.
    let (hand, said) = typed(&stage, &format!("\r{ESC}{ESC}"));
    assert_eq!(
        hand.titles(),
        ["what this Aeon has", "your key", "what this Aeon has"]
    );
    assert!(said.contains("Skipped") && said.contains("aeon identity create"));

    // A skipped step is asked again, one that is done says what came of it.
    let text = "[ledger]\nfolder = ~/own\n[screen]\nlook = classic\ndelay = 1s\nminutes = 9\n\
                [providers]\naccount-codex = work\n";
    fs::write(stage.home.join(settings::FILE), text).unwrap();
    settings::renew();
    let (hand, _) = typed(&stage, &format!("\r\t{ESC}\r\r\r{ESC}{STOP}"));
    assert_eq!(
        hand.titles(),
        [
            "what this Aeon has",
            "your key",
            "a note outside",
            "your key",
            "when your key is lost",
            "your key"
        ]
    );
    let same = "The same without setup: -> aeon identity create NAME --kind person";
    let last = flat(hand.last());
    assert!(last.contains("Done: ana") && last.contains(same), "{last}");
    assert_eq!(stage.person(&stage.root()).as_deref(), Some("ana"));
}

#[test]
fn what_is_typed_takes_the_usual_answers_place_and_is_not_lost_unasked() {
    let stage = Stage::whole("setup-windows-typed", None);
    let before = stage.all();
    for leave in [ESC, BESIDE] {
        // Asked, and any other key goes on with what was typed.
        let (hand, _) = typed(&stage, &format!("\r~/é{leave}x{STOP}"));
        let asked = &hand.seen[hand.seen.len() - 2];
        assert!(asked.contains("> ~/é_") && asked.contains("would be lost"));
        assert!(hand.last().contains("> ~/é_") && !hand.last().contains("lost"));
        // Twice, and it is left: back to the first window.
        let (hand, _) = typed(&stage, &format!("\r~/a{leave}{leave}{STOP}"));
        assert_eq!(hand.titles().last(), Some(&"what this Aeon has"));
    }
    // Nobody meant the usual answer who wiped it out.
    let long = stage.world.root().unwrap().display().to_string().len();
    let wipe = "\u{7f}".repeat(long);
    let (hand, _) = typed(&stage, &format!("\r{wipe}\r{STOP}"));
    assert!(flat(hand.last()).contains("this needs an answer"));
    // An answer that can't be is told, and the line stays.
    let (hand, _) = typed(&stage, &format!("\rsk-{}\r{STOP}", "a1B2".repeat(12)));
    assert!(hand.last().contains("key or a password"), "{}", hand.last());
    assert!(!hand.last().contains("a1B2a1B2a1B2"), "{}", hand.last());
    assert_eq!(stage.all(), before, "nothing was answered");
    // Another answer than the usual one.
    typed(&stage, &format!("\r~/mine\r{STOP}"));
    assert_eq!(stage.root(), stage.home.join("mine"));
    assert!(stage.home.join("mine").is_dir());
}

#[test]
fn a_row_is_chosen_by_the_arrows_and_a_click() {
    let mut stage = stage_with_rest("setup-windows-program");
    let own = stage.world.programs();
    fs::create_dir_all(&own).unwrap();
    stage.world.path = Some(own.clone().into());
    let copy = own.join(crate::install::NAME);
    // Enter alone leaves everything as it is.
    typed(&stage, &format!("\r\r{STOP}"));
    assert!(!copy.exists());
    let (hand, said) = typed(&stage, &format!("\r{DOWN}\r{STOP}"));
    assert!(hand.seen.iter().any(|w| w.contains("> yes")));
    assert!(copy.exists() && said.contains("Set:"), "{said}");
}

/// Enter once too often answers no question that was not there yet.
#[test]
fn what_is_typed_ahead_answers_no_window() {
    let stage = Stage::whole("setup-windows-ahead", None);
    let before = stage.all();
    let (hand, _) = typed(&stage, &format!("{AHEAD}\r\r{AHEAD}\r{AHEAD}y{STOP}"));
    assert_eq!(hand.titles(), ["what this Aeon has", "where Aeon records"]);
    assert_eq!(stage.all(), before);
}

#[test]
fn a_step_that_fails_begins_again_and_a_stop_leaves_whole_steps() {
    let stage = stage_with_rest("setup-windows-fails");
    let fake = crate::sign::fake::Fake::of(&stage.root());
    fake.fail(Some("the person said no"));
    let (hand, _) = typed(&stage, &format!("\r\r\r{STOP}"));
    assert!(flat(hand.last()).contains("That did not work: the person said no"));
    assert!(hand.last().contains("> ana_"), "{}", hand.last());
    assert_eq!(stage.person(&stage.root()), None);
    fake.fail(None);
    let (_, said) = typed(&stage, &format!("\r\r\r\r\t{STOP}"));
    assert_eq!(stage.person(&stage.root()).as_deref(), Some("ana"));
    let words = flat(&said);
    assert!(words.contains("Set: your key ana"), "{said}");
    assert!(
        words.contains("aeon identity recovery --file FILE"),
        "{said}"
    );
}

#[test]
fn a_broken_file_has_one_window_and_a_worker_none() {
    let mut stage = Stage::whole("setup-windows-broken", Some("[ledger]\nfoldr = ~/a\n"));
    let before = stage.all();
    let (hand, said) = typed(&stage, "\r");
    assert_eq!(hand.seen.len(), 1);
    for text in [hand.last(), &said] {
        let words = flat(text);
        assert!(words.contains("The settings come first"), "{text}");
        assert!(words.contains("line 2: ") && words.contains("put a # before"));
    }
    assert_eq!(state(&look(&stage.world), "settings"), Some(State::Wrong));
    stage.world.worker = true;
    let mut hand = Hand::new("\r");
    assert!(run(&stage.world, &mut hand).is_err() && hand.seen.is_empty());
    assert_eq!(stage.all(), before);
}
