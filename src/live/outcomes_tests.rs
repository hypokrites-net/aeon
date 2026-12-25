// SPDX-License-Identifier: BSD-3-Clause
//! The window with the runs of a count, on made-up records that go through
//! the same files and tables as real ones.
use super::super::{
    board::Board,
    errand::Errand,
    keys::{Decoder, F10},
    panels::Depth,
    render,
    tests::{agents_fixture, empty_snapshot},
};
use super::*;
use crate::ledger::own;
use std::path::{Path, PathBuf};

const NOON: &str = "2026-12-17T12:00:00Z";
const KINDS: [(Outcome, u8); 4] = [
    (Outcome::Landed, b'n'),
    (Outcome::Failed, b'i'),
    (Outcome::Lost, b't'),
    (Outcome::LeftOut, b'l'),
];
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";

/// Outcomes with so many runs on the day of `now`: landed, failed, lost and
/// left out.
pub(in crate::live) fn day(now: Time, counts: [usize; 4]) -> Arc<Outcomes> {
    let mut facts = Facts {
        landings: true,
        any: true,
        ..Facts::default()
    };
    let mut records = Vec::new();
    for ((what, _), n) in KINDS.into_iter().zip(counts) {
        for i in 0..n {
            let time = Some(now - chrono::Duration::seconds(i as i64));
            let id = format!("{}-{i:04}", what.word());
            if what == Outcome::LeftOut {
                records.push(json!({"event": "strike", "run_id": id, "reason": "wrong"}));
            }
            facts.runs.push(Fact {
                id,
                end: time,
                landed: what == Outcome::Landed,
                landed_at: time,
                decided: (what == Outcome::Failed).then(|| "failed".into()),
                how: (what == Outcome::Lost).then(|| own::LOST.into()),
                ..Fact::default()
            });
        }
    }
    facts.runs.sort_by(|a, b| a.id.cmp(&b.id));
    let strikes = Arc::new(Strikes::from_events(&records));
    Arc::<Outcomes>::default().of(&Arc::new(facts), &strikes)
}

/// Text without its colours.
fn plain_text(text: &str) -> String {
    let mut parts = text.split('\x1b');
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}

fn screen(s: &Snapshot) -> Vec<String> {
    let frame = plain_text(&render(s).0);
    frame.split("\r\n").map(str::to_owned).collect()
}

fn has(s: &Snapshot, text: &str) -> bool {
    screen(s).iter().any(|row| row.contains(text))
}

#[track_caller]
fn shows(s: &Snapshot, text: &str) {
    assert!(has(s, text), "{text}\n{}", screen(s).join("\n"));
}

fn send(s: &mut Snapshot, bytes: &[u8]) {
    let logs = Path::new("state/logs");
    let mut decoder = Decoder::default();
    for byte in bytes.iter().copied().map(Some).chain([None]) {
        let key = decoder.feed(byte);
        let end = match (key, &decoder) {
            (Some(_), &Decoder::Click(x, y)) => s.click(x, y, logs),
            (Some(key), &Decoder::Wheel(x, y)) => s.wheel(key, (x, y), logs),
            (Some(key), _) => s.handle(key, logs),
            (None, &Decoder::Drag(x, y)) => {
                s.drag((x, y), logs);
                false
            }
            (None, _) => false,
        };
        assert!(!end, "{bytes:?} ended the view");
    }
}

/// The column and the row where `text` stands, counted from 1.
#[track_caller]
fn at(s: &Snapshot, text: &str) -> (usize, usize) {
    let all = screen(s);
    let y = all.iter().position(|r| r.contains(text));
    let y = y.unwrap_or_else(|| panic!("no {text}\n{}", all.join("\n")));
    let before = all[y].split(text).next().unwrap();
    (before.chars().count() + 1, y + 1)
}

fn click_at(s: &mut Snapshot, (x, y): (usize, usize)) {
    send(s, format!("\x1b[<0;{x};{y}M").as_bytes());
}

#[track_caller]
fn click(s: &mut Snapshot, text: &str) {
    let place = at(s, text);
    click_at(s, place);
}

/// A state folder with made-up runs.
struct Root {
    dir: crate::scratch::Scratch,
    lines: Vec<Value>,
}

impl Root {
    fn new(name: &str) -> Self {
        let dir = crate::scratch::test_dir(&format!("outcomes-{name}"));
        std::fs::create_dir_all(crate::store::ledger_dir(&dir)).unwrap();
        // Without an event log the tables are not made.
        std::fs::write(own::log(&dir), "{}\n").unwrap();
        Self {
            dir,
            lines: Vec::new(),
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.to_path_buf()
    }

    /// A run that ended then, after 72 s.
    fn end(&mut self, id: &str, agent: &str, task: &str, at: &str, more: Value) {
        let mut end = json!({"event": "end", "run_id": id, "agent": agent, "task": task,
            "title": format!("title of {task}"), "ts": at, "duration_s": 72.0, "exit": 0,
            "cause": "ok"});
        let fields = end.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        self.lines.push(end);
    }

    fn outcome(&mut self, id: &str, result: &str, at: &str, more: Value) {
        let mut outcome = json!({"event": "outcome", "run_id": id, "result": result, "ts": at});
        let fields = outcome.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        self.lines.push(outcome);
    }

    /// What the live view reads of it.
    fn read(&self, s: &mut Snapshot) {
        let text: String = self.lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(crate::store::records_file(&self.dir), text).unwrap();
        crate::ledger::db::build(&self.dir).unwrap();
        own::catch_up(&self.dir, Duration::from_secs(60)).unwrap();
        s.strikes = Strikes::load(&self.dir).unwrap();
        let facts = Arc::new(own::facts(&self.dir).expect("the tables"));
        s.outcomes = s.outcomes.of(&facts, &s.strikes);
        s.reconcile();
    }
}

/// Some of each: today, yesterday and long ago.
fn ledger(name: &str) -> Root {
    let mut root = Root::new(name);
    let all = json!({});
    for (id, agent, task, at) in [
        ("land-1", "Claude", "T101::Reef", "2026-12-17T09:00:00Z"),
        ("land-2", "Codex", "T102", "2026-12-17T00:00:00Z"),
        ("land-3", "Codex", "T103", "2026-12-16T23:59:59Z"),
        ("land-4", "Grok", "T104", "2026-12-01T10:00:00Z"),
    ] {
        root.end(id, agent, task, at, all.clone());
    }
    let whole = json!({"commit": "8096079aaaabbbbccccddddeeeeffff000011112",
        "landed_added": 120, "landed_removed": 7});
    root.outcome("land-1", "landed", "2026-12-17T10:00:00Z", whole);
    root.lines.push(
        json!({"event": "verdict", "run_id": "land-1", "reviewer": "Marlin",
        "verdict": "done", "ts": "2026-12-17T09:30:00Z"}),
    );
    root.outcome("land-2", "landed", "2026-12-17T00:00:00Z", all.clone());
    root.outcome("land-3", "landed", "2026-12-16T23:59:59Z", all.clone());
    root.lines.push(
        json!({"event": "verdict", "run_id": "land-3", "agent": "Grok",
        "verdict": "done", "ts": "2026-12-16T23:59:59Z"}),
    );
    root.outcome("land-4", "landed", "2026-12-01T10:00:00Z", all.clone());
    for (id, agent, task, at, cause, line, exit) in [
        (
            "bad-1",
            "Codex",
            "T101::Reef",
            "2026-12-17T08:00:00Z",
            "timeout",
            "stalled: no progress",
            -1,
        ),
        (
            "bad-2",
            "Codex",
            "T202",
            "2026-12-17T07:00:00Z",
            "failed",
            "fatal: out of memory",
            1,
        ),
        (
            "bad-3",
            "Grok",
            "T203",
            "2026-12-17T06:00:00Z",
            "failed",
            "exit code 3",
            3,
        ),
        (
            "bad-4",
            "Grok",
            "T204",
            "2026-12-15T06:00:00Z",
            "failed",
            "no such file",
            2,
        ),
    ] {
        let more = json!({"cause": cause, "cause_line": line, "exit": exit});
        root.end(id, agent, task, at, more);
        root.outcome(id, "failed", at, all.clone());
    }
    root.end(
        "lost-1",
        "Claude",
        "T301",
        "2026-12-17T05:00:00Z",
        json!({"cause": null,
        "exit": null, "finish_reason": "lost"}),
    );
    root.end(
        "left-1",
        "Codex",
        "T401",
        "2026-12-17T04:00:00Z",
        json!({"cause": "setup", "cause_line": "not logged in", "exit": 1}),
    );
    root.end(
        "left-2",
        "Codex",
        "T402",
        "2026-12-02T04:00:00Z",
        json!({"cause": "setup", "cause_line": "not logged in", "exit": 1}),
    );
    root.lines
        .push(json!({"event": "verdict", "run_id": "none-1", "ts": "2026-12-03T00:00:00Z"}));
    root
}

/// Both looks on these records, at noon UTC in a zone an hour ahead.
fn looks(root: &Root, size: (u16, u16)) -> [Snapshot; 2] {
    [false, true].map(|panels| {
        let mut s = agents_fixture();
        s.size = size;
        s.now = NOON.parse().unwrap();
        s.view.unicode = true;
        s.view.here = Here(|_| zone::Zone {
            east: 3600,
            name: "CET".into(),
        });
        s.view.board = panels.then(|| Board::new(Depth::None));
        root.read(&mut s);
        s
    })
}

fn ids(s: &Snapshot) -> Vec<String> {
    let window = s.view.window.as_ref().expect("an open window");
    let list = s.listed(window).0;
    list.into_iter().map(|e| e.id.to_owned()).collect()
}

/// The number in the first line, 0 where the word is missing.
fn number(s: &Snapshot, what: Outcome) -> usize {
    let rows = screen(s);
    let first = rows.iter().find(|r| r.contains("DEC 26")).unwrap();
    let word = format!("{} ", what.word());
    first.split(&word).nth(1).map_or(0, |rest| {
        rest.split(' ').next().unwrap().parse().expect("a number")
    })
}

#[test]
fn a_click_on_a_count_lists_as_many_runs_as_it_says() {
    let mut root = ledger("counts");
    for mut s in looks(&root, (150, 45)) {
        for (what, ids_now) in [
            (Outcome::Landed, &["land-1", "land-2"][..]),
            (Outcome::Failed, &["bad-1", "bad-2", "bad-3"]),
            (Outcome::Lost, &["lost-1"]),
            (Outcome::LeftOut, &["left-1"]),
        ] {
            click(&mut s, &format!("{} ", what.word()));
            assert_eq!(ids(&s), ids_now);
            assert_eq!(number(&s, what), ids_now.len());
            // Each has a row of its own on the screen.
            for id in ids_now {
                let task = s.strikes.feedback.runs[*id]["task"].as_str().unwrap();
                let task = task.split("::").next().unwrap();
                shows(&s, &format!("{task}  title of {task}"));
            }
            let words = format!("{} {} today, 17 DEC 26 UTC: ", ids_now.len(), what.word());
            shows(&s, &words);
        }
    }
    // The same while records come in.
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"i");
        send(&mut s, DOWN);
        assert_eq!(s.window_run(), Some("bad-2"));
        let id = format!("new-{}", s.view.board.is_some());
        let at = format!("2026-12-17T11:59:{}Z", root.lines.len());
        root.end(&id, "Claude", "T205", &at, json!({"cause": "failed"}));
        root.outcome(&id, "failed", &at, json!({}));
        root.read(&mut s);
        assert_eq!(ids(&s)[0], id);
        assert_eq!(number(&s, Outcome::Failed), ids(&s).len());
        shows(&s, "T205  title of T205");
        // The selection stays on its run.
        assert_eq!(s.window_run(), Some("bad-2"));
    }
}

#[test]
fn the_day_ends_at_midnight_utc_for_the_count_and_the_list() {
    let root = ledger("midnight");
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"n");
        s.now = "2026-12-17T23:59:59Z".parse().unwrap();
        assert_eq!((number(&s, Outcome::Landed), ids(&s).len()), (2, 2));
        s.now = "2026-12-18T00:00:00Z".parse().unwrap();
        assert_eq!((number(&s, Outcome::Landed), ids(&s).len()), (0, 0));
        shows(&s, "No run landed today, 18 DEC 26 UTC.");
        shows(&s, "7 shows 3 of the last seven days.");
        // A record of a clock that is ahead is not of today.
        s.now = "2026-12-16T12:00:00Z".parse().unwrap();
        assert_eq!((number(&s, Outcome::Landed), ids(&s).len()), (1, 1));
    }
}

#[test]
fn a_letter_opens_closes_and_switches_and_a_typed_one_is_text() {
    let root = ledger("letters");
    for mut s in looks(&root, (150, 45)) {
        for (what, key) in KINDS {
            assert_eq!(letter(what), char::from(key));
            assert!(what.word().contains(letter(what)));
            send(&mut s, &[key]);
            assert!(s.view.window.as_ref().is_some_and(|w| w.what == what));
            send(&mut s, &[key]);
            assert!(s.view.window.is_none());
        }
        // Another one switches over, to today again.
        send(&mut s, b"n0i");
        let window = s.view.window.as_ref().unwrap();
        assert_eq!((window.what, window.span), (Outcome::Failed, Span::Today));
        send(&mut s, ESC);
        assert!(s.view.window.is_none());
        // In a search, a question and a form they are text, or nothing.
        send(&mut s, b"/nitl");
        assert!(s.view.window.is_none() && s.view.filter == "nitl");
        send(&mut s, ESC);
        s.view.pause = Some(keys::Prompt::Resume { on: 0 });
        send(&mut s, b"n");
        assert!(s.view.window.is_none() && s.view.pause.is_none());
        send(&mut s, b"iffit");
        let what = s.view.window.as_ref().map(|w| w.what);
        assert!(what == Some(Outcome::Failed) && has(&s, "Reason: fit_"));
        // The first one asks whether the reason may be lost.
        send(&mut s, ESC);
        assert!(has(&s, "would be lost") && s.view.form.is_some());
        send(&mut s, ESC);
        send(&mut s, ESC);
        // The help is no text, but it is in front.
        send(&mut s, b"?n");
        assert!(s.view.window.is_none() && s.view.help.is_some());
        send(&mut s, b"?");
    }
}

#[test]
fn a_run_has_its_line_and_a_summary_that_guesses_nothing() {
    let root = ledger("summary");
    let line = |s: &Snapshot, id: &str| {
        let window = s.view.window.as_ref().unwrap();
        let (list, _) = s.listed(window);
        let (_, lines) = s.look_of(window.what, &list, 150);
        s.ran(
            window.what,
            list.iter().find(|e| e.id == id).unwrap(),
            lines,
        )
    };
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"n");
        let run = line(&s, "land-1");
        assert_eq!(
            [
                &run.task, &run.title, &run.agent, &run.took, &run.when, &run.ago
            ],
            [
                "T101",
                "title of T101::Reef",
                "✻ Claude",
                "1m",
                "11:00",
                "2h ago"
            ]
        );
        assert_eq!(run.summary, "8096079 · +120 -7 lines · reviewed by Marlin");
        let run = line(&s, "land-2");
        assert_eq!(run.summary, "unrecorded");
        shows(&s, "2 landed today, 17 DEC 26 UTC: 1 Claude, 1 Codex");
        // Another day has its date, in local time, too.
        send(&mut s, b"7");
        assert_eq!(line(&s, "land-3").when, "00:59");
        let review = line(&s, "land-3").summary;
        assert_eq!(review, "reviewed, by whom is not recorded");
        send(&mut s, b"0");
        assert_eq!(line(&s, "land-4").when, "01 DEC 11:00");

        send(&mut s, b"i");
        let run = line(&s, "bad-1");
        assert_eq!(run.summary, "no answer: no progress, stopped after 1m");
        assert_eq!(run.then, "landed later as 8096079, by Claude, 2h ago");
        shows(
            &s,
            "stopped after 1m · landed later as 8096079, by Claude, 2h ago",
        );
        let run = line(&s, "bad-2");
        assert_eq!(
            (run.summary.as_str(), run.then.as_str()),
            ("fatal: out of memory", "")
        );
        assert_eq!(line(&s, "bad-3").summary, "exit code 3");
        shows(
            &s,
            "Reasons: exit code 3 (1), no answer (1), out of memory (1)",
        );
        send(&mut s, b"7");
        assert_eq!(line(&s, "bad-4").summary, "exit code 2: no such file");

        send(&mut s, b"t");
        let run = line(&s, "lost-1");
        assert!(run.summary.starts_with("ended without a word: "), "{run:?}");
        shows(&s, "Reasons: ended without a word (1)");
        send(&mut s, b"l");
        let run = line(&s, "left-1");
        assert_eq!(run.summary, "setup: cause setup · decided by Aeon");
        assert!(!has(&s, "Reasons:"));
    }
}

#[test]
fn a_reason_is_only_what_the_record_says() {
    let of = |exit: Option<i64>, r: Value| {
        let f = Fact {
            exit,
            ..Fact::default()
        };
        let (short, line) = reason(Outcome::Failed, &f, &r);
        format!("{short} | {line}")
    };
    for (exit, r, said) in [
        (None, json!({}), "no reason recorded | no reason recorded"),
        (None, Value::Null, "no reason recorded | no reason recorded"),
        // It ended well and was judged: nobody wrote down why.
        (
            Some(0),
            json!({"cause": "ok"}),
            "no reason recorded | exit code 0, no reason recorded",
        ),
        (Some(7), json!({}), "exit code 7 | exit code 7"),
        (
            Some(1),
            json!({"cause": "limit", "cause_line": "Error: usage limit reached"}),
            "usage limit | Error: usage limit reached",
        ),
        (
            Some(1),
            json!({"cause": "provider", "cause_line": "error code: 503"}),
            "provider error | provider error: error code: 503",
        ),
        (
            Some(1),
            json!({"cause": "timeout", "cause_line": "the time limit was reached"}),
            "time limit | the time limit was reached",
        ),
        (
            Some(1),
            json!({"cause": "no change"}),
            "changed nothing | changed nothing",
        ),
        (
            Some(134),
            json!({"cause": "failed", "cause_line": "memory allocation of 80 bytes failed"}),
            "out of memory | out of memory: memory allocation of 80 bytes failed",
        ),
        // An older record without a cause: read as `aeon run --explain` does.
        (
            Some(1),
            json!({"stderr_tail": "Error: usage limit reached\n"}),
            "usage limit | Error: usage limit reached",
        ),
    ] {
        assert_eq!(of(exit, r.clone()), said, "{r}");
    }
    let secret = format!("key sk-ant-{}", "a1B2c3D4".repeat(6));
    let (_, line) = reason(
        Outcome::Failed,
        &Fact::default(),
        &json!({"cause": "failed", "cause_line": secret}),
    );
    assert!(!line.contains("a1B2c3D4a1B2"), "{line}");
    let names = ["a", "b", "b", "c", "d", "e", "f"].into_iter();
    let said = tally(names, |name, n| format!("{n} {name}"));
    assert_eq!(said, "2 b, 1 a, 1 c, 1 d, 2 other");
}

#[test]
fn only_a_later_landing_of_the_task_is_told() {
    let mut root = Root::new("later");
    let all = json!({});
    root.end("a", "Codex", "T1", "2026-12-17T08:00:00Z", all.clone());
    root.outcome("a", "landed", "2026-12-17T08:00:00Z", all.clone());
    root.end("b", "Codex", "T1", "2026-12-17T09:00:00Z", all.clone());
    root.outcome("b", "failed", "2026-12-17T09:00:00Z", all.clone());
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"i");
        assert_eq!(ids(&s), ["b"]);
        assert!(!has(&s, "landed later"));
    }
}

#[test]
fn enter_or_a_click_opens_the_details_and_escape_goes_one_step_back() {
    let root = ledger("details");
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"n\r");
        shows(&s, "✓ landed");
        shows(&s, "8096079aaaabbbbccccddddeeeeffff000011112");
        shows(&s, "reviewed by Marlin");
        shows(&s, "land-1");
        send(&mut s, ESC);
        assert!(s.view.window.is_some() && has(&s, "2 landed today"));
        send(&mut s, ESC);
        assert!(s.view.window.is_none());
        send(&mut s, b"i");
        click(&mut s, "T203  title");
        shows(&s, "× failed");
        shows(&s, "exit code 3");
        shows(&s, "3 of 3");
        // A click in them does nothing.
        click(&mut s, "task 3 of 3");
        assert!(s.view.window.as_ref().is_some_and(|w| w.open));
        // Other days show their list.
        send(&mut s, b"7");
        assert!(s.view.window.as_ref().is_some_and(|w| !w.open));
        send(&mut s, b"\x1b[H1\r");
        assert_eq!(s.window_run(), Some("bad-1"));
        shows(&s, "landed later as 8096079, by Claude, 2h ago");
        // The word in the first line closes it from there, too.
        click(&mut s, "failed ");
        assert!(s.view.window.is_none());
        send(&mut s, b"i");
        click(&mut s, "T202  title");
        send(&mut s, b"\r");
        assert_eq!(s.window_run(), Some("bad-2"));
        // A click on its foot or heading does nothing, one beside closes it.
        click(&mut s, "Reasons:");
        assert!(s.view.window.is_some());
        // The classic one is as wide as the screen: its last line is beside.
        let beside = match s.view.board {
            Some(_) => (2, 5),
            None => (2, 43),
        };
        click_at(&mut s, beside);
        assert!(s.view.window.is_none());
        send(&mut s, b"t\r");
        shows(&s, "○ lost");
        send(&mut s, b"l\r");
        shows(&s, "× left out");
        // The details of a run that is gone from the list close.
        s.now = "2026-12-18T00:00:00Z".parse().unwrap();
        s.reconcile();
        assert!(s.view.window.as_ref().is_some_and(|w| !w.open));
    }
}

#[test]
fn one_seven_and_nought_choose_the_days() {
    let root = ledger("days");
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"n");
        for (key, runs, heading) in [
            (
                b"7",
                3,
                "3 landed in the seven days to 17 DEC 26 UTC: 2 Codex, 1 Claude",
            ),
            (b"0", 4, "4 landed in all: 2 Codex, 1 Claude, 1 Grok"),
            (b"1", 2, "2 landed today, 17 DEC 26 UTC: 1 Claude, 1 Codex"),
        ] {
            send(&mut s, key);
            assert_eq!(ids(&s).len(), runs);
            shows(&s, heading);
        }
        click(&mut s, "seven days");
        assert_eq!(ids(&s).len(), 3);
        // The seventh day counts whole, the one before it does not.
        s.now = "2026-12-22T12:00:00Z".parse().unwrap();
        assert_eq!(ids(&s), ["land-1", "land-2", "land-3"]);
        s.now = "2026-12-23T12:00:00Z".parse().unwrap();
        assert_eq!(ids(&s), ["land-1", "land-2"]);
        // They hide no panel while the window is open.
        if let Some(board) = &s.view.board {
            assert_eq!(board.shown, [true; 5]);
        }
    }
}

#[test]
fn the_runs_left_out_can_be_restored_from_their_list() {
    let mut root = ledger("restore");
    for mut s in looks(&root, (150, 45)) {
        // All that the list had before: also those that lack an agent.
        send(&mut s, b"l0");
        assert_eq!(ids(&s), ["left-1", "left-2", "none-1"]);
        shows(&s, "2 left out in all: 2 Codex");
        shows(
            &s,
            "The last one is no part of them: its record names no agent.",
        );
        send(&mut s, b"\x1b[F\r");
        shows(&s, "record incomplete: no agent named");
        send(&mut s, ESC);
        send(&mut s, b"\x1b[Hf");
        shows(&s, "Run left-1 (1/3)");
        shows(&s, "Count again?");
        send(&mut s, b"\r");
        let wants = s.errands();
        let Some(Errand::Feedback { action, id, .. }) = wants.first() else {
            panic!("nothing was asked for");
        };
        assert_eq!((*action, id.as_str()), ("unstrike", "left-1"));
        // The row leaves with the answer, before a look has read it.
        let undo = json!({"event": "unstrike", "run_id": "left-1", "ts": NOON});
        let strikes = Strikes::from_events(&[&root.lines[..], &[undo]].concat());
        let answer = json!({"restored": ["left-1"]});
        s.saved("left-1", Ok((answer, Arc::new(strikes))));
        assert_eq!(ids(&s), ["left-2", "none-1"]);
        assert_eq!(number(&s, Outcome::LeftOut), 0);
        assert!(s.view.form.is_none() && s.view.window.is_some());
        shows(&s, "Feedback saved for left-1");
    }
    // One that was struck though nobody knows its end is in the list of all.
    root.lines.push(
        json!({"event": "start", "run_id": "open-1", "agent": "Grok",
        "task": "T500", "ts": NOON}),
    );
    root.lines
        .push(json!({"event": "strike", "run_id": "open-1", "reason": "wrong", "ts": NOON}));
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"l");
        assert_eq!((number(&s, Outcome::LeftOut), ids(&s).len()), (1, 1));
        send(&mut s, b"0");
        assert!(ids(&s).contains(&"open-1".to_owned()));
        // The others can be decided from here, too.
        send(&mut s, b"i");
        send(&mut s, DOWN);
        send(&mut s, b"f");
        shows(&s, "Run bad-2 (2/3)");
        shows(&s, "Reason: _");
        send(&mut s, ESC);
        assert!(s.view.window.is_some());
    }
    drop(root.path());
}

#[test]
fn nothing_to_count_says_why() {
    for panels in [false, true] {
        let mut s = empty_snapshot();
        s.size = (120, 40);
        s.view.board = panels.then(|| Board::new(Depth::None));
        s.reconcile();
        shows(&s, "landed not reported  failed not reported");
        for (key, why) in [
            (
                b"n",
                "There is no count yet, because no landing was ever reported here.",
            ),
            (
                b"i",
                "There is no count yet, because the ledger has no run.",
            ),
            (b"t", "No run was lost today, 17 DEC 26 UTC."),
            (b"l", "No run is left out today, 17 DEC 26 UTC."),
        ] {
            send(&mut s, key);
            shows(&s, why);
            // Nothing to open or to decide.
            send(&mut s, b"\rf\x1b[F\x1b[6~");
            assert!(s.view.form.is_none() && s.view.window.as_ref().is_some_and(|w| !w.open));
            shows(&s, why);
        }
        // An unreadable ledger is never an empty one.
        s.unread = Some("the ledger cannot be read: a.jsonl: refused".into());
        for (_, key) in KINDS {
            s.view.window = None;
            send(&mut s, &[key]);
            shows(
                &s,
                "The ledger can't be read, so nobody can say which runs ",
            );
            shows(&s, ": a.jsonl: refused");
            assert!(!has(&s, "No run") && !has(&s, "no count yet"));
        }
        s.unread = None;
        s.view.waiting = true;
        shows(&s, "Reading the ledger...");
    }
}

/// Many runs of one day.
fn many(panels: bool, size: (u16, u16), n: usize) -> Snapshot {
    let mut s = agents_fixture();
    s.size = size;
    s.view.unicode = true;
    s.outcomes = day(s.now, [n, 2, 0, 0]);
    s.view.board = panels.then(|| Board::new(Depth::None));
    s.reconcile();
    s
}

#[test]
fn a_long_list_scrolls_by_every_key_the_wheel_and_the_bar() {
    // Without names a run has one line where it is wide, and two else.
    for (panels, width, page, down) in [
        (false, 90, 12, "landed-0013"),
        (false, 120, 24, "landed-0025"),
        (true, 90, 12, "landed-0013"),
        (true, 120, 24, "landed-0025"),
    ] {
        let mut s = many(panels, (width, 30), 60);
        let on = |s: &Snapshot| s.window_run().unwrap().to_owned();
        send(&mut s, b"n");
        assert_eq!(s.window_page(), page);
        for (keys, id) in [
            (DOWN, "landed-0001"),
            (b"\x1b[6~", down),
            (b"\x1b[5~", "landed-0001"),
            (b"\x1b[A\x1b[A", "landed-0000"),
            (b"\x1b[F", "landed-0059"),
            (DOWN, "landed-0059"),
            (b"\x1b[H", "landed-0000"),
            (b"jJjK", "landed-0002"),
            (b"\x1b[<65;60;15M", "landed-0003"),
            (b"\x1b[<64;60;15M", "landed-0002"),
        ] {
            send(&mut s, keys);
            assert_eq!(on(&s), id, "{keys:?}");
            assert_eq!(screen(&s).iter().filter(|r| r.contains('▸')).count(), 1);
        }
        // A click finds the run of a row in the middle of the list.
        send(&mut s, b"\x1b[F");
        click(&mut s, "50s ago");
        assert_eq!(on(&s), "landed-0050");
        send(&mut s, ESC);
        send(&mut s, b"\x1b[H");
        // The thin box in the frame goes where the mouse takes it.
        let bar = |s: &Snapshot| {
            let rows = screen(s);
            rows.iter().position(|r| r.contains('╥')).unwrap()
        };
        let top = bar(&s);
        let x = at(&s, "╥").0;
        let foot = at(&s, "Esc closes").1 - 1;
        click_at(&mut s, (x, foot));
        assert_eq!(on(&s), "landed-0059");
        assert!(bar(&s) > top + 10, "{}", bar(&s));
        click_at(&mut s, (x, top + 1));
        assert_eq!(on(&s), "landed-0000");
        if panels {
            // With its button down it goes along.
            send(&mut s, format!("\x1b[<32;{x};{foot}M").as_bytes());
            assert_eq!(on(&s), "landed-0059");
        }
        // The list behind it did not move.
        assert_eq!(s.offset, 0);
        send(&mut s, b"n");
        assert!(!has(&s, "Enter details"));
    }
}

#[test]
fn the_details_scroll_to_their_last_line_and_no_further() {
    let mut root = ledger("long");
    let words: Vec<_> = (0..900).map(|i| format!("word{i}")).collect();
    root.end(
        "long",
        "Codex",
        "T9",
        "2026-12-17T11:00:00Z",
        json!({"cause": "failed", "stdout_tail": words.join(" ")}),
    );
    root.outcome("long", "failed", "2026-12-17T11:00:00Z", json!({}));
    for mut s in looks(&root, (100, 30)) {
        send(&mut s, b"i\r");
        let offset = |s: &Snapshot| s.view.window.as_ref().unwrap().offset;
        assert!(!has(&s, "word899"));
        send(&mut s, b"\x1b[F");
        let last = offset(&s);
        assert!((20..200).contains(&last) && has(&s, "word899"), "{last}");
        send(&mut s, b"\x1b[6~j");
        assert_eq!(offset(&s), last);
        send(&mut s, b"k");
        assert_eq!(offset(&s), last - 1);
        send(&mut s, b"\x1b[<64;50;15M");
        assert_eq!(offset(&s), last - 4);
        send(&mut s, b"\x1b[H");
        assert_eq!(offset(&s), 0);
        // The next one begins at its top.
        send(&mut s, b"\x1b[F");
        send(&mut s, ESC);
        send(&mut s, DOWN);
        send(&mut s, b"\r");
        assert_eq!(offset(&s), 0);
    }
}

#[test]
fn without_room_for_the_counts_the_letters_do_the_same() {
    let root = ledger("narrow");
    let [mut s, mut board] = looks(&root, (46, 20));
    assert!(!screen(&s)[0].contains("landed"));
    send(&mut s, b"i");
    assert_eq!(ids(&s).len(), 3);
    shows(&s, "3 failed today");
    // The panels with a warning in the line.
    board.size = (80, 22);
    board.chain = Some("the ledger's chain is broken: a number is missing".into());
    assert!(!screen(&board)[0].contains("failed 3"));
    send(&mut board, b"i");
    shows(&board, "3 failed today");
    send(&mut board, b"i");
    // Both helps list them.
    for mut s in looks(&root, (120, 60)) {
        send(&mut s, b"?");
        for text in [
            "the runs that landed today",
            "the runs that failed today",
            "the runs that were lost today (a day begins at 00:00 UTC)",
            "the runs left out",
        ] {
            shows(&s, text);
        }
    }
}

#[test]
fn it_is_drawn_whole_in_every_size() {
    let root = ledger("sizes");
    for mut s in looks(&root, (100, 30)) {
        for (_, key) in KINDS {
            for keys in [&[key][..], &[key, b'0'], &[key, b'\r']] {
                s.view.window = None;
                send(&mut s, keys);
                for w in 1..=130 {
                    for h in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 15, 22, 40] {
                        s.size = (w, h);
                        let rows = screen(&s);
                        assert_eq!(rows.len(), usize::from(h), "{w} {h}");
                        // The rows of the window end together.
                        let wide = |r: &String| panels::cells_of(r) <= usize::from(w);
                        // The bar below it never leaves out Help and Quit.
                        let own = &rows[..rows.len() - usize::from(h >= 8)];
                        assert!(own.iter().all(wide), "{w} {h}\n{}", rows.join("\n"));
                    }
                }
                s.size = (100, 30);
            }
        }
    }
}

#[test]
fn a_name_gives_way_last_and_the_time_stays_at_the_end() {
    let root = ledger("columns");
    for mut s in looks(&root, (120, 40)) {
        send(&mut s, b"i");
        let row = |s: &Snapshot| {
            let rows = screen(s);
            let row = rows
                .into_iter()
                .find(|r| r.contains("T202  title"))
                .unwrap();
            row.split_once("T202")
                .unwrap()
                .1
                .trim_end_matches([' ', '│'])
                .to_owned()
        };
        let all = row(&s);
        assert!(
            all.contains("title of T202") && all.contains("◎ Codex"),
            "{all}"
        );
        assert!(all.contains("08:00") && all.ends_with("5h ago"), "{all}");
        s.size.0 = 40;
        s.view.board = None;
        let few = row(&s);
        assert!(
            few.contains("title of T202") && few.ends_with("5h ago"),
            "{few}"
        );
        assert!(!few.contains("08:00"), "{few}");
    }
}

#[test]
fn what_matters_most_stays_whole_where_there_is_little_room() {
    let mut root = ledger("room");
    let at = "2026-12-17T08:30:00Z";
    root.end("wide", "Codex", "T123456789", at, json!({}));
    root.outcome("wide", "failed", at, json!({}));
    for mut s in looks(&root, (80, 24)) {
        send(&mut s, b"i");
        shows(&s, "T123456789  title of");
        // The reason is cut for what came of it.
        shows(&s, "landed later as 8096079, by Claude, 2h ago");
        assert!(!has(&s, "stopped after"));
        // The classic one stands right under the first line.
        let top = at_top(&s);
        match s.view.board {
            Some(_) => assert!(top > 1, "{top}"),
            None => assert_eq!(top, 1),
        }
    }
    let heading = ["one two three four five six seven".repeat(9)];
    let fit = |lines| panels::fit_runs(Rect::new(0, 0, 30, 14), &heading, 10, lines);
    assert_eq!((fit(2).heading.len(), fit(2).shown), (4, 3));
    assert_eq!(fit(1).shown, 7);
}

/// What `aeon run` and `aeon event` said, through the log and the tables.
#[test]
fn a_name_and_a_reviewer_told_by_events_stand_in_the_windows_and_the_details() {
    use crate::protocol::{bus::EventLog, dispatch};
    let mut root = Root::new("told");
    root.end(
        "other",
        "Grok",
        "T9",
        "2026-12-17T07:00:00Z",
        json!({"title": ""}),
    );
    let mut req = dispatch::EventRequest {
        kind: "change.merged".into(),
        task: "T8".into(),
        agent: Some("Codex".into()),
        run: Some("told".into()),
        ..Default::default()
    };
    req.title("T8 tide tables").unwrap();
    req.reviewer("Marlin").unwrap();
    req.at("2026-12-17T09:00:00Z").unwrap();
    let sink = || -> Vec<Box<dyn crate::protocol::bus::Sink>> {
        vec![Box::new(EventLog(root.dir.clone()))]
    };
    let clock = Box::new(|| "2026-12-17T11:00:00.000Z".into());
    dispatch::event(&req, sink(), clock).unwrap();
    for mut s in looks(&root, (150, 45)) {
        send(&mut s, b"n");
        shows(&s, "Name");
        shows(&s, "T8    tide tables ");
        // By the time it landed, not by when that was told.
        shows(&s, "10:00  3h ago");
        shows(&s, "reviewed by Marlin");
        send(&mut s, b"\r");
        for text in [
            "T8",
            "tide tables",
            "Commit",
            "not recorded",
            "Review",
            "Marlin",
        ] {
            shows(&s, text);
        }
        shows(&s, "Reported  Thu 17 Dec 11:00 UTC");
        send(&mut s, ESC);
        send(&mut s, ESC);
        if s.view.board.is_some() {
            // The number stands there once.
            let rows = screen(&s);
            let row = rows.iter().find(|r| r.contains("tide tables, Codex"));
            let row = row.unwrap_or_else(|| panic!("{}", rows.join("\n")));
            assert_eq!(row.matches("T8").count(), 1, "{row}");
        }
    }
}

#[test]
fn without_names_their_column_goes_and_its_room_is_used() {
    let mut root = Root::new("nameless");
    let none = json!({"title": ""});
    let more = json!({"commit": "8096079aaaa", "landed_added": 120, "landed_removed": 7});
    for (id, at, more) in [("a", "09", more), ("b", "08", json!({}))] {
        let at = format!("2026-12-17T{at}:00:00Z");
        root.end(id, "Claude", "T1", &at, none.clone());
        root.outcome(id, "landed", &at, more);
    }
    let bad = json!({"title": "", "exit": 3, "cause": "failed", "cause_line": "exit code 3"});
    root.end("c", "Codex", "T1", "2026-12-17T07:00:00Z", bad.clone());
    root.end("d", "Codex", "T2", "2026-12-17T06:00:00Z", bad);
    // Nobody wrote down why.
    let judged = json!({"title": "", "exit": null, "cause": null});
    root.end("e", "Codex", "T3", "2026-12-17T05:00:00Z", judged);
    root.outcome("e", "failed", "2026-12-17T05:00:00Z", json!({}));
    for mut s in looks(&root, (124, 45)) {
        let row = |s: &Snapshot, text: &str| {
            let rows = screen(s);
            let row = rows.iter().position(|r| r.contains(text));
            let row = row.unwrap_or_else(|| panic!("no {text}\n{}", rows.join("\n")));
            (row, rows[row].trim_matches([' ', '│', '▸']).to_owned())
        };
        // A landing has one line then.
        send(&mut s, b"n");
        assert!(!has(&s, " Name "), "{}", screen(&s).join("\n"));
        let (first, text) = row(&s, "8096079");
        assert!(
            text.starts_with("T1    8096079 · +120 -7 lines  "),
            "{text}"
        );
        assert!(text.ends_with("✻ Claude    1m   10:00  3h ago"), "{text}");
        let (second, text) = row(&s, "unrecorded");
        assert_eq!(second, first + 1);
        assert!(text.starts_with("T1    unrecorded  "), "{text}");
        assert!(render(&s).0.contains(";2munrecorded"));
        // A failure keeps its line for the reason and for what came of it.
        send(&mut s, b"i");
        let (first, text) = row(&s, "◎ Codex  ");
        assert!(text.starts_with("T1    ◎ Codex    "), "{text}");
        assert!(text.ends_with("5h ago"), "{text}");
        let (second, text) = row(&s, "landed later");
        assert_eq!(second, first + 1);
        assert!(text.starts_with("exit code 3 · landed later as"), "{text}");
        assert_eq!(row(&s, "unrecorded").1, "unrecorded");
        // Where it is narrow a landing keeps both.
        s.size.0 = 80;
        send(&mut s, b"n");
        let (_, text) = row(&s, "8096079");
        assert_eq!(text, "8096079 · +120 -7 lines");
        assert!(render(&s).0.contains(";2munrecorded"));
        let (_, text) = row(&s, "T1  ");
        assert!(text.starts_with("T1    ✻ Claude  "), "{text}");
        assert!(text.ends_with("1m   10:00  3h ago"), "{text}");
        for w in 1..80 {
            s.size.0 = w;
            let fits = |r: &String| panels::cells_of(r) <= usize::from(w);
            assert!(screen(&s)[..44].iter().all(fits), "{w}");
        }
    }
}

/// By all runs of the list, not by those that are in sight.
#[test]
fn the_columns_stay_while_a_list_scrolls() {
    let mut root = Root::new("one-name");
    for i in 0..60 {
        let (id, title) = (format!("r{i:02}"), if i == 0 { "tide tables" } else { "" });
        let at = format!("2026-12-17T09:{i:02}:00Z");
        root.end(&id, "Codex", "T1", &at, json!({"title": title}));
        root.outcome(&id, "landed", &at, json!({}));
    }
    // It has no number, so its line is long.
    let long = json!({"title": "", "exit": 0});
    root.end(
        "s",
        "Codex",
        "fix the tide tables of the harbour",
        "2026-12-16T09:00:00Z",
        long,
    );
    root.outcome("s", "landed", "2026-12-16T09:00:00Z", json!({}));
    for mut s in looks(&root, (124, 30)) {
        send(&mut s, b"n");
        assert!(has(&s, " Name ") && !has(&s, "tide tables"));
        send(&mut s, b"\x1b[F");
        assert!(has(&s, " Name ") && has(&s, "tide tables"));
        // Without that one there are no names, but there is a long line.
        for r in &mut root.lines {
            r["title"] = "".into();
        }
        root.read(&mut s);
        send(&mut s, b"n");
        send(&mut s, b"n");
        let one = s.window_page();
        send(&mut s, b"7");
        assert!(!has(&s, " Name "));
        assert!(one > s.window_page() + 5, "{one} {}", s.window_page());
    }
}

/// The list of what ended says `failed` of the runs that the count has.
#[test]
fn the_events_and_the_count_mean_the_same_by_failed() {
    let mut root = ledger("one-rule");
    let at = "2026-12-17T03:00:00Z";
    for (id, more, result) in [
        ("error", json!({"exit": 1, "cause": null}), None),
        (
            "idle",
            json!({"cause": "no change", "cause_line": "changed no file"}),
            None,
        ),
        ("halted", json!({"exit": 1, "cause": "stopped"}), None),
        ("rejected", json!({}), Some("rejected")),
        ("held", json!({"exit": 1, "cause": "failed"}), Some("held")),
        // It is left out by itself, and then taken in again.
        ("cut", json!({"exit": 1, "cause": "interrupted"}), None),
        (
            "gone",
            json!({"exit": 1, "cause": null, "finish_reason": "canceled", "ts": null}),
            None,
        ),
    ] {
        root.end(id, "Codex", "T600", at, more);
        if let Some(result) = result {
            root.outcome(id, result, at, json!({}));
        }
    }
    let back = json!({"event": "unstrike", "run_id": "cut", "reason": "right", "ts": at});
    root.lines.push(back);
    // Turned down first, and landed then.
    root.end("turned", "Codex", "T600", at, json!({}));
    root.outcome("turned", "rejected", at, json!({}));
    root.outcome("turned", "landed", "2026-12-17T04:00:00Z", json!({}));
    // Of two ends the tables keep the first.
    root.end("again", "Codex", "T600", at, json!({"cause": null}));
    root.end(
        "again",
        "Codex",
        "T600",
        at,
        json!({"cause": null, "exit": 1}),
    );
    // Only its outcomes are known, and the last one counts.
    root.outcome("twice", "held", at, json!({"agent": "Codex"}));
    root.outcome("twice", "failed", "2026-12-17T04:00:00Z", json!({}));
    let [_, mut s] = looks(&root, (150, 45));
    let word = |s: &Snapshot, id: &str| s.inspected_record("", id).state.unwrap().0;
    let begun = |id: &String| Fact {
        id: id.clone(),
        ..Fact::default()
    };
    let begun = Facts {
        runs: s.strikes.feedback.runs.keys().map(begun).collect(),
        ..Facts::default()
    };
    // The tables can be behind the records.
    let behind = [Arc::new(begun), Arc::default()];
    let mut behind = behind.iter();
    for facts in ["the tables", "tables without an end", "the records alone"] {
        for (id, want) in [
            ("error", "× failed"),
            ("bad-1", "× failed"),
            ("idle", "✓ finished"),
            ("held", "✓ finished"),
            ("halted", "○ ended"),
            ("rejected", "× rejected"),
            ("land-1", "✓ finished"),
            ("left-1", "× struck"),
            ("lost-1", "○ lost"),
            ("cut", "○ ended"),
            ("turned", "✓ finished"),
            ("gone", "○ ended"),
        ] {
            assert_eq!(word(&s, id), want, "{id} by {facts}");
        }
        if facts == "the tables" {
            let count = |said: &str, what: Outcome| {
                let ids = s.strikes.feedback.runs.keys();
                let listed = ids.filter(|id| word(&s, id) == said).count();
                assert_eq!(listed, s.outcomes.split.of(what).unwrap().len(), "{what:?}");
            };
            assert_eq!(word(&s, "twice"), "× failed");
            assert_eq!(word(&s, "again"), "✓ finished");
            count("× failed", Outcome::Failed);
            count("○ lost", Outcome::Lost);
            count("× struck", Outcome::LeftOut);
            shows(&s, "× rejected T600");
            shows(&s, "○ lost     T301");
            // It did nothing, and says so.
            shows(&s, "title of T600, Codex: changed no file");
        }
        if let Some(facts) = behind.next() {
            s.outcomes = Arc::<Outcomes>::default().of(facts, &s.strikes);
        }
    }
}

/// The row of the screen where the frame of the window begins.
fn at_top(s: &Snapshot) -> usize {
    let rows = screen(s);
    rows.iter().position(|r| r.contains("┐failed┌")).unwrap()
}

#[test]
fn a_run_counts_once_and_as_what_was_decided() {
    let mut root = ledger("once-only");
    // It was lost, and then somebody judged it.
    root.outcome("lost-1", "failed", "2026-12-17T05:30:00Z", json!({}));
    root.end(
        "lost-2",
        "Claude",
        "T302",
        "2026-12-17T05:00:00Z",
        json!({"cause": null, "exit": null, "finish_reason": "lost"}),
    );
    for mut s in looks(&root, (150, 45)) {
        let counts = |s: &Snapshot| KINDS.map(|(what, _)| number(s, what));
        assert_eq!(counts(&s), [2, 4, 1, 1]);
        send(&mut s, b"t");
        assert_eq!(ids(&s), ["lost-2"]);
        // One that is struck is left out, and nothing else.
        let strike = json!({"event": "strike", "run_id": "lost-2", "reason": "wrong"});
        s.strikes = Arc::new(Strikes::from_events(&[&root.lines[..], &[strike]].concat()));
        s.outcomes = s.outcomes.judged(&s.strikes);
        assert_eq!(counts(&s), [2, 4, 0, 2]);
        assert!(ids(&s).is_empty());
    }
}

#[test]
fn the_tables_are_read_when_they_changed_or_could_not_be_read() {
    let root = ledger("ends");
    let mut s = empty_snapshot();
    root.read(&mut s);
    let strikes = Some(s.strikes.clone());
    let reads = std::cell::Cell::new(0);
    let tables = |dir: &Path| {
        reads.set(reads.get() + 1);
        own::facts(dir)
    };
    let none = || panic!("the tables are there");
    let path = root.path();
    let dir = Some(path.as_path());
    let mut ends = Ends::default();
    // Not now, though the files are the same as those of the next look.
    let old = ends.read(dir, |_| None, Arc::default, &strikes);
    assert_eq!(*old.facts, Facts::default());
    let first = ends.read(dir, tables, none, &strikes);
    assert!(first.fact("land-1").is_some());
    let again = ends.read(dir, tables, none, &strikes);
    assert!(Arc::ptr_eq(&first, &again) && reads.get() == 1);
    // Without the strikes there is no telling who is left out.
    let unknown = ends.read(dir, tables, none, &None);
    assert_eq!(unknown.split, Split::default());
}

#[test]
fn a_terminal_with_few_signs_has_the_window_too() {
    let root = ledger("ascii");
    let [mut s, _] = looks(&root, (100, 30));
    s.view.unicode = false;
    for keys in [&b"n"[..], b"\r"] {
        send(&mut s, keys);
        let rows = screen(&s);
        assert!(rows.iter().all(|r| r.is_ascii()), "{}", rows.join("\n"));
        assert!(rows.iter().any(|r| r.starts_with('+') && r.ends_with('+')));
    }
}

#[test]
fn both_first_lines_light_the_letter_of_each_count() {
    let root = ledger("lit");
    for (panels, mut s) in looks(&root, (150, 45)).into_iter().enumerate() {
        let first = render(&s).0.lines().next().unwrap().to_owned();
        for (what, _) in KINDS {
            let word = what.word();
            let (before, after) = word.split_once(letter(what)).unwrap();
            // The colour changes before and after the letter alone.
            let lit = first.split('\x1b').any(|part| {
                part.split_once('m')
                    .is_some_and(|(_, t)| t == letter(what).to_string())
            });
            assert!(lit, "{word}: {first:?}");
            let plain = plain_text(&first);
            assert!(plain.contains(&format!("{before}{}{after}", letter(what))));
        }
        // In the frame of the window as well.
        send(&mut s, b"n");
        let frame = render(&s).0;
        let title = frame
            .lines()
            .find(|l| plain_text(l).contains("┐landed┌"))
            .unwrap();
        assert!(title.contains("mn\x1b["), "{panels} {title:?}");
    }
}

#[test]
fn a_frame_reads_no_ledger_and_the_same_records_are_judged_once() {
    let root = ledger("once");
    for mut s in looks(&root, (150, 45)) {
        let before = s.outcomes.clone();
        send(&mut s, b"n0\r");
        std::fs::remove_dir_all(crate::store::ledger_dir(&root.dir)).ok();
        std::fs::remove_file(crate::store::ledger_db(&root.dir)).ok();
        shows(&s, "✓ landed");
        send(&mut s, b"i");
        shows(&s, "3 failed today");
        assert!(Arc::ptr_eq(&before, &s.outcomes));
        let same = s.outcomes.of(&before.facts, &before.strikes);
        assert!(Arc::ptr_eq(&before, &same));
        std::fs::create_dir_all(crate::store::ledger_dir(&root.dir)).unwrap();
    }
}

#[test]
fn no_letter_of_the_panels_or_the_colours_is_one_of_a_count() {
    let all: BTreeSet<_> = KINDS.into_iter().map(|(what, _)| letter(what)).collect();
    assert_eq!(all, ['n', 'i', 't', 'l'].into());
    let panels = panels::Panel::ALL.map(|p| p.title().2);
    // `m` opens the colours, `r` reverses a list.
    for other in panels.into_iter().chain(['m', 'r']) {
        assert!(!all.contains(&other), "{other}");
    }
    let mut s = many(true, (120, 40), 3);
    send(&mut s, b"m");
    shows(&s, "Enter keeps, Esc undoes");
    // From the list of colours the window takes over, and that keeps them.
    send(&mut s, DOWN);
    send(&mut s, b"n");
    shows(&s, "theme dark");
    assert!(has(&s, "3 landed today") && !has(&s, "Enter keeps"));
}

#[test]
fn quit_works_with_the_window_open() {
    let mut s = many(false, (100, 30), 3);
    send(&mut s, b"n");
    for key in [b'q', 3, F10] {
        assert!(s.handle(key, Path::new("")));
    }
}

/// Pictures of the window, as `frames` in the panels' tests writes them.
#[test]
#[ignore = "writes the frames to a folder"]
fn window_frames() {
    let dir = PathBuf::from(std::env::var_os("AEON_FRAMES").unwrap());
    let root = ledger("frames");
    for size in [(80, 24), (120, 30)] {
        for (s, look) in looks(&root, size).iter_mut().zip(["classic", "panels"]) {
            for (keys, name) in [(&b"i"[..], "failed"), (b"n", "landed"), (b"\r", "details")] {
                send(s, keys);
                let to = dir.join(format!("{look}-{name}-{}x{}.txt", size.0, size.1));
                std::fs::write(to, screen(s).join("\n")).unwrap();
            }
        }
    }
}
