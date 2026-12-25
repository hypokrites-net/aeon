// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    board::tests::{click, ends, has, rows, send, some as panels},
    tests::agents_fixture,
};
use super::*;
use crate::run::condition::{Living, Member};
use crate::run::pause::{Hold, Run};
use crate::sessions::grok_bot::Chat;

const F9: &[u8] = b"\x1b[20~";
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";
const ENTER: &[u8] = b"\r";

/// The fixture's agents in the classic view.
fn classic() -> Snapshot {
    let mut s = agents_fixture();
    s.size = (120, 40);
    s.reconcile();
    s
}

fn both() -> [Snapshot; 2] {
    [classic(), panels()]
}

/// Codex' task runs under an `aeon run`, which a pause can hold.
fn with_a_run(s: &mut Snapshot) {
    s.living = vec![Living {
        run: "r1".into(),
        task: "T1400".into(),
        agent: "Codex".into(),
        wrapper: 300,
        members: vec![Member::outside(301, 1, "codex.exe", None)],
        ..Living::default()
    }];
    s.pauses.runs.push(Run {
        id: "r1".into(),
        agent: "Codex".into(),
        task: "T1400".into(),
        wrapper: (300, 1),
        root: Some((301, 1)),
        ..Default::default()
    });
}

/// Two conversations inside the Grok Bot app, which has no row of a session.
fn with_an_app(s: &mut Snapshot) {
    let chat = |id: &str| Chat {
        id: id.into(),
        name: Some(format!("chat {id}")),
        wrote: s.now,
        turn: None,
    };
    s.sessions.grok = vec![(4242, chat("a")), (4242, chat("b"))];
}

fn agents(s: &Snapshot) -> usize {
    s.agents_now().len()
}

fn now(s: &Snapshot) -> u64 {
    s.now.timestamp_millis() as u64
}

/// The pause that the keys asked for, answered as the runs in `runs` did; the
/// next look has read it.
fn answer(s: &mut Snapshot, runs: &[(&str, &str)]) -> Command {
    let mut errands = s.errands();
    assert_eq!(errands.len(), 1, "one command");
    let Some(Errand::Pause(command)) = errands.pop() else {
        panic!("no pause");
    };
    let all = (command.selector == Selector::All && !command.resume).then(|| Hold {
        until: command.ms.map(|ms| now(s) + ms),
        since: now(s),
    });
    if command.selector == Selector::All {
        s.pauses.all = all;
    }
    for run in &mut s.pauses.runs {
        let said = runs.iter().find(|(id, _)| *id == run.id);
        if let Some((_, status)) = said {
            (run.paused, run.hold) = match *status {
                "paused" => (true, Some(all.unwrap_or_default())),
                _ => (false, None),
            };
        }
    }
    s.paused(Ok(Report::of(command.clone(), all, runs)));
    command
}

/// The rows that say this.
fn saying(s: &Snapshot, text: &str) -> Vec<String> {
    let all = rows(s).into_iter().filter(|row| row.contains(text));
    all.map(|row| row.trim().to_owned()).collect()
}

#[test]
fn f9_says_what_it_can_hold_and_no_is_the_first_choice() {
    for mut s in both() {
        let n = agents(&s);
        assert!(n > 2, "{n}");
        send(&mut s, F9);
        let none = format!("Aeon can hold none of the {n} agents: it started none of them.");
        assert!(has(&s, &none), "{:#?}", rows(&s));
        assert!(has(&s, "Hold new runs only?"));
        // Enter takes the first choice, and that one holds nothing.
        assert!(has(&s, "▸ No") || has(&s, "> No"), "{:#?}", rows(&s));
        send(&mut s, ENTER);
        assert!(s.errands().is_empty() && s.view.pause.is_none());
        assert!(!has(&s, "Hold new runs only?"));
        // So does Escape, wherever the mark is.
        send(&mut s, F9);
        send(&mut s, DOWN);
        assert!(has(&s, "▸ Yes") || has(&s, "> Yes"));
        send(&mut s, ESC);
        assert!(s.errands().is_empty() && s.view.pause.is_none());
        // Yes asks for how long, and only then is it asked for.
        send(&mut s, F9);
        send(&mut s, DOWN);
        send(&mut s, ENTER);
        assert!(s.errands().is_empty());
        assert!(has(&s, "For how long?") && has(&s, "Empty: until you resume."));
        send(&mut s, ENTER);
        let command = answer(&mut s, &[]);
        assert_eq!(
            (command.selector, command.resume, command.ms),
            (Selector::All, false, None)
        );
    }
    for mut s in both() {
        with_a_run(&mut s);
        let n = agents(&s);
        send(&mut s, F9);
        let some = format!("Aeon can hold 1 of {n} agents: the ones it started.");
        assert!(has(&s, &some), "{:#?}", rows(&s));
        assert!(has(&s, "Pause them, and hold new runs?"));
        send(&mut s, b"y");
        send(&mut s, b"50x\r");
        assert!(has(&s, WRONG), "a time that is none pauses nothing");
        assert!(s.errands().is_empty());
        send(&mut s, b"m\r");
        let command = answer(&mut s, &[("r1", "paused")]);
        assert_eq!(command.ms, Some(3_000_000));
    }
}

#[test]
fn what_a_pause_came_to_is_one_sentence_and_the_agents_are_a_window() {
    for mut s in both() {
        with_an_app(&mut s);
        let n = agents(&s);
        send(&mut s, F9);
        send(&mut s, b"y\r");
        answer(&mut s, &[]);
        let whole = format!(
            "Nothing paused: these {n} agents were not started by Aeon. \
             New runs are held. Enter lists them."
        );
        assert_eq!(saying(&s, "Nothing paused"), [whole.as_str()]);
        // Nobody is strung to it: the agents are in the window.
        assert!(!has(&s, "stop it where it runs") && !has(&s, "only the app"));
        let told = match s.view.pause.as_ref() {
            Some(Prompt::Told { told, .. }) => told.clone(),
            _ => panic!("nothing told"),
        };
        // It fits the line of every screen, the longest that does.
        let least = if s.view.board.is_some() { 80 } else { 20 };
        for width in least..=140 {
            s.size.0 = width;
            let said = saying(&s, "Nothing paused");
            assert_eq!(said.len(), 1, "{width}: {said:?}");
            let cells = said[0].chars().count();
            assert!(cells < usize::from(width), "{width}: {said:?}");
            assert!(told.forms.contains(&said[0]), "{width}: {said:?}");
            let longer = told.forms.iter().take_while(|form| **form != said[0]);
            let room = usize::from(width) - 3;
            assert!(longer.into_iter().all(|form| form.chars().count() > room));
        }
        s.size.0 = 120;
        // Enter opens the list: one agent a line.
        send(&mut s, ENTER);
        let lines = saying(&s, "; ");
        assert_eq!(lines.len(), n, "{:#?}", rows(&s));
        let inside = saying(&s, "inside the Grok app; only the app can stop it");
        assert_eq!(inside.len(), 2, "{:#?}", rows(&s));
        assert!(inside[0].contains("chat a") && inside[1].contains("chat b"));
        let hosted = saying(&s, "inside another session; it stops with that one");
        assert_eq!(hosted.len(), 2, "{:#?}", rows(&s));
        let own = saying(&s, "T1505 ");
        // In the panels its row may show beside the window.
        let why = "  not started by Aeon; stop it where it runs";
        assert!(own.iter().any(|row| row.contains(why)), "{own:#?}");
        // The sentence stands over them, without the key that was pressed.
        assert!(has(
            &s,
            &whole[..whole.len() - " New runs are held. Enter lists them.".len()]
        ));
        assert!(has(&s, "New runs are held.") && !has(&s, "Enter lists them."));
        send(&mut s, ESC);
        assert!(s.view.pause.is_none() && !has(&s, "Nothing paused"));
    }
}

#[test]
fn the_sentence_leaves_with_the_next_key_which_does_what_it_does() {
    for mut s in both() {
        send(&mut s, F9);
        send(&mut s, b"y\r");
        answer(&mut s, &[]);
        assert!(has(&s, "Nothing paused"));
        let was = s.view.selected.clone();
        send(&mut s, DOWN);
        assert!(!has(&s, "Nothing paused") && s.view.pause.is_none());
        assert_ne!(s.view.selected, was);
    }
}

#[test]
fn what_is_held_and_what_is_not_is_counted() {
    for mut s in both() {
        with_a_run(&mut s);
        let n = agents(&s);
        send(&mut s, F9);
        send(&mut s, b"y\r");
        answer(&mut s, &[("r1", "paused")]);
        let whole = format!(
            "Paused 1 of {n} agents; the other {} were not started by Aeon. \
             New runs are held. Enter lists them.",
            n - 1
        );
        assert_eq!(saying(&s, "Paused 1 of"), [whole]);
        send(&mut s, ENTER);
        let held = saying(&s, "  paused");
        assert_eq!(held.len(), 1, "{:#?}", rows(&s));
        assert!(held[0].contains("Codex   T1400 "), "{held:?}");
    }
    let mut s = classic();
    with_a_run(&mut s);
    let n = agents(&s);
    send(&mut s, F9);
    send(&mut s, b"y\r");
    answer(
        &mut s,
        &[("r1", "could not: wrapper did not answer within 5s")],
    );
    let whole = format!("Nothing paused: 1 of {n} agents could not be paused.");
    assert!(has(&s, &whole), "{:#?}", rows(&s));
    send(&mut s, ENTER);
    assert!(has(&s, "  could not: wrapper did not answer within 5s"));
    // The forms of each case say the same, and each is shorter than the last.
    for (held, failed, of) in [(0, 0, 0), (0, 0, 1), (0, 0, 8), (0, 2, 8), (1, 0, 1)] {
        let forms = pause_said(held, failed, of);
        assert!(forms.windows(2).all(|pair| pair[0].len() > pair[1].len()));
        assert!(forms.iter().all(|form| form.ends_with('.')));
    }
    assert_eq!(pause_said(3, 0, 3), ["Paused all 3 agents."]);
    assert_eq!(
        pause_said(2, 0, 3)[0],
        "Paused 2 of 3 agents; the other one was not started by Aeon."
    );
    assert_eq!(
        pause_said(2, 1, 10)[0],
        "Paused 2 of 10 agents; 1 could not be paused."
    );
    assert_eq!(
        pause_said(0, 0, 8)[0],
        "Nothing paused: these 8 agents were not started by Aeon."
    );
}

#[test]
fn a_pause_is_in_the_first_line_of_both_views_and_f9_says_resume() {
    for mut s in both() {
        let first = |s: &Snapshot| rows(s).remove(0);
        let f9 = |s: &Snapshot| {
            let bar = rows(s).pop().unwrap().to_lowercase();
            let word = bar.split("f9").nth(1).unwrap_or_else(|| panic!("{bar}"));
            word.trim_start_matches([' ', '[']).to_owned()
        };
        assert!(!first(&s).contains("PAUSED") && f9(&s).starts_with("pause"));
        // It holds no run, and is on all the same.
        let since = now(&s) - 3_600_000;
        s.pauses.all = Some(Hold { until: None, since });
        assert!(
            first(&s).contains("  PAUSED until you resume  "),
            "{}",
            first(&s)
        );
        assert!(f9(&s).starts_with("resume"), "{}", f9(&s));
        let until = Some(now(&s) + 3_000_000);
        s.pauses.all = Some(Hold { until, since });
        assert!(first(&s).contains("  PAUSED 50m00s  "), "{}", first(&s));
        assert!(f9(&s).starts_with("resume"));
        // F9 asks before it lets go on, and says what the pause holds.
        send(&mut s, F9);
        let then = (s.now - chrono::Duration::hours(1)).format("%H:%M");
        let on = format!("A pause is on since {then} UTC, for 50m00s more.");
        assert!(has(&s, &on), "{:#?}", rows(&s));
        assert!(has(&s, "It holds no run, only new ones.") && has(&s, "Resume now?"));
        send(&mut s, ENTER);
        assert!(s.errands().is_empty() && s.view.pause.is_none());
        send(&mut s, F9);
        send(&mut s, b"y");
        let command = answer(&mut s, &[]);
        assert!(command.resume && command.selector == Selector::All);
        assert_eq!(
            saying(&s, "The pause is lifted"),
            ["The pause is lifted: new runs start again."]
        );
        // The sentence leaves with a key, and all is as before.
        send(&mut s, ESC);
        assert!(!first(&s).contains("PAUSED") && f9(&s).starts_with("pause"));
    }
}

#[test]
fn f9_on_a_run_of_aeon_is_about_that_run() {
    let mut s = classic();
    with_a_run(&mut s);
    s.view.selected = Some(Pick::Job("Codex (OpenAI)".into(), "301".into()));
    assert_eq!(s.pause_word(), "Pause");
    send(&mut s, F9);
    assert!(has(&s, "Pause T1400 by Codex for how long?"));
    send(&mut s, b"2h\r");
    let command = answer(&mut s, &[("r1", "paused")]);
    assert_eq!(command.selector, Selector::Run("r1".into()));
    assert_eq!(saying(&s, "Paused"), ["Paused T1400 by Codex."]);
    assert_eq!(s.pause_word(), "Resume");
    send(&mut s, F9);
    let command = answer(&mut s, &[("r1", "resumed")]);
    assert!(command.resume && command.selector == Selector::Run("r1".into()));
    assert_eq!(saying(&s, "Resumed"), ["Resumed T1400 by Codex."]);
}

#[test]
fn a_build_outside_is_asked_about_in_a_window_and_the_sentence_stays() {
    for mut s in both() {
        send(&mut s, F9);
        send(&mut s, b"y\r");
        let command = match s.errands().pop() {
            Some(Errand::Pause(command)) => command,
            _ => panic!("no pause"),
        };
        let mut report = Report::of(command, Some(Hold::default()), &[]);
        report.offers = Offer::samples();
        s.paused(Ok(report));
        assert!(has(&s, "Pause the build cargo.exe #2 separately?"));
        assert!(has(&s, "Nothing paused: these"), "{:#?}", rows(&s));
        assert!(!has(&s, "Enter lists them."), "Enter chooses there");
        // No is the first choice here, too.
        send(&mut s, ENTER);
        assert!(s.errands().is_empty());
        assert!(has(&s, "Pause the build make #6 separately?"));
        send(&mut s, b"y");
        assert!(matches!(s.errands().as_slice(), [Errand::Build(offer)] if offer.pid == 6));
        assert!(has(&s, "Nothing paused: these") && has(&s, "Enter lists them."));
        assert!(!has(&s, "separately?") && !s.holds_keys());
    }
}

#[test]
fn a_pause_that_nothing_ends_is_asked_about_once_but_no_other() {
    let untimed = Hold {
        until: None,
        since: 1,
    };
    for mut s in both() {
        s.pauses.all = Some(untimed);
        s.look_at_pause();
        assert!(
            has(&s, "A pause without an end is on since 01 JAN 00:00 UTC"),
            "{:#?}",
            rows(&s)
        );
        assert!(has(&s, "holds no run.") && has(&s, "Keep holding new runs?"));
        assert!(has(&s, "New runs wait until you resume."));
        // No, the first choice, lifts it.
        send(&mut s, ENTER);
        let command = answer(&mut s, &[]);
        assert!(command.resume && command.selector == Selector::All);
        send(&mut s, ESC);
        // Yes keeps it, and so does Escape. No later look asks again.
        for keys in [b"y".as_slice(), ESC] {
            s.pauses.all = Some(untimed);
            s.view.pause_seen = false;
            s.look_at_pause();
            send(&mut s, keys);
            assert!(s.errands().is_empty() && s.view.pause.is_none());
            assert!(rows(&s)[0].contains("PAUSED until you resume"));
            s.look_at_pause();
            assert!(s.view.pause.is_none(), "it was asked about");
        }
        // One with an end, one that holds a run, and one that holds a build
        // end by themselves, or with a resume that says what it lets go on.
        s.view.pause_seen = false;
        s.pauses.all = Some(Hold {
            until: Some(now(&s) + 1000),
            since: 1,
        });
        s.look_at_pause();
        assert!(s.view.pause.is_none() && s.view.pause_seen);
        // One that is asked for while the view runs is known to who asked.
        s.pauses.all = Some(untimed);
        s.look_at_pause();
        assert!(s.view.pause.is_none());
        s.view.pause_seen = false;
        s.pauses.hold_build("cargo");
        s.look_at_pause();
        assert!(s.view.pause.is_none());
        send(&mut s, F9);
        assert!(has(&s, "It holds no run and 1 build, and new ones."));
        send(&mut s, ESC);
    }
}

#[test]
fn the_question_about_a_forgotten_pause_takes_no_key_meant_for_something_else() {
    let untimed = Hold {
        until: None,
        since: 1,
    };
    for mut s in both() {
        s.pauses.all = Some(untimed);
        // A search is typed when the first look comes in: it goes on.
        send(&mut s, b"/co");
        s.look_at_pause();
        assert!(s.view.pause.is_none() && !s.view.pause_seen);
        send(&mut s, b"n\r");
        assert!(s.errands().is_empty() && s.view.filter == "con");
        // The next look finds the view free, and asks.
        s.look_at_pause();
        assert!(has(&s, "Keep holding new runs?"));
        // A run starts meanwhile and is held: nothing is true of the question
        // any more, and the next look takes it away.
        with_a_run(&mut s);
        let asked = s.view.pause.take();
        s.look_at_pause();
        assert!(s.view.pause.is_none());
        // Where no look has come in yet, Enter lifts nothing that holds a run.
        s.view.pause = asked;
        send(&mut s, ENTER);
        assert!(s.errands().is_empty() && s.view.pause.is_none());
    }
}

#[test]
fn a_click_takes_the_sentence_away_and_nothing_else() {
    for mut s in both() {
        send(&mut s, F9);
        send(&mut s, b"y\r");
        answer(&mut s, &[]);
        let was = (s.view.selected.clone(), s.view.delay.to_string());
        // On a row, on the first line's buttons, and on the last line.
        let last = s.size.1;
        for (x, y) in [(10, 4), (60, 1), (5, last), (s.size.0 - 2, last)] {
            let all = has(&s, "Nothing paused");
            send(&mut s, format!("\x1b[<0;{x};{y}M").as_bytes());
            assert!(all && !has(&s, "Nothing paused"), "{x} {y}");
            let now = (s.view.selected.clone(), s.view.delay.to_string());
            assert!(now == was && s.view.form.is_none() && s.view.detail.is_none());
            assert!(s.view.menu.is_none() && s.view.help.is_none());
            s.paused(Ok(Report::of(pause_all(), Some(Hold::default()), &[])));
        }
    }
}

fn pause_all() -> Command {
    Command {
        selector: Selector::All,
        resume: false,
        ms: None,
    }
}

#[test]
fn enter_opens_the_list_only_where_nothing_else_is_open() {
    for mut s in both() {
        // A search that is typed keeps its Enter.
        send(&mut s, b"/c");
        s.paused(Ok(Report::of(pause_all(), Some(Hold::default()), &[])));
        send(&mut s, ENTER);
        assert!(s.view.pause.is_none() && !s.view.editing && s.view.filter == "c");
        send(&mut s, b"/\x1b");
        // So do the details, the keys and a second line.
        for open in [b"\r".as_slice(), b"?", b"\x1bOS"] {
            send(&mut s, open);
            s.paused(Ok(Report::of(pause_all(), Some(Hold::default()), &[])));
            send(&mut s, ENTER);
            assert!(s.view.pause.is_none(), "{open:?}");
            send(&mut s, ESC);
            send(&mut s, ESC);
        }
        s.paused(Ok(Report::of(pause_all(), Some(Hold::default()), &[])));
        send(&mut s, ENTER);
        assert!(s.holds_keys() && has(&s, "not started by Aeon; "));
    }
}

#[test]
fn ctrl_c_and_f10_end_the_view_from_every_question() {
    for key in [b"\x03".as_slice(), b"\x1b[21~"] {
        for mut s in both() {
            send(&mut s, F9);
            assert!(ends(&mut s, key));
            assert!(s.errands().is_empty());
            let mut s = classic();
            send(&mut s, F9);
            send(&mut s, b"y5");
            assert!(ends(&mut s, key) && s.errands().is_empty());
        }
    }
}

#[test]
fn only_agents_that_run_are_counted_and_only_runs_as_runs() {
    let mut s = classic();
    with_a_run(&mut s);
    let n = agents(&s);
    // The run ended while it was asked: it is no agent that was not Aeon's.
    send(&mut s, F9);
    send(&mut s, b"y\r");
    answer(&mut s, &[("r1", "already ended")]);
    let others = format!("Nothing paused: these {} agents were not started", n - 1);
    assert!(has(&s, &others), "{:#?}", rows(&s));
    send(&mut s, ENTER);
    assert_eq!(saying(&s, "; ").len(), n - 1);
    assert!(!has(&s, "already ended") && !has(&s, "T1400"));
    send(&mut s, ESC);
    // It ended between the last look and the question: nobody answered.
    s.pauses.all = None;
    send(&mut s, F9);
    send(&mut s, b"y\r");
    answer(&mut s, &[]);
    assert!(has(&s, &others), "{:#?}", rows(&s));
    send(&mut s, ESC);
    // One that started since the last look is held, and has no row yet. That
    // the sessions outside could not be read is no agent that failed.
    s.pauses.all = None;
    send(&mut s, F9);
    send(&mut s, b"y\r");
    let command = match s.errands().pop() {
        Some(Errand::Pause(command)) => command,
        _ => panic!("no pause"),
    };
    let runs = [("r1", "paused"), ("r9", "paused")];
    let report = Report::of(command, Some(Hold::default()), &runs);
    s.paused(Ok(report.noted("outside sessions", "could not: no sample")));
    let both = format!("Paused 2 of {} agents; the other {} were", n + 1, n - 1);
    assert!(has(&s, &both), "{:#?}", rows(&s));
    send(&mut s, ENTER);
    assert_eq!(saying(&s, "  paused").len(), 2, "{:#?}", rows(&s));
    assert!(!has(&s, "outside sessions"));
    send(&mut s, ESC);
    // A build that goes on with a resume is no run, and is listed.
    s.pauses.all = Some(Hold::default());
    send(&mut s, F9);
    send(&mut s, b"y");
    let command = match s.errands().pop() {
        Some(Errand::Pause(command)) => command,
        _ => panic!("no resume"),
    };
    let report = Report::of(command, None, &[("r1", "resumed")]);
    s.paused(Ok(report.noted("cargo.exe", "resumed")));
    assert_eq!(
        saying(&s, "Resumed"),
        ["Resumed 1 run: the pause is lifted. Enter lists them."]
    );
    send(&mut s, ENTER);
    let went_on = saying(&s, "  resumed");
    assert_eq!(went_on.len(), 2, "{:#?}", rows(&s));
    assert!(went_on[0].starts_with("T1400 by Codex ") && went_on[1].starts_with("cargo.exe "));
}

#[test]
fn a_long_name_gives_way_and_what_can_be_done_stays_whole() {
    for mut s in both() {
        let chat = |id: &str, name: &str| Chat {
            id: id.into(),
            name: Some(name.into()),
            wrote: s.now,
            turn: None,
        };
        let long = "a conversation with a name that is long";
        s.sessions.grok = vec![(4242, chat("a", long)), (4242, chat("b", "short"))];
        let n = agents(&s);
        send(&mut s, F9);
        send(&mut s, b"y\r");
        answer(&mut s, &[]);
        let least = if s.view.board.is_some() { 80 } else { 70 };
        for width in [least, 100, 140] {
            s.size.0 = width;
            send(&mut s, ENTER);
            let whole = saying(&s, "inside the Grok app; only the app can stop it");
            assert_eq!(whole.len(), 2, "{width}: {:#?}", rows(&s));
            assert!(whole[0].contains("  \"a conve"), "{whole:?}");
            let cut = whole[0].contains("…  inside the Grok app");
            assert_eq!(cut, width < 140, "{width}: {whole:?}");
            assert_eq!(whole[0].contains(long), width == 140, "{width}: {whole:?}");
            assert_eq!(saying(&s, "; ").len(), n, "{width}: {:#?}", rows(&s));
            send(&mut s, ESC);
            s.paused(Ok(Report::of(pause_all(), Some(Hold::default()), &[])));
        }
    }
}

#[test]
fn a_click_chooses_in_the_window_of_the_panels_and_one_beside_it_leaves() {
    let mut s = panels();
    send(&mut s, F9);
    click(&mut s, "  Yes");
    assert!(has(&s, "▸ Yes") && s.errands().is_empty());
    // On what is chosen it takes it.
    click(&mut s, "▸ Yes");
    assert!(has(&s, "For how long?"));
    click(&mut s, "Aeon ");
    assert!(s.view.pause.is_none() && s.errands().is_empty());
}

#[test]
fn where_the_actions_are_on_the_line_names_the_keys_that_freeze() {
    let mut s = classic();
    s.view.actions = true;
    send(&mut s, F9);
    send(&mut s, b"y\r");
    answer(&mut s, &[]);
    send(&mut s, ENTER);
    let own = saying(&s, "T1505 ");
    assert!(own[0].ends_with("not started by Aeon; F3, then F6 freezes it"));
    // Inside another program no key of Aeon's reaches it.
    assert!(saying(&s, "T1505a")[0].ends_with("it stops with that one"));
}

#[test]
fn the_classic_view_shows_what_counts_however_short_or_scrolled() {
    // The sentence, with a list that was scrolled by lines.
    let mut s = classic();
    with_an_app(&mut s);
    s.size = (120, 9);
    send(&mut s, b"JJJJJJJJ");
    assert!(!rows(&s)[0].starts_with("Aeon "), "scrolled");
    send(&mut s, F9);
    // The last row says what the keys of a question do, not the view's.
    assert_eq!(rows(&s)[8].trim(), "Enter chooses, Esc leaves");
    send(&mut s, b"y\r");
    answer(&mut s, &[]);
    assert!(rows(&s)[0].starts_with("Nothing paused: these"));
    assert!(rows(&s)[1].contains("PAUSED until you resume"));
    // A list longer than the screen scrolls to both ends.
    send(&mut s, ENTER);
    assert!(rows(&s)[0].starts_with("Nothing paused: these") && !has(&s, "chat b"));
    assert_eq!(rows(&s)[8].trim(), "Esc closes");
    send(&mut s, b"\x1b[F");
    assert!(has(&s, "chat b") && !has(&s, "Nothing paused"));
    send(&mut s, b"\x1b[H");
    assert!(rows(&s)[0].starts_with("Nothing paused: these"));
    send(&mut s, ESC);
    // The mark of a question, on a screen of four rows.
    s.size = (60, 4);
    s.pauses.all = None;
    send(&mut s, F9);
    assert!(has(&s, "> No"), "{:#?}", rows(&s));
    send(&mut s, DOWN);
    assert!(has(&s, "> Yes"), "{:#?}", rows(&s));
    send(&mut s, ENTER);
    assert!(has(&s, "For: _"), "{:#?}", rows(&s));
}

fn folder(n: u32) -> std::path::PathBuf {
    Path::new("logs").join(format!("r{n}"))
}

fn run(n: u32) -> Target {
    Target::Run(format!("r{n}"), folder(n))
}

/// Two runs without a window, whose program Aeon does not know.
fn behind(s: &mut Snapshot) {
    for (n, task) in [(900, "T-build"), (910, "T-test")] {
        s.pauses.runs.push(Run {
            id: format!("r{n}"),
            agent: "Builder".into(),
            task: task.into(),
            wrapper: (n, 1),
            root: Some((n + 1, 1)),
            background: Some(folder(n)),
            ..Default::default()
        });
    }
    s.reconcile();
}

/// The runs to halt that the keys asked for since the last time.
fn halted(s: &mut Snapshot) -> Vec<Target> {
    let halts = s.errands().into_iter().filter_map(|errand| match errand {
        Errand::Act(Deed::Halt, target, _) => Some(target),
        _ => None,
    });
    halts.collect()
}

/// A halt was answered.
fn answered(s: &mut Snapshot, n: u32, answer: Result<&str, &str>) {
    let answer = answer.map(str::to_owned).map_err(str::to_owned);
    let done = super::super::errand::Done::Acted(Deed::Halt, run(n), answer);
    s.done(done, std::time::Instant::now());
}

#[test]
fn quitting_asks_what_becomes_of_the_runs_in_the_background() {
    for mut s in both() {
        // A run in a window of its own is no reason to ask.
        with_a_run(&mut s);
        assert!(s.ends());
        behind(&mut s);
        assert!(!s.ends() && s.view.end == End::No);
        assert!(has(&s, "2 runs are alive in the background."));
        // Enter leaves them running, and stops none.
        assert!(has(&s, "▸ Leave them running") || has(&s, "> Leave them running"));
        send(&mut s, ENTER);
        assert_eq!(s.view.end, End::Now);
        assert!(halted(&mut s).is_empty());
        // Esc goes back to the view.
        s.view.end = End::No;
        assert!(!s.ends());
        send(&mut s, ESC);
        assert!(s.view.pause.is_none() && s.view.end == End::No);
        // Quitting twice quits, and stops none either.
        for again in [b"\x03".as_slice(), b"\x1b[21~"] {
            s.view.end = End::No;
            assert!(!s.ends());
            assert!(ends(&mut s, again) && s.view.end == End::Now);
            assert!(halted(&mut s).is_empty());
        }
    }
}

#[test]
fn all_runs_in_the_background_are_stopped_only_after_a_second_yes() {
    fn second(s: &mut Snapshot) {
        assert!(!s.ends());
        // This is no question for a yes.
        send(s, b"y");
        assert!(has(s, "Leave them running") && s.view.end == End::No);
        send(s, DOWN);
        send(s, ENTER);
        assert!(has(s, "Stop all 2 runs in the background?"));
        assert!(halted(s).is_empty());
    }
    for mut s in both() {
        with_a_run(&mut s);
        behind(&mut s);
        // Its first choice is No: the view stays, and so do they.
        second(&mut s);
        send(&mut s, ENTER);
        assert!(s.view.pause.is_none() && s.view.end == End::No);
        assert!(halted(&mut s).is_empty());
        second(&mut s);
        send(&mut s, b"y");
        assert_eq!(halted(&mut s), [run(900), run(910)]);
        // The view ends when both have.
        answered(&mut s, 900, Ok("ended"));
        assert!(matches!(s.view.end, End::After { .. }));
        answered(&mut s, 910, Ok("ended"));
        assert_eq!(s.view.end, End::Now);
    }
    // One that could not be stopped keeps the view.
    let mut s = classic();
    behind(&mut s);
    second(&mut s);
    send(&mut s, b"y");
    answered(&mut s, 900, Err("no"));
    answered(&mut s, 910, Ok("ended"));
    assert_eq!(s.view.end, End::No);
    assert!(has(&s, "1 run could not be stopped"), "{:#?}", rows(&s));
    // It alone is asked about next.
    assert!(!s.ends());
    assert!(has(&s, "1 run is alive in the background."));
}

#[test]
fn a_run_in_the_background_has_a_row_with_what_it_prints_and_x_stops_it() {
    fn asked(s: &mut Snapshot) -> Vec<std::path::PathBuf> {
        s.load_detail(Path::new("logs"));
        let all = s.errands().into_iter().filter_map(|errand| match errand {
            Errand::Printed(dir) => Some(dir),
            _ => None,
        });
        all.collect()
    }
    let detail = |s: &Snapshot| s.view.detail.as_ref().unwrap().join("\n");
    for mut s in both() {
        assert!(!has(&s, "T-build"));
        behind(&mut s);
        click(&mut s, "T-build");
        if s.view.detail.is_none() {
            send(&mut s, ENTER);
        }
        // Once, until that is answered.
        assert_eq!(asked(&mut s), [folder(900)]);
        assert!(asked(&mut s).is_empty());
        assert!(detail(&s).contains("reading..."), "{}", detail(&s));
        let lines = [vec!["compiled 3 of 9".into()], vec!["one warning".into()]];
        let done = super::super::errand::Done::Printed(folder(900), lines);
        s.done(done, std::time::Instant::now());
        let text = detail(&s);
        let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
        assert!(at("Output, its last lines") < at("compiled 3 of 9"));
        assert!(at("Error output, its last lines") < at("one warning"));
        // The next look asks again: what it prints is shown as it comes.
        assert_eq!(asked(&mut s), [folder(900)]);
        send(&mut s, ESC);
        send(&mut s, b"x");
        assert!(has(&s, "Stop T-build by Builder?"), "{:#?}", rows(&s));
        send(&mut s, b"y");
        assert_eq!(halted(&mut s), [run(900)]);
    }
}
