// SPDX-License-Identifier: BSD-3-Clause
use super::super::{
    bar::Shade,
    errand::{Done, Errand},
    render,
    tests::{agents_fixture, job, shown},
};
use super::*;
use crate::run::condition::Member;
use std::path::{Path, PathBuf};

const LOGS: &str = "tests/fixtures/top";
const F3: &[u8] = b"\x1bOR";
const F4: &[u8] = b"\x1bOS";
const F6: &[u8] = b"\x1b[17~";
const F7: &[u8] = b"\x1b[18~";
const F8: &[u8] = b"\x1b[19~";
const F9: &[u8] = b"\x1b[20~";
const F10: &[u8] = b"\x1b[21~";
const LEFT: &[u8] = b"\x1b[D";
const RIGHT: &[u8] = b"\x1b[C";

fn send(s: &mut Snapshot, bytes: &[u8]) {
    assert!(!ends(s, bytes), "{bytes:?} ended the view");
}

fn ends(s: &mut Snapshot, bytes: &[u8]) -> bool {
    let mut decoder = keys::Decoder::default();
    let mut end = false;
    for &byte in bytes {
        if let Some(key) = decoder.feed(Some(byte)) {
            end |= match decoder {
                keys::Decoder::Click(x, y) => s.click(x, y, Path::new(LOGS)),
                _ => s.handle(key, Path::new(LOGS)),
            };
        }
    }
    end
}

const CODEX: &str = "Codex (OpenAI)";
const CLAUDE: &str = "Claude (Anthropic)";

/// The fixture's agents; Codex' task runs under an `aeon run`.
fn some() -> Snapshot {
    let mut s = agents_fixture();
    s.view.actions = true;
    // Wide enough for every item of the Actions line with room around it.
    s.size = (100, 60);
    s.living = vec![Living {
        run: "r1".into(),
        task: "T1400".into(),
        agent: "Codex".into(),
        wrapper: 300,
        dir: PathBuf::from("logs").join("r1"),
        members: vec![Member::outside(301, 1, "codex.exe", None)],
        ..Living::default()
    }];
    s.view.selected = Some(job(CODEX, "301"));
    s.reconcile();
    s
}

fn r1() -> Target {
    Target::Run("r1".into(), PathBuf::from("logs").join("r1"))
}

fn stand(s: &mut Snapshot, pid: u32, frozen: bool, level: Level) {
    let is = Standing {
        frozen,
        level,
        ..Standing::default()
    };
    s.standing.insert(pid, is);
}

/// The second line as it is written.
fn raw(s: &Snapshot) -> String {
    let frame = render(s).0;
    let rows: Vec<_> = frame.split("\r\n").collect();
    rows[rows.len() - 1 - usize::from(s.has_bar())].to_owned()
}

/// Its text alone.
fn line(s: &Snapshot) -> String {
    let raw = raw(s);
    let mut parts = raw.split('\x1b');
    let first = parts.next().unwrap().to_owned();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}

/// The highlighted item.
fn chosen(s: &Snapshot) -> String {
    let line = line(s);
    let from = line.find('>').unwrap() + 1;
    line[from..].split("  ").next().unwrap().trim().to_owned()
}

#[test]
fn the_second_line_at_every_width() {
    let mut s = some();
    send(&mut s, F7);
    let full =
        " F6 Freeze    Hibernate  >F7 Halt   F8 Strike   F9 Priority   F10 Slow   T1400 by Codex";
    let mut wrong = Vec::new();
    for (width, expected) in [
        (120, full),
        (88, full),
        (
            80,
            " F6Freeze  Hib >F7Halt  F8Strike  F9Priority  F10Slow  T1400 by Codex",
        ),
        // The entry without a key is the first to take its short word and the
        // first to go. Shorter words before a missing name, and that before
        // an item.
        (
            72,
            " F6Frz  Hib >F7Halt  F8Str  F9Pri  F10Slow  T1400 by Codex",
        ),
        (
            66,
            " F6Frz  Hib >F7Halt  F8Str  F9Pri  F10Slow  T1400 by Codex",
        ),
        (56, " F6Frz  Hib >F7Halt  F8Str  F9Pri  F10Slow "),
        (50, " F6Frz  Hib >F7Halt  F8Str  F9Pri  F10Slow "),
        (40, " F6Frz >F7Halt  F8Str  F10Slow "),
        (24, " F6Frz >F7Halt "),
        (10, ">F7Halt "),
    ] {
        s.size.0 = width;
        let text = line(&s);
        if text.trim_end() != expected.trim_end() {
            wrong.push(format!("{width}: {text}"));
        }
        assert!(text.chars().count() < usize::from(width), "{width}: {text}");
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[test]
fn f3_and_escape_close_it_and_f10_quits_only_while_it_is_closed() {
    let mut s = some();
    for close in [F3, b"\x1b"] {
        send(&mut s, F3);
        assert!(s.view.menu.is_some());
        send(&mut s, close);
        // The Escape key itself: the pause after it tells.
        if close == b"\x1b" {
            s.handle(keys::ESC, Path::new(LOGS));
        }
        assert_eq!(s.view.menu, None, "{close:?}");
        assert!(s.view.detail.is_none());
    }
    assert!(ends(&mut s, F10));
    send(&mut s, F3);
    send(&mut s, F10);
    assert!(s.view.menu.is_some(), "it is Slow there");
    assert!(ends(&mut s, b"\x03"), "Ctrl-C always does");
    assert!(ends(&mut s, b"q"));
}

#[test]
fn left_and_right_go_round() {
    let mut s = some();
    send(&mut s, F3);
    for item in [
        "Hibernate",
        "F7 Halt",
        "F8 Strike",
        "F9 Priority",
        "F10 Slow",
        "F6 Freeze",
    ] {
        send(&mut s, RIGHT);
        assert_eq!(chosen(&s), item);
    }
    for item in ["F10 Slow", "F9 Priority"] {
        send(&mut s, LEFT);
        assert_eq!(chosen(&s), item);
    }
    assert!(s.view.folded.is_empty());
    // Enter runs the highlighted one.
    send(&mut s, b"\r");
    assert_eq!(chosen(&s), "Normal (now)");
    assert!(s.view.detail.is_none());
}

#[test]
fn f9_targets_a_run_or_asks_about_everyone_and_shows_the_clock() {
    use crate::run::pause::{Hold, Run, Selector};
    let mut s = some();
    s.view.actions = false;
    s.pauses.runs.push(Run {
        id: "r1".into(),
        wrapper: (300, 1),
        root: Some((301, 1)),
        ..Default::default()
    });
    send(&mut s, F9);
    assert!(
        shown(&s)
            .join(" ")
            .contains("Pause T1400 by Codex for how long?")
    );
    // A time that is none stays in the line and pauses nothing.
    send(&mut s, b"50\r");
    assert!(s.errands().is_empty());
    assert!(shown(&s).join(" ").contains("50_"));
    send(&mut s, b"m\r");
    assert!(
        matches!(s.errands().as_slice(),[Errand::Pause(cmd)] if cmd.selector==Selector::Run("r1".into()) && cmd.ms==Some(3_000_000) && !cmd.resume)
    );
    let h = Hold {
        until: Some(s.now.timestamp_millis() as u64 + 3_000_000),
        since: 0,
    };
    s.pauses.runs[0].paused = true;
    s.pauses.runs[0].hold = Some(h);
    let rows = shown(&s);
    assert!(
        rows.iter()
            .any(|l| l.starts_with("Aeon ") && l.contains("PAUSED 50m00s")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|l| l.contains("T1400") && l.contains("PAUSED 50m00s"))
    );
    send(&mut s, F9);
    assert!(matches!(s.errands().as_slice(),[Errand::Pause(cmd)] if cmd.resume));
    (s.pauses.runs[0].paused, s.pauses.runs[0].hold) = (false, None);
    // A row that is no run of Aeon's is about all of them, like no row.
    for selected in [
        None,
        Some(Pick::Provider(CODEX.into())),
        Some(job(CLAUDE, "200")),
    ] {
        s.view.selected = selected;
        send(&mut s, F9);
        assert!(shown(&s).join(" ").contains("Aeon can hold 1 of "));
        send(&mut s, b"n");
        assert!(s.errands().is_empty());
        assert!(s.view.pause.is_none(), "a no ends the question");
        send(&mut s, F9);
        send(&mut s, b"y2h\r");
        assert!(
            matches!(s.errands().as_slice(),[Errand::Pause(cmd)] if cmd.selector==Selector::All && cmd.ms==Some(7_200_000))
        );
    }
}

#[test]
fn while_closed_f6_to_f8_only_open_it_on_their_item() {
    for (key, item) in [(F6, "F6 Freeze"), (F7, "F7 Halt"), (F8, "F8 Strike")] {
        let mut s = some();
        send(&mut s, key);
        assert_eq!(chosen(&s), item);
        let v = &s.view;
        assert!(v.confirm.is_none() && v.deed.is_none() && v.form.is_none() && v.said.is_none());
    }
}

#[test]
fn the_rows_above_never_jump() {
    for height in 9..40 {
        let mut s = some();
        s.size = (80, height);
        let picks = s.picks();
        for pick in picks {
            s.view.selected = Some(pick.clone());
            s.view.follow = true;
            (_, s.offset) = render(&s);
            let before = shown(&s);
            let (last, list) = (before.len() - 1, usize::from(height) - 2);
            let hidden = before[list].contains('>');
            send(&mut s, F3);
            let open = shown(&s);
            assert_eq!(open.len(), before.len());
            // The key bar stays, and says what Enter and Esc do now.
            assert!(before[last].contains(" Enter[ Info ] ") || !s.has_bar());
            let bar = &open[last];
            assert!(bar.contains(" Enter[ Run ] Esc[ Back ] "), "{bar}");
            if !hidden {
                assert_eq!(open[..list], before[..list], "{height} {pick:?}");
            }
            assert!(
                open[..list]
                    .iter()
                    .any(|l| l.starts_with('>') || l.contains("> "))
            );
            (_, s.offset) = render(&s);
            // A question and an answer take the second line, not a row.
            send(&mut s, F6);
            assert_eq!(shown(&s)[..list], open[..list], "{height} {pick:?}");
            send(&mut s, F3);
            assert_eq!(shown(&s), before, "{height} {pick:?}");
        }
    }
}

#[test]
fn it_follows_the_row_and_names_it() {
    let mut s = some();
    s.size = (120, 60);
    send(&mut s, F3);
    assert!(line(&s).ends_with("  T1400 by Codex"), "{}", line(&s));
    let mut named = std::collections::BTreeSet::new();
    s.view.selected = s.picks().first().cloned();
    for _ in s.picks() {
        named.insert(line(&s).split("Slow").nth(1).unwrap().trim().to_owned());
        send(&mut s, b"\x1b[B");
        assert!(s.view.menu.is_some());
    }
    assert!(named.contains("T1505 by Claude"), "{named:?}");
    assert!(named.contains("T1505a by Claude"), "{named:?}");
    assert!(named.contains(CODEX), "{named:?}");
}

#[test]
fn a_row_that_leaves_takes_the_second_line_with_it() {
    let mut s = some();
    send(&mut s, F7);
    send(&mut s, F7);
    assert!(s.view.confirm.is_some());
    s.live.retain(|r| r.pid != 301);
    s.agents = None;
    s.reconcile();
    assert_ne!(s.view.selected, Some(job(CODEX, "301")));
    assert!(s.view.menu.is_none() && s.view.confirm.is_none());
    assert!(render(&s).0.contains("That row is gone"));
    send(&mut s, b"y");
    assert_eq!(s.view.deed, None);
}

#[test]
fn halt_asks_once_and_only_a_yes_stops() {
    let mut s = some();
    send(&mut s, F7);
    for no in [b"n".as_slice(), b"\r", F7, b" ", b"q"] {
        send(&mut s, F7);
        assert_eq!(line(&s), "Halt T1400 by Codex? y/n");
        send(&mut s, no);
        assert_eq!((&s.view.deed, &s.view.confirm), (&None, &None), "{no:?}");
        assert_eq!(chosen(&s), "F7 Halt");
    }
    send(&mut s, b"\ry");
    assert_eq!(
        s.view.deed,
        Some((Deed::Halt, r1(), "T1400 by Codex".into()))
    );
    assert_eq!(line(&s), "Halting T1400 by Codex");
}

#[test]
fn an_agent_below_another_job_of_a_run_is_not_the_run() {
    let mut s = some();
    let below = |pid, parent, name| {
        let mut p = Member::outside(pid, 1, name, None);
        p.parent = parent;
        p
    };
    s.living[0].members = vec![
        below(200, 1, "claude.exe"),
        below(250, 200, "bash.exe"),
        below(301, 250, "codex.exe"),
    ];
    let why = s.target(Act::Halt).unwrap_err();
    assert_eq!(why, "It runs inside T1400 by Codex: choose that");
    s.view.selected = Some(job(CLAUDE, "200"));
    assert_eq!(s.target(Act::Halt), Ok(r1()));
}

#[test]
fn what_cannot_be_used_says_why_and_does_nothing() {
    let mut s = some();
    s.size = (120, 60);
    let app = "This is the app itself";
    let alone = "It shares the process of its session or app";
    let strike = "Nothing recorded to strike here";
    let desktop = s.picks().into_iter().find(|p| matches!(p, Pick::App(_)));
    for (pick, keys, why) in [
        (job(CLAUDE, "200/T1505a"), vec![F6, F7, F9], alone),
        (
            Pick::Provider(CLAUDE.into()),
            vec![F6, F7, F9],
            "Choose a task",
        ),
        (desktop.unwrap(), vec![F6, F7, F9], "Choose a task"),
        (
            Pick::Record(CODEX.into(), "old".into()),
            vec![F6, F7, F9],
            "This run has ended",
        ),
        (job(CODEX, "301"), vec![F8], strike),
    ] {
        s.view.selected = Some(pick.clone());
        for key in keys {
            send(&mut s, if key == F9 { F3 } else { key });
            assert!(raw(&s).contains("\x1b[2m"), "dimmed: {}", raw(&s));
            send(&mut s, key);
            let line = line(&s);
            assert!(line.starts_with(why), "{pick:?}: {line}");
            let v = &s.view;
            assert!(v.confirm.is_none() && v.deed.is_none() && v.form.is_none());
            send(&mut s, F3);
        }
    }
    // A process that is the desktop app, should one ever be a row.
    let frame = s.agents.as_ref().unwrap();
    let mut all = frame.trees.values().flat_map(|(_, t)| &t.processes);
    let main = all.find(|m| procs::desktop(m)).unwrap().id.pid;
    s.view.selected = Some(job(CLAUDE, &main.to_string()));
    let why = s.target(Act::Freeze).unwrap_err();
    assert!(why.starts_with(app), "{why}");
}

#[test]
fn a_task_aeon_did_not_start_is_its_own_process_tree() {
    let mut s = some();
    s.living.clear();
    let frame = s.agents.as_ref().unwrap();
    let mut all = frame.trees.values().flat_map(|(_, t)| &t.processes);
    let start = all.find(|m| m.id.pid == 301).unwrap().id.start;
    send(&mut s, F6);
    send(&mut s, F6);
    let deed = (
        Deed::Freeze,
        Target::Tree(301, start),
        "T1400 by Codex".into(),
    );
    assert_eq!(s.view.deed, Some(deed));
    assert_eq!(line(&s), "Freezing T1400 by Codex");
}

#[test]
fn hibernate_asks_first_with_what_the_task_holds_and_only_a_yes_does_it() {
    let mut s = some();
    s.size = (160, 60);
    s.living[0].members[0].bytes = 800 * 1024 * 1024;
    send(&mut s, F3);
    send(&mut s, RIGHT);
    assert_eq!(chosen(&s), "Hibernate");
    let asks = "Hibernate T1400 by Codex? It holds 800 MB: the agent 800 MB; its processes end, and `aeon wake` lets it go on. y/n";
    for no in [b"n".as_slice(), b" ", b"q"] {
        send(&mut s, b"\r");
        assert_eq!(line(&s), asks);
        send(&mut s, no);
        assert_eq!((&s.view.deed, &s.view.confirm), (&None, &None), "{no:?}");
    }
    // It has no key: a click on its word does the same.
    let words = line(&s);
    let at = words.find("Hibernate").unwrap() as u16 + 1;
    let last = s.size.1 - 1;
    assert!(!s.click(at, last, std::path::Path::new("logs")));
    assert_eq!(line(&s), asks);
    send(&mut s, b"n");
    // A narrow screen still says what it costs, and the answer to give.
    s.size.0 = 60;
    send(&mut s, b"\r");
    assert_eq!(line(&s), "Hibernate T1400 by Codex? Its processes end. y/n");
    send(&mut s, b"y");
    let name = "T1400 by Codex".to_owned();
    assert_eq!(s.view.deed, Some((Deed::Hibernate, r1(), name)));
    assert_eq!(line(&s), "Hibernating T1400 by Codex");
    // A task Aeon did not start: nothing would wake it, and Freeze is named.
    let mut s = some();
    s.living.clear();
    let why = s.target(Act::Hibernate).unwrap_err();
    assert_eq!(why, acts::NOT_OURS);
    assert!(why.contains("Freeze"), "{why}");
    send(&mut s, F3);
    send(&mut s, RIGHT);
    send(&mut s, b"\r");
    assert!(line(&s).starts_with(acts::NOT_OURS), "{}", line(&s));
    assert!(s.view.confirm.is_none() && s.view.deed.is_none());
}

#[test]
fn a_frozen_row_says_so_everywhere_and_can_only_go_on() {
    let mut s = some();
    s.size = (120, 60);
    s.idle.insert(301, 7200);
    let row = |s: &Snapshot| shown(s).into_iter().find(|l| l.contains("T1400")).unwrap();
    assert!(row(&s).contains("stalled"));
    stand(&mut s, 301, true, Level::Normal);
    assert!(row(&s).contains("  frozen  ") && !row(&s).contains("stalled"));
    send(&mut s, b"\r");
    let detail = render(&s).0;
    assert!(detail.contains("State frozen"), "{detail}");
    assert!(!detail.contains("stalled"), "{detail}");
    send(&mut s, b"\r");
    // Folded, the provider still says it.
    s.view.folded.insert(CODEX.into());
    assert!(
        render(&s).0.contains("1 model, 1 job, 1 frozen"),
        "{}",
        render(&s).0
    );
    s.view.folded.clear();
    send(&mut s, F6);
    assert!(line(&s).starts_with(">F6 Resume "), "{}", line(&s));
    send(&mut s, b"\r");
    let name = "T1400 by Codex".to_owned();
    assert_eq!(s.view.deed, Some((Deed::Resume, r1(), name)));
}

#[test]
fn a_priority_is_chosen_in_the_same_line() {
    let mut s = some();
    stand(&mut s, 301, false, Level::Normal);
    let bare = shown(&s);
    assert!(!bare.concat().contains("priority"));
    send(&mut s, F3);
    let list = |s: &Snapshot| shown(s)[..50].to_vec();
    let before = list(&s);
    send(&mut s, F9);
    let text = "Priority   High  > Normal (now)    Low    Idle   T1400 by Codex";
    assert_eq!(line(&s), text);
    assert_eq!(list(&s), before);
    for next in ["Low", "Idle", "High", "Normal (now)", "Low"] {
        send(&mut s, RIGHT);
        assert_eq!(chosen(&s), next);
    }
    send(&mut s, LEFT);
    assert_eq!(chosen(&s), "Normal (now)");
    // Back to the items, nothing done.
    send(&mut s, F9);
    assert_eq!(chosen(&s), "F9 Priority");
    send(&mut s, b"\r");
    s.handle(keys::ESC, Path::new(LOGS));
    assert_eq!((chosen(&s), &s.view.deed), ("F9 Priority".into(), &None));
    send(&mut s, b"\r");
    send(&mut s, RIGHT);
    send(&mut s, b"\r");
    let deed = Deed::Priority(Level::Low);
    let name = "T1400 by Codex".to_owned();
    assert_eq!(s.view.deed, Some((deed, r1(), name)));
    // The row shows it, the choice marks it.
    s.view.deed = None;
    stand(&mut s, 301, false, Level::Low);
    let row = |s: &Snapshot| shown(s).into_iter().find(|l| l.contains("T1400")).unwrap();
    assert!(row(&s).contains("  priority Low  "), "{}", row(&s));
    send(&mut s, F9);
    assert_eq!(chosen(&s), "Low (now)");
    // Another row: the choice was not for that one.
    send(&mut s, b"\x1b[A");
    assert_eq!(chosen(&s), "F9 Priority");
    // Every width.
    s.view.selected = Some(job(CODEX, "301"));
    send(&mut s, F9);
    for width in 8..130 {
        s.size.0 = width;
        let text = line(&s);
        assert!(text.chars().count() < usize::from(width), "{width}: {text}");
        assert!(chosen(&s).starts_with("Low"), "{width}: {text}");
    }
    // By mouse.
    s.size = (80, 60);
    let x = line(&s).find("Idle").unwrap() + 1;
    send(&mut s, format!("\x1b[<0;{x};59M").as_bytes());
    assert_eq!(s.view.deed.unwrap().0, Deed::Priority(Level::Idle));
}

#[test]
fn slow_is_one_press_and_full_speed_the_way_back() {
    let mut s = some();
    s.size = (120, 60);
    s.idle.insert(301, 7200);
    stand(&mut s, 301, false, Level::Normal);
    let row = |s: &Snapshot| shown(s).into_iter().find(|l| l.contains("T1400")).unwrap();
    assert!(row(&s).contains("stalled"));
    send(&mut s, F3);
    send(&mut s, F10);
    let name = || "T1400 by Codex".to_owned();
    assert_eq!(s.view.deed.take(), Some((Deed::Slow(25), r1(), name())));
    assert_eq!(line(&s), "Slowing T1400 by Codex");
    let is = s.standing.get_mut(&301).unwrap();
    (is.slow, is.level) = (true, Level::Idle);
    assert!(row(&s).contains("  running  slow  "), "{}", row(&s));
    send(&mut s, RIGHT);
    assert!(line(&s).contains(" F10 Full speed "), "{}", line(&s));
    // All of it still fits 80 columns.
    s.size.0 = 80;
    for word in ["F6", "F7", "F8", "F9", "F10", "Full", "T1400 by Codex"] {
        assert!(line(&s).contains(word), "{word}: {}", line(&s));
    }
    // From the choice of a priority too.
    send(&mut s, F9);
    send(&mut s, F9);
    send(&mut s, F10);
    assert_eq!(s.view.deed.take(), Some((Deed::FullSpeed, r1(), name())));
}

#[test]
fn slowing_asks_first_where_the_way_back_needs_rights() {
    let mut s = some();
    stand(&mut s, 301, false, Level::Normal);
    s.standing.get_mut(&301).unwrap().one_way = true;
    send(&mut s, F3);
    send(&mut s, F10);
    let asks = "Slow T1400 by Codex? Full speed later needs CAP_SYS_NICE. y/n";
    assert_eq!((line(&s).as_str(), &s.view.deed), (asks, &None));
    send(&mut s, b"n");
    assert_eq!(s.view.deed, None);
    send(&mut s, F10);
    send(&mut s, b"y");
    assert_eq!(s.view.deed.unwrap().0, Deed::Slow(25));
}

#[test]
fn an_act_shows_on_its_row_at_once_and_two_do_not_wait_for_each_other() {
    let mut s = some();
    let row = |s: &Snapshot, task: &str| {
        let mine = |l: &String| l.trim_start_matches([' ', '>']).starts_with(task);
        shown(s).into_iter().find(mine).unwrap()
    };
    let done = |deed, target: Target, answer: &str| Done::Acted(deed, target, Ok(answer.into()));
    send(&mut s, F3);
    send(&mut s, F6);
    let errands = s.errands();
    let [Errand::Act(Deed::Freeze, run, name)] = &errands[..] else {
        panic!("no act");
    };
    assert_eq!((run, name.as_str()), (&r1(), "T1400 by Codex"));
    // Another one on the same task asks nobody; one on another task does.
    send(&mut s, F6);
    assert!(s.errands().is_empty());
    assert_eq!(line(&s), "Still busy with that one");
    let tree = Target::Tree(200, 1);
    s.view.selected = Some(job(CLAUDE, "200"));
    s.order(Deed::Freeze, tree.clone());
    assert_eq!(s.errands().len(), 1);
    // While both go on they say so, whatever key comes next.
    send(&mut s, b"\x1bOR");
    assert!(s.view.menu.is_none());
    let frame = shown(&s).join("\n");
    assert_eq!(frame.matches("Freezing ").count(), 2, "{frame}");
    // What came of the later one does not wait for the first.
    let frozen = |s: &Snapshot| [301, 200].map(|pid| s.frozen(pid));
    assert!(s.done(
        done(Deed::Freeze, tree.clone(), "quick: frozen"),
        std::time::Instant::now()
    ));
    assert_eq!(frozen(&s), [false, true]);
    assert!(shown(&s).join("\n").contains("quick: frozen"));
    s.done(
        done(Deed::Freeze, r1(), "slow: frozen"),
        std::time::Instant::now(),
    );
    assert_eq!(frozen(&s), [true, true]);
    assert!(row(&s, "T1400").contains("frozen"), "{}", row(&s, "T1400"));
    assert!(s.view.doing.is_empty());
    // One that failed changes nothing but the line.
    s.done(
        Done::Acted(Deed::Resume, r1(), Err("not resumed: no".into())),
        std::time::Instant::now(),
    );
    assert_eq!(frozen(&s), [true, true]);
    assert!(shown(&s).join("\n").contains("not resumed: no"));
    s.done(
        done(Deed::Resume, r1(), "goes on"),
        std::time::Instant::now(),
    );
    assert_eq!(frozen(&s), [false, true]);
    s.done(
        done(Deed::Priority(Level::High), r1(), "high"),
        std::time::Instant::now(),
    );
    assert_eq!(s.standing[&301].level, Level::High);
    s.done(
        done(Deed::Slow(25), r1(), "slow"),
        std::time::Instant::now(),
    );
    let is = s.standing[&301];
    assert_eq!((is.slow, is.level), (true, Level::Idle));
    s.done(
        done(Deed::FullSpeed, r1(), "fast"),
        std::time::Instant::now(),
    );
    assert!(!s.standing[&301].slow);
    // Halted, though it was frozen: a run, and a task that is none.
    s.done(
        done(Deed::Freeze, r1(), "frozen"),
        std::time::Instant::now(),
    );
    for (target, task) in [(r1(), "T1400"), (tree, "T1505 ")] {
        s.done(
            done(Deed::Halt, target, "halted"),
            std::time::Instant::now(),
        );
        assert!(row(&s, task).contains("stopped"), "{}", row(&s, task));
    }
}

#[test]
fn a_command_finds_the_task_of_a_row() {
    let mut s = some();
    let (target, name) = s.find(Deed::Halt, "T1400").unwrap().unwrap();
    assert_eq!((target, name.as_str()), (r1(), "T1400 by Codex"));
    assert!(s.find(Deed::Freeze, "T1505a").unwrap().is_err());
    assert_eq!(s.find(Deed::Freeze, "T9"), None);
    s.live[1].task = s.live[0].task.clone();
    let task = s.live[0].task.clone().unwrap();
    let why = s.find(Deed::Halt, &task).unwrap().unwrap_err();
    assert_eq!(why, format!("{task} is the task of 2 agents"));
}

#[test]
fn a_click_on_either_line_does_the_item() {
    let mut s = some();
    s.size.0 = 120;
    let rows = s.size.1;
    let click = |s: &mut Snapshot, y: u16, word: &str| {
        let frame = shown(s);
        let bar = frame[usize::from(y) - 1].replace(['[', ']'], "");
        let text = if y < rows { line(s) } else { bar };
        let x = text.find(word).unwrap_or_else(|| panic!("{word}: {text}")) + 1;
        ends(s, format!("\x1b[<0;{x};{y}M").as_bytes())
    };
    assert!(!click(&mut s, rows, "Actions"));
    assert_eq!(chosen(&s), "F6 Freeze");
    assert!(!click(&mut s, rows - 1, "Halt"));
    assert_eq!(line(&s), "Halt T1400 by Codex? y/n");
    send(&mut s, b"n");
    // A row of the list: the line is for that one, nothing opens.
    let y = shown(&s).iter().position(|l| l.contains("T1505 ")).unwrap() + 1;
    send(&mut s, format!("\x1b[<0;20;{y}M").as_bytes());
    assert_eq!(s.view.selected, Some(job(CLAUDE, "200")));
    assert!(s.view.menu.is_some() && s.view.form.is_none());
    assert!(!click(&mut s, rows - 1, "Slow"));
    assert_eq!(s.view.deed.take().unwrap().0, Deed::Slow(25));
    send(&mut s, F3);
    assert!(click(&mut s, rows, "Quit"));
}

#[test]
fn a_short_screen_has_the_second_line_without_the_first() {
    let mut s = some();
    s.size = (100, 5);
    assert!(!s.has_bar());
    send(&mut s, F7);
    assert_eq!(chosen(&s), "F7 Halt");
    assert_eq!(shown(&s).len(), 5);
    // A plain print has neither.
    s.size = (0, 0);
    assert!(!render(&s).0.contains("F7"));
}

#[test]
fn the_second_line_is_grey_where_the_first_is_white() {
    let mut s = some();
    s.size = (120, 60);
    send(&mut s, F7);
    let bar = |s: &Snapshot| render(s).0.rsplit("\r\n").next().unwrap().to_owned();
    let white = "\x1b[7m";
    let first = bar(&s);
    assert!(first.contains("F2\x1b[7m Search \x1b[27m"));
    for (shade, on) in [
        (Shade::Many, "\x1b[38;5;16;48;5;248m"),
        (Shade::Sixteen, "\x1b[97;100m"),
        (Shade::Plain, white),
    ] {
        s.view.shade = shade;
        assert_eq!(bar(&s), first, "the first line is as it was");
        let raw = raw(&s);
        assert!(raw.contains(&format!(" F10{on} Slow ")), "{raw:?}");
        // The highlighted one is white, bold and marked.
        assert!(raw.contains(&format!(">\x1b[1mF7{white} Halt ")), "{raw:?}");
        // What can't be used is dim and has no ground.
        assert!(raw.contains(" \x1b[2mF8 Strike \x1b[22m"), "{raw:?}");
        if shade != Shade::Plain {
            assert_eq!(raw.matches(white).count(), 1, "{raw:?}");
            let ends = raw.matches("\x1b[39;49m").count();
            assert_eq!(raw.matches(on).count(), ends);
        }
    }
    s.view.shade = Shade::Many;
    send(&mut s, RIGHT);
    assert!(
        raw(&s).contains(">\x1b[2mF8\x1b[7m Strike "),
        "{:?}",
        raw(&s)
    );
}

#[test]
fn the_grey_is_one_the_terminal_has() {
    let of = |vars: &[(&str, &str)], windows| {
        let get = |name: &str| {
            let found = vars.iter().find(|(n, _)| *n == name);
            found.map(|(_, v)| v.to_string())
        };
        Shade::of(get, windows)
    };
    assert_eq!(of(&[], true), Shade::Many);
    assert_eq!(of(&[("NO_COLOR", "1")], true), Shade::Plain);
    assert_eq!(of(&[("NO_COLOR", "")], true), Shade::Many);
    assert_eq!(of(&[("TERM", "xterm-256color")], false), Shade::Many);
    assert_eq!(
        of(&[("TERM", "xterm"), ("COLORTERM", "truecolor")], false),
        Shade::Many
    );
    assert_eq!(of(&[("TERM", "linux")], false), Shade::Sixteen);
    assert_eq!(of(&[("TERM", "vt100")], false), Shade::Plain);
    assert_eq!(of(&[], false), Shade::Plain);
}

#[test]
fn the_help_and_the_two_lines_name_the_same_keys() {
    let mut s = some();
    s.size = (150, 60);
    let now = std::time::Instant::now();
    s.view.accounts = super::super::accounts::Accounts::new(now, Default::default());
    send(&mut s, F3);
    let frame = shown(&s);
    let strip = |l: &str| l.replace(['[', ']', '>'], "");
    let mut bars = vec![strip(&line(&s)), strip(&frame[59])];
    let help = format!("\n{}", keys::help(usize::MAX, false).join("\n"));
    let on = |bar: &str| -> Vec<String> {
        let words = bar.split_whitespace();
        let keys = words.filter(|w| w.starts_with('F') && w[1..].parse::<u8>().is_ok());
        keys.map(str::to_owned).collect()
    };
    assert_eq!(on(&bars[0]), ["F6", "F7", "F8", "F9", "F10"]);
    assert_eq!(
        on(&bars[1]),
        ["F1", "F2", "F3", "F4", "F5", "F9", "F12", "F10"]
    );
    send(&mut s, F4);
    bars.push(strip(&line(&s)));
    assert_eq!(on(&bars[2]), ["F6", "F7", "F8", "F9"]);
    let on: Vec<_> = bars.iter().flat_map(|b| on(b)).collect();
    for key in keys::KEYS.iter().filter(|k| k.bar.starts_with('F')) {
        assert!(
            on.contains(&key.bar.to_owned()),
            "{} is on no line",
            key.bar
        );
        assert!(help.contains(&format!("\n{} ", key.bar)), "{}", key.bar);
    }
    for (key, word) in [
        ("F2", "providers with the typed text"),
        ("F3", "Actions"),
        ("F4", "View"),
        ("F6", "sort by CPU"),
        ("F7", "collapse"),
        ("F8", "expand"),
        ("F6", "freeze"),
        ("F8", "strike"),
        ("F9", "View: settings"),
    ] {
        let own = help.lines().find(|l| l.starts_with(key)).unwrap();
        assert!(own.contains(word), "{own}");
    }
}

#[test]
fn the_view_line_sorts_folds_and_opens_and_stays() {
    let mut s = some();
    s.size = (80, 60);
    // It needs no row and names none.
    s.view.selected = None;
    s.view.sort = Sort::Cpu;
    send(&mut s, F4);
    let full = |sort: &str| {
        format!(">F6 Sort by CPU: {sort}   F7 Collapse   F8 Expand tree   F9 Settings")
    };
    assert_eq!(line(&s).trim(), full("on"));
    s.view.selected = Some(job(CODEX, "301"));
    s.reconcile();
    assert_eq!(line(&s).trim(), full("on"));
    // A switch, by key, Enter and click.
    send(&mut s, F6);
    assert_eq!(s.view.sort, Sort::Task);
    assert_eq!(line(&s).trim(), full("off"));
    send(&mut s, b"\r");
    assert_eq!(s.view.sort, Sort::Cpu);
    // Another order by its letter: the switch is off, and F6 brings CPU.
    send(&mut s, b"s");
    assert_eq!(s.view.sort, Sort::Memory);
    assert_eq!(line(&s).trim(), full("off"));
    send(&mut s, F6);
    assert_eq!(s.view.sort, Sort::Cpu);
    let providers = |s: &Snapshot| {
        let rows = jobs::rows(s);
        rows.iter().filter(|r| r.level == 0 && r.children).count()
    };
    send(&mut s, F7);
    assert_eq!(s.view.folded.len(), providers(&s));
    assert!(jobs::rows(&s).iter().all(|r| r.level == 0));
    assert_eq!(chosen(&s), "F7 Collapse");
    // Nothing left to fold: dimmed, and it says so.
    assert!(raw(&s).contains(">\x1b[2mF7"), "{:?}", raw(&s));
    send(&mut s, F7);
    assert_eq!(s.view.said.as_deref(), Some("Every provider is collapsed"));
    // Opened again, all levels. A row still folds by itself.
    s.view.said = None;
    send(&mut s, RIGHT);
    assert_eq!(chosen(&s), "F8 Expand tree");
    send(&mut s, b"\r");
    assert!(s.view.folded.is_empty());
    assert!(s.view.unfolded.contains(CODEX));
    send(&mut s, b" ");
    assert_eq!(s.view.folded.len(), 1);
    assert!(s.view.menu.is_some());
    // F10 is no item here, and still quits.
    send(&mut s, RIGHT);
    assert_eq!(chosen(&s), "F9 Settings");
    send(&mut s, RIGHT);
    assert_eq!(chosen(&s), "F6 Sort by CPU: on");
    send(&mut s, LEFT);
    assert_eq!(chosen(&s), "F9 Settings");
    assert!(ends(&mut s, F10));
}

#[test]
fn only_one_second_line_is_open_and_each_key_swaps_or_closes() {
    let mut s = some();
    s.view.sort = Sort::Cpu;
    let above = shown(&s).len() - 2;
    let before = shown(&s);
    send(&mut s, F4);
    assert_eq!(chosen(&s), "F6 Sort by CPU: on");
    assert_eq!(shown(&s)[..above], before[..above]);
    send(&mut s, F3);
    assert_eq!(chosen(&s), "F6 Freeze");
    send(&mut s, F4);
    assert_eq!(chosen(&s), "F6 Sort by CPU: on");
    send(&mut s, F4);
    assert!(s.view.menu.is_none());
    assert_eq!(shown(&s), before);
    send(&mut s, F4);
    send(&mut s, b"\x1b");
    s.handle(keys::ESC, Path::new(LOGS));
    assert!(s.view.menu.is_none());
    // While none is open F6 to F8 are those of Actions; F5 is nobody's.
    send(&mut s, b"\x1b[15~");
    assert_eq!(shown(&s), before);
    send(&mut s, F7);
    assert_eq!(chosen(&s), "F7 Halt");
    // The details have no table to change.
    send(&mut s, F3);
    send(&mut s, b"\r");
    assert!(s.view.detail.is_some());
    send(&mut s, F4);
    assert!(s.view.menu.is_none());
    // A row that leaves takes Actions with it, not View.
    send(&mut s, b"\r");
    send(&mut s, F4);
    s.view.selected = Some(job(CODEX, "999"));
    s.reconcile();
    assert_eq!(chosen(&s), "F6 Sort by CPU: on");
}

#[test]
fn the_view_line_at_every_width() {
    let mut s = some();
    send(&mut s, F4);
    for width in 12..160 {
        s.size = (width, 60);
        let line = line(&s);
        assert!(line.chars().count() < usize::from(width), "{width}: {line}");
        assert!(line.contains('>'), "{width}: {line}");
        // Words shorten before an item is left out.
        // `off` is a cell longer than `on`.
        if width >= 31 {
            for key in ["F6", "F7", "F8"] {
                assert!(line.contains(key), "{width}: {line}");
            }
        }
    }
}

#[test]
fn the_first_order_does_not_follow_the_load() {
    let mut s = some();
    let names = |s: &Snapshot| -> Vec<String> {
        let rows = jobs::rows(s);
        let own = rows.iter().filter(|r| r.level == 0 && r.children);
        own.map(|r| r.pick.provider().to_owned()).collect()
    };
    s.view.sort = Sort::Task;
    let usual = names(&s);
    let mut by_name = usual.clone();
    by_name.sort();
    assert_eq!(usual, by_name);
    // Nor what started first: the same with the starts the other way round.
    let frame = s.agents.as_mut().unwrap();
    let trees = std::mem::take(&mut frame.trees);
    let turned = trees.into_iter().map(|(mut id, tree)| {
        id.start = u64::from(u32::MAX) - id.start - u64::from(id.pid);
        (id, tree)
    });
    frame.trees = turned.collect();
    assert_eq!(names(&s), usual);
    s.view.sort = Sort::Cpu;
    assert_ne!(names(&s), usual, "the fixture's loads are in another order");
}

#[test]
fn halt_says_when_a_task_ends_without_being_asked() {
    let mut s = some();
    s.view.selected = Some(job(CLAUDE, "200"));
    s.reconcile();
    send(&mut s, F7);
    send(&mut s, F7);
    let tree = matches!(s.view.confirm, Some((Deed::Halt, Target::Tree(..))));
    assert!(tree, "{:?}", s.view.said);
    let said = "It ends at once, unsaved work is lost.";
    let asked = match cfg!(windows) {
        true => format!("Halt T1505 by Claude? {said} y/n"),
        false => "Halt T1505 by Claude? y/n".into(),
    };
    assert_eq!(line(&s), asked);
    for width in 38..80 {
        s.size = (width, 60);
        let line = line(&s);
        assert!(line.ends_with(" y/n"), "{width}: {line}");
        assert_eq!(
            line.contains("nsaved work is lost"),
            cfg!(windows),
            "{line}"
        );
    }
    // One of an `aeon run` is asked to finish first.
    send(&mut s, b"n");
    s.view.selected = Some(job(CODEX, "301"));
    s.size = (80, 60);
    send(&mut s, F7);
    assert_eq!(line(&s), "Halt T1400 by Codex? y/n");
}

#[test]
fn while_the_actions_are_off_no_key_and_no_click_opens_them() {
    let mut s = some();
    s.view.actions = false;
    s.size.0 = 120;
    let bar = render(&s).0.rsplit("\r\n").next().unwrap().to_owned();
    assert!(bar.contains("\x1b[2mF3 Actions \x1b[22m"), "{bar:?}");
    assert!(bar.contains("F4\x1b[7m View \x1b[27m"), "{bar:?}");
    let refused = |s: &mut Snapshot, what: &str| {
        assert_eq!(s.view.said.as_deref(), Some(acts::OFF), "{what}");
        assert!(!s.acting() && s.view.confirm.is_none(), "{what}");
        assert!(s.view.deed.is_none() && s.view.form.is_none(), "{what}");
        assert!(render(s).0.contains(acts::OFF), "{what}");
        s.view.said = None;
    };
    for key in [F3, F6, F7, F8] {
        send(&mut s, key);
        refused(&mut s, &format!("{key:?}"));
        assert!(s.view.menu.is_none());
    }
    let at = |s: &Snapshot| {
        let bar = shown(s).last().unwrap().replace(['[', ']'], "");
        (bar.find("Actions").unwrap() + 1, s.size.1)
    };
    let (x, y) = at(&s);
    send(&mut s, format!("\x1b[<0;{x};{y}M").as_bytes());
    refused(&mut s, "a click");
    // In the details too, and not by way of View, which works.
    send(&mut s, b"\r");
    send(&mut s, F3);
    refused(&mut s, "in the details");
    send(&mut s, b"\r");
    send(&mut s, F4);
    send(&mut s, F6);
    assert_eq!(s.view.sort, Sort::Cpu);
    send(&mut s, F3);
    refused(&mut s, "with View open");
    send(&mut s, F4);
    // F10 is no action while nothing is open.
    assert!(ends(&mut s, F10));
}

#[test]
fn the_switch_is_off_and_a_trial_turns_it_on() {
    let with = |value: Option<&str>| {
        acts::on(|name| {
            assert_eq!(name, "AEON_UNTESTED_ACTIONS");
            value.map(str::to_owned)
        })
    };
    assert!(!with(None) && !with(Some("")) && !with(Some("0")));
    assert!(with(Some("1")));
    assert!(!keys::help(usize::MAX, true).join("\n").contains("UNTESTED"));
}

#[test]
fn a_menu_takes_the_second_line_of_no_row() {
    let mut s = some();
    for row in &mut s.live {
        row.cwd = Some(format!("/w/folder-{}", row.pid));
    }
    s.size = (100, 60);
    s.view.selected = s.picks().first().cloned();
    let rows = jobs::rows(&s);
    let more: usize = rows.iter().map(|r| r.more.len()).sum();
    let first: usize = rows.iter().map(|r| r.lines.len()).sum();
    assert!(more >= 4, "{more}");
    for free in 1..=more + 2 {
        s.size.1 = (3 + first + free) as u16;
        let before = shown(&s);
        send(&mut s, F4);
        let list = before.len() - 2;
        assert_eq!(shown(&s)[..list], before[..list], "{free}");
        send(&mut s, F4);
        assert_eq!(shown(&s), before, "{free}");
    }
}

#[test]
fn a_sorted_list_does_not_go_back_to_where_it_stood() {
    let mut s = some();
    s.size = (80, 12);
    s.offset = 7;
    send(&mut s, F4);
    send(&mut s, F6);
    let picked = s.view.selected.clone();
    s.offset = 0;
    send(&mut s, F4);
    assert_eq!((s.offset, &s.view.selected), (0, &picked));
}

#[test]
fn in_the_first_order_what_is_alike_goes_by_its_start() {
    let mut s = some();
    s.view.sort = Sort::Task;
    let ids: Vec<_> = s.agents.as_ref().unwrap().trees.keys().copied().collect();
    let mut turned = ids.clone();
    turned.reverse();
    let starts: Vec<_> = super::super::panes::sorted(&s, turned)
        .iter()
        .map(|i| i.start)
        .collect();
    assert!(starts.len() > 2 && starts.is_sorted(), "{starts:?}");
}
