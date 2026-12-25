// SPDX-License-Identifier: BSD-3-Clause
//! Both views side by side: what each draws in its menus and its help, and
//! what each key and each click does, in the same states and at the same
//! widths. Nothing here asks the list of entries what it gave: every
//! comparison reads the rows that a view wrote for the terminal.
use super::super::{
    accounts::Accounts,
    bar,
    board::{
        Board,
        tests::{rows, send},
    },
    jobs::Pick,
    keys::{self, Act, KEYS},
    panels::{Depth, Hit, Rect},
    render,
    tests::process_fixture,
    windows::Over,
};
use super::*;

const LOGS: &str = "tests/fixtures/top";
const WIDTHS: [u16; 4] = [60, 80, 120, 200];

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Nothing,
    Task,
    /// A task, as the view starts: the Actions are off.
    Off,
    Actions,
    View,
    Priority,
    Searching,
    /// The runs of a count, and one of them opened.
    Window,
    Opened,
    Detail,
    /// The Actions over open details.
    Both,
    Help,
    Form,
    Settings,
    /// Something is asked, was answered, or is wrong while a menu is open.
    Question,
    Said,
    Warning,
    /// A search that is kept.
    Filtered,
}

const STATES: [State; 18] = [
    State::Nothing,
    State::Task,
    State::Off,
    State::Actions,
    State::View,
    State::Priority,
    State::Searching,
    State::Window,
    State::Opened,
    State::Detail,
    State::Both,
    State::Help,
    State::Form,
    State::Settings,
    State::Question,
    State::Said,
    State::Warning,
    State::Filtered,
];

/// What only the panels have: selecting a pane, showing, hiding and resizing
/// it, and the colours.
const PANES: &[u8] = b"\tcoaed123450m";

/// A view in this state: the plain table, or the panels where they have room.
fn view(state: State, width: u16, panels: bool) -> Snapshot {
    let mut s = process_fixture();
    s.view.actions = state != State::Off;
    s.view.accounts = Accounts::new(std::time::Instant::now(), Default::default());
    s.outcomes = super::super::outcomes::tests::day(s.now, [3, 2, 1, 1]);
    if state == State::Form {
        // A run that ended: in the table a row of its own, in the panels an
        // event, and feedback on its provider opens the same form in both.
        let end = serde_json::json!({"event":"end","agent":"Codex","run_id":"run-1",
            "result":"landed","ts":"2026-12-17T11:59:00Z"});
        s.strikes = std::sync::Arc::new(crate::strike::Strikes::from_events(&[end]));
    }
    s.size = (width, 40);
    if panels {
        s.view.board = Some(Board::new(Depth::None));
    }
    s.reconcile();
    let picks = s.picks();
    let task = picks.iter().find(|p| matches!(p, Pick::Job(..))).unwrap();
    s.view.selected = Some(task.clone());
    let typed: &[u8] = match state {
        State::Nothing | State::Task | State::Off => b"",
        State::Actions => b"\x1bOR",
        State::View => b"\x1bOS",
        State::Priority => b"\x1bOR\x1b[20~",
        State::Searching => b"/o",
        State::Window => b"n",
        State::Opened => b"n\r",
        State::Detail => b"\r",
        State::Both => b"\r\x1bOR",
        State::Settings => b"\x1bOS\x1b[20~",
        State::Question => b"\x1bOR\x1b[18~",
        State::Said => b"\x1bOS\x1b[18~\x1b[18~",
        State::Warning => b"\x1bOR",
        State::Filtered => b"/o\r",
        State::Help => b"?",
        State::Form => {
            s.view.selected = Some(Pick::Provider(task.provider().to_owned()));
            b"f"
        }
    };
    send(&mut s, typed);
    let v = &mut s.view;
    match state {
        State::Nothing => {
            // Before the first look there is no row to select.
            v.waiting = true;
            v.selected = None;
        }
        State::Warning => v.warning = Some("the settings can't be read".into()),
        State::Question => assert!(v.confirm.is_some() && v.menu.is_some()),
        State::Said => assert!(v.said.is_some() && v.menu.is_some()),
        // It needs more room than 60 columns.
        State::Settings => assert_eq!(v.settings.is_some(), width >= 80),
        State::Both => assert!(v.detail.is_some() && v.menu.is_some()),
        _ => {}
    }
    s
}

/// A cell of a row as the terminal shows it.
#[derive(Clone, Copy, Debug)]
struct Cell {
    c: char,
    dim: bool,
    turned: bool,
}

/// The cells of a row that was written with its colours.
fn cells(raw: &str) -> Vec<Cell> {
    let (mut dim, mut turned) = (false, false);
    let mut all = Vec::new();
    let mut rest = raw;
    while let Some(c) = rest.chars().next() {
        if let Some(code) = rest.strip_prefix("\x1b[") {
            let (signs, after) = code.split_once('m').unwrap();
            for sign in signs.split(';') {
                match sign {
                    "0" => (dim, turned) = (false, false),
                    "2" => dim = true,
                    "22" => dim = false,
                    "7" => turned = true,
                    "27" => turned = false,
                    _ => {}
                }
            }
            rest = after;
            continue;
        }
        all.push(Cell { c, dim, turned });
        rest = &rest[c.len_utf8()..];
    }
    all
}

/// Key and word of an entry without the blanks that a look puts in.
fn text(cells: &[Cell]) -> String {
    cells.iter().map(|c| c.c).filter(|c| *c != ' ').collect()
}

fn words(cells: &[Cell]) -> String {
    let all: String = cells.iter().map(|c| c.c).collect();
    all.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An entry as it was drawn: key and word, dimmed, chosen.
type Drawn = (String, bool, bool);

/// The menus as a view drew them.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    first: Vec<Drawn>,
    /// What stands in the place of the first line while it has no entries.
    says: String,
    title: String,
    second: Vec<Drawn>,
    subject: String,
}

/// Where a click hits each entry, counted from 1: those of the first line,
/// with both keys of the delay, then those of the second.
type Clicks = Vec<(u16, u16)>;

fn delay(text: &str) -> bool {
    text.starts_with("+/-")
}

/// What the plain table drew in its two bars.
fn table(s: &Snapshot) -> (Seen, Clicks) {
    let frame = render(s).0;
    let screen: Vec<_> = frame.split("\r\n").collect();
    let h = screen.len();
    let (mut seen, mut clicks) = (Seen::default(), Clicks::new());
    let bar = bar::bar(s);
    assert_eq!(screen[h - 1], bar.text, "the bar is the last row");
    let all = cells(&bar.text);
    // The delay has a place for each of its two keys.
    let entries = bar.spans.iter().filter(|(act, _)| *act != Act::Shorter);
    let starts: Vec<_> = entries.map(|(_, cells)| cells.start).collect();
    for (i, &from) in starts.iter().enumerate() {
        let own = &all[from..starts.get(i + 1).copied().unwrap_or(all.len())];
        clicks.push((from as u16 + 1, h as u16));
        if delay(&text(own)) {
            clicks.push((from as u16 + 2, h as u16));
        }
        seen.first
            .push((text(own), own.iter().any(|c| c.dim), false));
    }
    if starts.is_empty() {
        seen.says = words(&all);
    }
    if !s.has_menu() {
        return (seen, clicks);
    }
    let menu = bar::menu(s);
    assert_eq!(screen[h - 2], menu.text, "the second bar is over it");
    let all = cells(&menu.text);
    for (_, at) in &menu.spans {
        let own = &all[at.clone()];
        let whole = text(own);
        let chosen = whole.starts_with('>');
        let named = whole.trim_start_matches('>').to_owned();
        seen.second.push((named, own.iter().any(|c| c.dim), chosen));
        clicks.push((at.start as u16 + 2, h as u16 - 1));
    }
    if let (Some((_, first)), Some((_, last))) = (menu.spans.first(), menu.spans.last()) {
        seen.title = words(&all[..first.start]);
        seen.subject = words(&all[last.end..]);
    }
    (seen, clicks)
}

/// What the panels drew in their two last lines.
fn board(s: &Snapshot) -> (Seen, Clicks) {
    let screen = s.board_screen().unwrap();
    assert_eq!(render(s).0, screen.rows.join("\r\n"));
    let h = screen.rows.len();
    let places = |of: fn(Hit) -> Option<usize>| {
        let all = screen.hits.iter();
        let mut all: Vec<(usize, Rect)> =
            all.filter_map(|(r, hit)| Some((of(*hit)?, *r))).collect();
        all.sort_by_key(|(i, _)| *i);
        all
    };
    let first = places(|hit| match hit {
        Hit::Menu(i) => Some(i),
        _ => None,
    });
    let second = places(|hit| match hit {
        Hit::Second(i) => Some(i),
        _ => None,
    });
    let (mut seen, mut clicks) = (Seen::default(), Clicks::new());
    let all = cells(&screen.rows[h - 1]);
    for (_, r) in &first {
        assert_eq!(r.y, h - 1);
        let own = &all[r.x..r.right()];
        clicks.push((r.x as u16 + 1, h as u16));
        if delay(&text(own)) {
            clicks.push((r.x as u16 + 2, h as u16));
        }
        seen.first
            .push((text(own), own.iter().any(|c| c.dim), false));
    }
    if first.is_empty() {
        seen.says = words(&all);
    }
    let all = cells(&screen.rows[h - 2]);
    for (_, r) in &second {
        assert_eq!(r.y, h - 2);
        let own = &all[r.x..r.right()];
        let around = &all[r.x - 1..r.right() + 1];
        let chosen = around.iter().any(|c| c.turned);
        seen.second
            .push((text(own), own.iter().any(|c| c.dim), chosen));
        clicks.push((r.x as u16 + 1, h as u16 - 1));
    }
    if let (Some((_, first)), Some((_, last))) = (second.first(), second.last()) {
        seen.title = words(&all[..first.x]);
        seen.subject = words(&all[last.right()..]);
    }
    (seen, clicks)
}

/// What a view drew, whichever it is.
fn drawn(s: &Snapshot) -> (Seen, Clicks) {
    match s.board() {
        Some(_) => board(s),
        None => table(s),
    }
}

/// What a key or a click left behind, but for the panes and for how far a
/// list is scrolled: each view keeps its rows in sight its own way.
fn told(s: &Snapshot) -> String {
    let v = &s.view;
    let window = v.window.as_ref().map(|w| (w.what, w.open));
    let open = (
        v.detail.is_some(),
        v.help.is_some(),
        v.form.is_some(),
        v.settings.is_some(),
        v.pause.is_some(),
    );
    let rows = (&v.selected, &v.folded, &v.unfolded, v.sort, v.reversed);
    let search = (&v.filter, v.editing);
    let asked = (&v.menu, &v.confirm, &v.deed, &v.said);
    let more = (v.delay.to_string(), v.leave, v.admin, v.ask);
    let read = (s.window_run(), &v.accounts.minutes);
    format!("{rows:?} {search:?} {open:?} {window:?} {asked:?} {more:?} {read:?}")
}

fn named(seen: &[Drawn]) -> Vec<&str> {
    seen.iter().map(|(text, ..)| text.as_str()).collect()
}

/// The codes of the keys that a drawn entry begins with, one for each of its
/// clicks; None: it shows no key.
fn typed(text: &str) -> Vec<Option<u8>> {
    if delay(text) {
        return vec![Some(b'+'), Some(b'-')];
    }
    let other = [("Enter", 13), ("Esc", 27)];
    let other = other.iter().find(|(name, _)| text.starts_with(name));
    let number = || {
        let digits = text.strip_prefix('F')?;
        let end = digits.find(|c: char| !c.is_ascii_digit())?;
        digits[..end].parse::<u8>().ok()
    };
    vec![
        other
            .map(|(_, code)| *code)
            .or_else(|| Some(0x90 + number()?)),
    ]
}

#[test]
fn both_views_draw_the_same_menus_in_every_state_at_every_width() {
    let logs = Path::new(LOGS);
    for state in STATES {
        for width in WIDTHS {
            let (plain, panels) = (view(state, width, false), view(state, width, true));
            assert_eq!(panels.board().is_some(), width >= 80, "{width}");
            let ((a, at), (b, bt)) = (drawn(&plain), drawn(&panels));
            assert_eq!(a, b, "{state:?} at {width}: the table, then the panels");
            assert_eq!(a.first.is_empty(), !a.says.is_empty(), "{state:?} {a:?}");
            // A click on an entry does the same in both.
            assert_eq!(at.len(), bt.len(), "{state:?} at {width}");
            let entries = a.first.iter().chain(&a.second);
            let keys: Vec<_> = entries.flat_map(|(text, ..)| typed(text)).collect();
            assert_eq!(keys.len(), at.len(), "{state:?} at {width}");
            for (i, (p, q)) in at.iter().zip(&bt).enumerate() {
                let (mut one, mut two) = (view(state, width, false), view(state, width, true));
                let before = told(&one);
                let ends = (one.click(p.0, p.1, logs), two.click(q.0, q.1, logs));
                let what = format!("{state:?} at {width}, click {i} of {a:?}");
                assert_eq!(ends.0, ends.1, "{what}");
                assert_eq!(told(&one), told(&two), "{what}");
                // And that is what the key that stands there does. A priority
                // has none: the click takes it.
                match keys[i] {
                    Some(code) => {
                        let mut typed = view(state, width, false);
                        assert_eq!(typed.handle(code, logs), ends.0, "{what}");
                        assert_eq!(told(&typed), told(&one), "{what}");
                    }
                    None => assert_ne!(told(&one), before, "{what}"),
                }
            }
        }
    }
}

/// Where the last row has this text, for a click on it.
fn place(s: &Snapshot, text: &str) -> (u16, u16) {
    let all = rows(s);
    let row = all.last().unwrap();
    let at = row.find(text).unwrap_or_else(|| panic!("{text}: {row}"));
    (row[..at].chars().count() as u16 + 1, all.len() as u16)
}

#[test]
fn a_click_under_a_form_or_the_colours_does_what_stands_there() {
    let logs = Path::new(LOGS);
    for panels in [false, true] {
        for (text, open) in [("Enter Save", true), ("Save", true), ("Esc Cancel", false)] {
            let mut s = view(State::Form, 120, panels);
            let (x, y) = place(&s, text);
            assert!(!s.click(x, y, logs));
            // This run has landed: Enter says why it is not struck.
            assert_eq!(s.view.form.is_some(), open, "{panels}, {text}");
        }
    }
    for (text, kept) in [("Enter Keep", true), ("Esc Undo", false)] {
        let mut s = view(State::Task, 120, true);
        send(&mut s, b"m\x1b[B");
        assert_eq!(s.board().unwrap().theme, 1);
        let (x, y) = place(&s, text);
        assert!(!s.click(x, y, logs));
        let board = s.board().unwrap();
        assert_eq!((board.picks(), board.theme == 1), (false, kept), "{text}");
        assert!(s.view.detail.is_none());
    }
}

#[test]
fn a_long_search_shows_where_the_next_letter_goes() {
    for width in [80, 120] {
        let mut s = view(State::Task, width, true);
        send(
            &mut s,
            b"/abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
        );
        let head = rows(&s).remove(0);
        assert!(head.contains("…defghijklmnopqrstuvwxyz_"), "{head}");
        assert!(!head.contains("cdefghijklmnopqrstuvwxyz_"), "{head}");
    }
}

#[test]
fn the_first_line_has_its_entries_in_one_order_and_the_words_of_the_table() {
    let whole = [
        "F1Help",
        "F2Search",
        "F3Actions",
        "F4View",
        "F5Reload",
        "F9Pause",
        "F12Admin",
        "+/-2000ms",
        "EnterDetails",
        "F10Quit",
    ];
    for panels in [false, true] {
        let seen = |state| drawn(&view(state, 200, panels)).0;
        let task = seen(State::Task);
        assert_eq!(named(&task.first), whole, "{panels}");
        assert!(task.first.iter().all(|(_, dim, _)| !dim));
        // F3 is off as the view starts: there, but dimmed.
        let off = seen(State::Off);
        assert_eq!(named(&off.first), whole);
        let dimmed: Vec<_> = off.first.iter().filter(|(_, dim, _)| *dim).collect();
        assert_eq!(named(&[dimmed[0].clone()]), ["F3Actions"]);
        assert_eq!(dimmed.len(), 1);
        // Enter and Esc say what they do now.
        for (state, keys) in [
            (State::Nothing, vec![]),
            (State::Actions, vec!["EnterRun", "EscBack"]),
            (State::View, vec!["EnterRun", "EscBack"]),
            (State::Priority, vec!["EnterSet", "EscBack"]),
            (State::Searching, vec!["EnterKeep", "EscClear"]),
            (State::Window, vec!["EnterDetails", "EscBack"]),
            (State::Opened, vec!["EscBack"]),
            (State::Detail, vec!["EscBack"]),
            (State::Help, vec!["EscBack"]),
        ] {
            let seen = seen(state);
            let all = named(&seen.first);
            let own: Vec<_> = all.iter().filter(|t| t.starts_with('E')).collect();
            assert_eq!(own, keys.iter().collect::<Vec<_>>(), "{state:?}");
            assert_eq!((all[0], all[all.len() - 1]), ("F1Help", "F10Quit"));
        }
        // The open Priority line has its title in both.
        let priority = seen(State::Priority);
        assert_eq!(priority.title, "Priority", "{panels}");
        assert_eq!(seen(State::Actions).title, "");
        assert!(
            priority
                .second
                .iter()
                .filter(|(.., chosen)| *chosen)
                .count()
                == 1
        );
        assert_eq!(seen(State::Form).says, "Enter Save Esc Cancel");
    }
}

#[test]
fn a_narrow_screen_takes_short_words_then_leaves_entries_out_in_one_order() {
    // The order in which they leave; Help and Quit never do.
    let order = ["F12", "F5", "+/-", "F4", "F2", "Enter", "F3", "F9"];
    let key = |text: &str| {
        let all = [
            "F12", "F10", "F1", "F2", "F3", "F4", "F5", "F9", "+/-", "Enter",
        ];
        *all.iter().find(|k| text.starts_with(**k)).unwrap()
    };
    let mut left = Vec::new();
    let mut short = None;
    for width in (16..=200).rev() {
        let s = view(State::Task, width, width % 2 == 0);
        let seen = drawn(&s).0;
        let all = named(&seen.first);
        let keys: Vec<_> = all.iter().map(|t| key(t)).collect();
        assert!(keys.contains(&"F1") && keys.contains(&"F10"), "{width}");
        for gone in order.iter().filter(|k| !keys.contains(k)) {
            if !left.contains(gone) {
                left.push(*gone);
            }
        }
        // None comes back, and none is cut.
        assert_eq!(keys.len() + left.len(), 10, "{width}: {all:?}");
        if all.contains(&"F2Find") || all.contains(&"F3Act") {
            short.get_or_insert(width);
        }
        if !left.is_empty() {
            assert!(short.is_some_and(|at| at >= width), "{width}: {all:?}");
            assert!(!all.contains(&"F2Search") && !all.contains(&"F3Actions"));
        }
        // What is drawn has room, in either look.
        let row = rows(&s).pop().unwrap();
        assert!(
            row.trim_end().chars().count() <= usize::from(width),
            "{row}"
        );
    }
    assert_eq!(left, order);
    // Of a second line the chosen entry stays to the last.
    for width in (12..=200).rev() {
        let mut s = view(State::Actions, width, width % 2 == 0);
        send(&mut s, b"\x1b[C\x1b[C\x1b[C\x1b[C");
        let seen = drawn(&s).0;
        let chosen: Vec<_> = seen.second.iter().filter(|(.., on)| *on).collect();
        assert_eq!(chosen.len(), 1, "{width}: {seen:?}");
        assert!(chosen[0].0.starts_with("F9Pri"), "{width}: {seen:?}");
    }
}

/// The lines of a help as its entries: what was wrapped is one again.
fn entries(lines: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for line in lines.iter().filter(|l| !l.trim().is_empty()) {
        let text = line.split_whitespace().collect::<Vec<_>>().join(" ");
        match all.last_mut() {
            Some(last) if line.starts_with(' ') => *last = format!("{last} {text}"),
            _ => all.push(text),
        }
    }
    all
}

/// The help as a view shows it, read from its rows.
fn help(s: &Snapshot) -> Vec<String> {
    let Some((Over::Help, window)) = s.over().filter(|_| s.board().is_some()) else {
        let all = rows(s);
        assert_eq!(all[0], "Aeon keys");
        return entries(&all[1..all.len() - 1]);
    };
    // The window has every line that it was given.
    let all = rows(s);
    for line in window.lines.iter().filter(|l| !l.trim().is_empty()) {
        let shows = |row: &String| row.contains(line.trim_end());
        assert!(all.iter().any(shows), "{line} is not on the screen");
    }
    entries(&window.lines)
}

#[test]
fn the_help_is_one_table_and_the_panels_add_only_their_panes() {
    for width in WIDTHS {
        let (mut plain, mut panels) = (
            view(State::Task, width, false),
            view(State::Task, width, true),
        );
        for s in [&mut plain, &mut panels] {
            s.size.1 = 160;
            send(s, b"?");
        }
        let (a, b) = (help(&plain), help(&panels));
        assert_eq!(a.len(), KEYS.len() + 3, "{a:#?}");
        if panels.board().is_none() {
            assert_eq!(a, b, "{width}");
            continue;
        }
        let cut = b.iter().position(|l| l == keys::PANES_TITLE).unwrap();
        assert_eq!(a, b[..cut], "{width}: all but the panes reads the same");
        // Selecting, showing, hiding and resizing them, and their colours.
        let own = &b[cut + 1..];
        for names in ["Tab ", "c o a e d ", "1 2 3 4 5 ", "0 ", "drag ", "m "] {
            let line = own.iter().find(|l| l.starts_with(names));
            assert!(line.is_some(), "{names}: {own:#?}");
            assert!(!a.iter().any(|l| l.starts_with(names)), "{names}");
        }
        for line in own {
            assert!(line.contains("pane") || line.contains("colours") || line.contains("ledger"));
        }
    }
}

#[test]
fn every_key_does_the_same_in_both_views_but_the_keys_of_the_panes() {
    let logs = Path::new(LOGS);
    let bound = |code: &u8| PANES.contains(code) || KEYS.iter().any(|k| k.codes.contains(code));
    // Up to F12, also what is no key.
    let all: Vec<u8> = (1..=0x9c).collect();
    for state in STATES {
        // Whatever has the keys to itself has those of the panes, too.
        let taken = matches!(
            state,
            State::Searching
                | State::Window
                | State::Opened
                | State::Help
                | State::Form
                | State::Settings
                | State::Question
        );
        for width in [80, 120, 200] {
            let (a, b) = (view(state, width, false), view(state, width, true));
            assert!(a.board().is_none() && b.board().is_some());
            // The keys go through the same rows; a form has them to itself.
            if state != State::Form {
                assert_eq!(a.picks(), b.picks(), "the same rows in both");
            }
            assert_eq!(told(&a), told(&b), "{state:?}");
            for &code in all.iter().filter(|code| width == 120 || bound(code)) {
                let (mut one, mut two) = (view(state, width, false), view(state, width, true));
                let before = told(&one);
                let ends = (one.handle(code, logs), two.handle(code, logs));
                let same = ends.0 == ends.1 && told(&one) == told(&two);
                let what = format!("{state:?} at {width}, key {code} ({:?})", code as char);
                if taken || !PANES.contains(&code) {
                    assert!(same, "{what}\n{}\n{}", told(&one), told(&two));
                } else if state == State::Task && code != b'd' {
                    // Without panes it is no key.
                    assert_eq!(told(&one), before, "{what}");
                }
            }
        }
    }
    // On the list of agents the arrows fold, `s` sorts and `r` reverses, in
    // both; in another pane Left and Right go on sorting that one.
    for panels in [false, true] {
        let mut s = view(State::Task, 120, panels);
        let provider = s.view.selected.as_ref().unwrap().provider().to_owned();
        send(&mut s, b"\x1b[D\x1b[D");
        assert!(s.view.folded.contains(&provider), "{panels}");
        send(&mut s, b"\x1b[C");
        assert!(s.view.folded.is_empty(), "{panels}");
        let first = s.picks();
        send(&mut s, b"s");
        assert_eq!(s.view.sort, keys::Sort::Cpu, "{panels}");
        send(&mut s, b"r");
        assert!(s.view.reversed && s.picks() != first, "{panels}");
        send(&mut s, b"sssssss");
        assert_eq!(s.view.sort, keys::Sort::Task, "{panels}");
    }
    let mut s = view(State::Task, 120, true);
    send(&mut s, b"e\x1b[C");
    assert!(rows(&s).iter().any(|r| r.contains("< outcome >")));
    assert!(s.view.folded.is_empty() && s.view.sort == keys::Sort::Task);
}
