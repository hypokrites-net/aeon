// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    board::tests::{ends, has, rows, send, some},
    panels::THEMES,
    tests::errands,
};
use super::*;
use crate::settings::tests::{Trial, set_variable, trial};
use std::fs;

const F4: &[u8] = b"\x1bOS";
const F9: &[u8] = b"\x1b[20~";
const F10: &[u8] = b"\x1b[21~";
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";

struct Home {
    dir: crate::scratch::Scratch,
    _trial: Trial,
}

impl Home {
    fn new(name: &str, text: &str) -> Self {
        let dir = crate::scratch::test_dir(name);
        let trial = trial(&dir, text);
        for name in ["HOME", "LOCALAPPDATA"] {
            set_variable(name, Some(dir.as_os_str().to_owned()));
        }
        Self { dir, _trial: trial }
    }

    fn file(&self) -> String {
        fs::read_to_string(self.dir.join(settings::FILE)).unwrap()
    }
}

/// Click the row that begins with this.
fn pick(s: &mut Snapshot, text: &str) {
    let all = rows(s);
    let starts = ["│  ", "|  ", "│▸ ", "|> "].map(|start| format!("{start}{text}"));
    let place = |row: &String| {
        let at = starts.iter().find_map(|start| row.find(start))?;
        Some(row[..at].chars().count() + 4)
    };
    let mut places = all.iter().map(place).enumerate();
    let (y, x) = places.find_map(|(y, x)| Some((y + 1, x?))).unwrap();
    send(s, format!("\x1b[<0;{x};{y}M").as_bytes());
}

/// The settings are open, and were read.
fn open(s: &mut Snapshot) {
    send(s, F4);
    send(s, F9);
    assert!(has(s, "Reading..."));
    errands(s);
    assert!(has(s, "where Aeon records") && !has(s, "Reading..."));
}

/// All that the open window says, without the ends of its lines: a long path
/// is cut anywhere.
fn told(s: &Snapshot) -> String {
    let (_, window) = s.over().unwrap();
    let all = window.text(200).concat();
    all.split_whitespace().collect()
}

/// The mark is on this row.
fn on(s: &Snapshot, text: &str) -> bool {
    rows(s).iter().any(|r| r.contains(&format!("▸ {text}")))
}

#[test]
fn a_setting_is_changed_in_the_file_and_the_screen_follows() {
    let home = Home::new("windows-theme", "[screen]\ntheme = light # nice\n");
    let mut s = some();
    open(&mut s);
    send(&mut s, DOWN);
    assert!(on(&s, "screen"));
    send(&mut s, b"\r");
    assert!(has(&s, "settings of [screen]") && on(&s, "look"));
    assert!(has(&s, "file, line 2"));
    send(&mut s, DOWN);
    send(&mut s, b"\r");
    // The row of what holds now is the chosen one.
    assert!(has(&s, "The colours of the panels") && on(&s, "light"));
    // A click chooses, and one more on the same row takes it.
    pick(&mut s, "high contrast");
    assert!(on(&s, "high contrast") && !has(&s, "Saving..."));
    pick(&mut s, "high contrast");
    assert!(has(&s, "Saving..."));
    // Enter once more does not write it twice.
    send(&mut s, b"\r");
    assert_eq!(s.view.wants.len(), 1);
    let theme = |s: &Snapshot| THEMES[s.board().unwrap().theme].name;
    assert_ne!(theme(&s), "high contrast");
    errands(&mut s);
    assert!(
        home.file()
            .starts_with("[screen]\ntheme = high contrast # nice\n")
    );
    assert_eq!(theme(&s), "high contrast");
    assert!(has(&s, "settings of [screen]") && has(&s, "screen.theme = high contrast"));
    assert!(on(&s, "theme"), "{:#?}", rows(&s));

    // A line is typed; what can't be is told, and the line stays.
    send(&mut s, DOWN);
    send(&mut s, b"\r20s");
    assert!(has(&s, "New: 20s_"));
    send(&mut s, b"\r");
    errands(&mut s);
    assert!(has(&s, "a time from 100ms to 10s") && has(&s, "New: 20s_"));
    send(&mut s, b"\x7f\x7f\x7f3s\r");
    errands(&mut s);
    assert!(
        home.file().contains("\ndelay = 3000ms\n"),
        "{}",
        home.file()
    );
    assert_eq!(s.view.delay, super::super::Delay::new(3000).unwrap());
    // An empty line takes it out again, and so does the last row of words.
    send(&mut s, b"\r");
    send(&mut s, &[0x7f; 6]);
    send(&mut s, b"\r");
    errands(&mut s);
    assert!(home.file().contains("\n#delay = "), "{}", home.file());
    send(&mut s, b"\x1b[A\r");
    send(&mut s, b"\x1b[F\r");
    errands(&mut s);
    assert!(home.file().contains("#theme = "), "{}", home.file());
    // As usual is what it is then, and the row says so.
    assert_eq!(
        (theme(&s), s.view.delay),
        (THEMES[0].name, Default::default())
    );
    let before = home.file();
    send(&mut s, b"\r");
    assert!(on(&s, "as usual: "), "{:#?}", rows(&s));
    send(&mut s, b"\r");
    assert!(s.errands().is_empty() && has(&s, "settings of [screen]"));
    assert_eq!(home.file(), before);
}

/// What the screen keeps by itself holds again without a line in the file.
#[test]
fn a_line_that_is_taken_out_leaves_what_the_screen_keeps() {
    let home = Home::new("windows-kept", "[screen]\ntheme = light\nminutes = 20\n");
    let state = crate::history::storage::state_of(settings::here(), settings::var).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("view.json"), r#"{"theme": "dark"}"#).unwrap();
    let mut s = some();
    s.view.accounts.minutes = Choices::default().with(settings::here()).minutes;
    let minutes = |s: &Snapshot| {
        s.view
            .accounts
            .minutes
            .values()
            .copied()
            .collect::<Vec<_>>()
    };
    assert_eq!(minutes(&s), [20, 20, 20]);
    for (name, value) in [
        ("screen.theme", None),
        ("screen.panels", Some("agents".to_owned())),
        ("screen.panels", None),
        ("screen.minutes", Some("25".to_owned())),
        ("screen.minutes", None),
    ] {
        s.done(
            Errand::Settings(Some((name, value.clone()))).run(),
            std::time::Instant::now(),
        );
        let shown = s.board().unwrap().shown;
        match (name, value) {
            ("screen.panels", Some(_)) => assert_eq!(shown, [false, false, true, false, false]),
            ("screen.minutes", Some(_)) => assert_eq!(minutes(&s), [25, 25, 25]),
            ("screen.panels", None) => {
                assert_eq!(shown, [true, true, true, true, panels::roomy(s.size)]);
            }
            _ => {}
        }
    }
    assert_eq!(THEMES[s.board().unwrap().theme].name, "dark");
    assert!(minutes(&s).is_empty());
    assert!(home.file().contains("#theme = "));
}

#[test]
fn escape_goes_back_window_by_window_and_a_click_beside_closes_all() {
    let _home = Home::new("windows-back", "");
    let mut s = some();
    open(&mut s);
    send(&mut s, b"\r\r");
    assert!(has(&s, "ledger.folder"));
    // Enter alone changes nothing.
    send(&mut s, b"\r");
    assert!(s.errands().is_empty() && has(&s, "settings of [ledger]"));
    // Something typed is not lost unasked, and `q` is a letter there.
    for leave in [ESC, b"\x1b[<0;1;2M".as_slice()] {
        send(&mut s, "\r~/quéx".as_bytes());
        assert!(has(&s, "New: ~/quéx_"), "{:#?}", rows(&s));
        send(&mut s, leave);
        assert!(has(&s, "would be lost"));
        send(&mut s, b"x");
        assert!(has(&s, "New: ~/quéx_") && !has(&s, "would be lost"));
        send(&mut s, leave);
        send(&mut s, leave);
        if leave == ESC {
            assert!(has(&s, "settings of [ledger]"));
        }
    }
    assert!(s.view.settings.is_none(), "beside it is out of all of them");
    open(&mut s);
    send(&mut s, b"\r");
    send(&mut s, ESC);
    assert!(has(&s, "providers  which show"));
    send(&mut s, ESC);
    assert!(s.view.settings.is_none() && has(&s, "agents and tasks"));
    open(&mut s);
    assert!(ends(&mut s, F10));
}

/// The screen goes on with the ledger that it shows: a part of what it writes
/// would go to another one.
#[test]
fn another_ledger_is_for_the_next_start() {
    let home = Home::new("windows-ledger", "");
    let mut s = some();
    let before = settings::here().path("ledger.folder");
    open(&mut s);
    // Nothing says where a folder begins that is not whole.
    send(&mut s, b"\r\rnew\r");
    errands(&mut s);
    assert!(told(&s).contains("wholepath"), "{}", told(&s));
    assert!(!home.file().contains("folder = "));
    send(&mut s, b"\x7f\x7f\x7f~/new\r");
    errands(&mut s);
    assert!(
        home.file().contains("\nfolder = ~/new\n"),
        "{}",
        home.file()
    );
    assert!(has(&s, "This screen takes it up when it starts again."));
    assert!(has(&s, "file, line"), "the window says what the file says");
    assert_eq!(settings::here().path("ledger.folder"), before);
}

#[test]
fn what_is_wrong_in_the_file_is_told_and_can_be_mended() {
    let home = Home::new("windows-wrong", "[screen]\ndelay = never\n");
    let mut s = some();
    open(&mut s);
    assert!(
        told(&s).contains("line2:screen.delaycan'tbe"),
        "{}",
        told(&s)
    );
    send(&mut s, DOWN);
    send(&mut s, b"\r");
    send(&mut s, DOWN);
    send(&mut s, DOWN);
    send(&mut s, b"\r4s\r");
    errands(&mut s);
    assert!(home.file().contains("delay = 4000ms"));
    send(&mut s, ESC);
    assert!(!told(&s).contains("line2:"), "{}", told(&s));
}

/// It may be closed before the disk has answered.
#[test]
fn what_came_of_a_change_is_said_also_without_its_window() {
    let home = Home::new("windows-closed", "");
    let mut s = some();
    open(&mut s);
    send(&mut s, DOWN);
    send(&mut s, b"\r");
    send(&mut s, DOWN);
    send(&mut s, DOWN);
    send(&mut s, b"\r5s\r");
    let all = s.errands();
    for _ in 0..3 {
        send(&mut s, ESC);
    }
    assert!(s.view.settings.is_none());
    for errand in all {
        s.done(errand.run(), std::time::Instant::now());
    }
    assert!(
        home.file().contains("\ndelay = 5000ms\n"),
        "{}\n{:#?}",
        home.file(),
        rows(&s)
    );
    assert!(has(&s, "screen.delay = 5000ms"), "{:#?}", rows(&s));
}

#[test]
fn without_panels_the_window_stands_alone_and_without_room_a_command_is_named() {
    let _home = Home::new("windows-classic", "");
    let mut s = some();
    s.view.board = None;
    s.size = (80, 24);
    open(&mut s);
    let all = rows(&s);
    assert_eq!(all.len(), 24);
    assert!(all.iter().all(|r| r.is_ascii()), "{all:#?}");
    assert!(all.iter().any(|r| r.contains("> ledger ")) && all[23].contains("Esc"));
    pick(&mut s, "identity ");
    pick(&mut s, "identity ");
    assert!(has(&s, "settings of [identity]"));
    send(&mut s, b"\x1b[<0;1;1M");
    assert!(s.view.settings.is_none());
    s.size = (79, 24);
    send(&mut s, F4);
    send(&mut s, F9);
    assert!(s.view.settings.is_none() && has(&s, "aeon config"));
}
