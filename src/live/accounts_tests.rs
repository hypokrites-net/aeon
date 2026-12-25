// SPDX-License-Identifier: BSD-3-Clause
//! The countdowns with an invented clock: nothing is read and nobody waits.
use super::super::{
    keys, render,
    tests::{agents_fixture, job, shown},
};
use super::*;
use std::path::Path;

const CODEX: &str = "Codex (OpenAI)";
const GROK: &str = "Grok (xAI)";
const GOOGLE: &str = "Gemini-AG (Google)";
const CLAUDE: &str = "Claude (Anthropic)";
const S: Duration = Duration::from_secs(1);

/// The view with its accounts on, and the time it began.
fn some() -> (Snapshot, Instant) {
    let start = Instant::now();
    let mut s = agents_fixture();
    s.size = (120, 40);
    s.view.accounts = Accounts::new(start, BTreeMap::new());
    s.reconcile();
    (s, start)
}

/// Whom the errands ask.
fn asked(errands: Vec<Errand>) -> Vec<&'static str> {
    let of = |e: Errand| match e {
        Errand::Ask(provider, ..) => provider,
        _ => panic!("no question"),
    };
    errands.into_iter().map(of).collect()
}

fn due(s: &mut Snapshot, at: Instant) -> Vec<&'static str> {
    s.view.accounts.tick(at);
    asked(s.view.accounts.due(at, Path::new("state")))
}

fn answer(s: &mut Snapshot, provider: &str, answer: Answer, at: Instant) {
    s.view.accounts.answered(provider, &answer, at);
}

fn read() -> Answer {
    Answer::Read(Vec::new())
}

fn key(s: &mut Snapshot, key: u8) -> String {
    assert!(!s.handle(key, Path::new("tests/fixtures/top")));
    s.view.said.clone().unwrap_or_default()
}

#[test]
fn every_provider_counts_down_to_its_own_next_reading() {
    let (mut s, t) = some();
    assert_eq!(cell(&s, GROK), "reading", "about to");
    assert_eq!(due(&mut s, t), [CODEX, GROK, GOOGLE]);
    assert_eq!(cell(&s, GROK), "reading");
    // One that hangs is not asked again and holds up nobody.
    answer(&mut s, CODEX, read(), t + S);
    answer(&mut s, GOOGLE, Answer::Failed, t + 11 * S);
    s.view.accounts.tick(t + 11 * S);
    let cells = |s: &Snapshot| [CODEX, GROK, GOOGLE].map(|p| cell(s, p));
    assert_eq!(cells(&s), ["29:50", "reading", "failed 30:00"]);
    assert!(!s.view.accounts.tick(t + 11 * S), "nothing moved");
    assert!(s.view.accounts.tick(t + 12 * S), "a second less");
    assert_eq!(cells(&s), ["29:49", "reading", "failed 29:59"]);
    // The last second shows as such; then it is read, with no word of 0:00.
    let end = t + S + 1800 * S;
    assert!(due(&mut s, end - S / 2).is_empty());
    assert_eq!(cell(&s, CODEX), "0:01");
    assert_eq!(due(&mut s, end), [CODEX]);
    assert_eq!(cell(&s, CODEX), "reading");
    // The countdown starts with the answer, however late that is.
    answer(&mut s, CODEX, read(), end + 60 * S);
    assert_eq!(due(&mut s, end + 60 * S), [GOOGLE], "the next try");
    assert_eq!(cell(&s, CODEX), "30:00");
    answer(&mut s, GOOGLE, read(), end + 60 * S);
    assert_eq!(cell(&s, GOOGLE), "30:00", "no longer failed");
}

#[test]
fn who_cannot_be_asked_promises_nothing() {
    let (mut s, t) = some();
    assert_eq!(cell(&s, CLAUDE), "by hand");
    assert_eq!(cell(&s, jobs::ROUTER), "by hand");
    assert_eq!(cell(&s, jobs::OTHER), "-");
    let mut usage = crate::agents::usage::Usage::default();
    usage.balance_pct = Some(60.);
    usage.read_at = Some(s.now - chrono::Duration::minutes(125));
    s.readings.insert("Claude".into(), usage);
    assert_eq!(cell(&s, CLAUDE), "by hand 2h");
    let frame = shown(&s).join("\n");
    assert!(frame.contains("by hand 2h") && !frame.contains("read 2h ago"));
    // Not installed: looked for again, and until then not promised.
    due(&mut s, t);
    answer(&mut s, GROK, Answer::Absent, t);
    assert_eq!(cell(&s, GROK), "by hand");
    answer(&mut s, CODEX, read(), t + S);
    answer(&mut s, GOOGLE, read(), t + S);
    assert_eq!(due(&mut s, t + 1800 * S), [GROK]);
    // Its time can't be set, and the keys say why.
    answer(&mut s, GROK, Answer::Absent, t + 1800 * S);
    for provider in [CLAUDE, jobs::ROUTER, GROK] {
        s.view.selected = Some(jobs::Pick::Provider(provider.into()));
        assert!(key(&mut s, b'<').contains("by hand"));
    }
    assert!(s.view.accounts.minutes.is_empty());
}

#[test]
fn figures_that_come_by_themselves_are_not_by_hand_and_show_their_age() {
    let (mut s, _) = some();
    let mut usage = crate::agents::usage::Usage::default();
    usage.balance_pct = Some(60.);
    usage.automatic = true;
    let mut old = |s: &mut Snapshot, minutes| {
        usage.read_at = Some(s.now - chrono::Duration::minutes(minutes));
        s.readings.insert("Claude".into(), usage.clone());
        cell(s, CLAUDE)
    };
    assert_eq!(old(&mut s, 0), "sent 0s");
    assert_eq!(old(&mut s, 125), "sent 2h");
    let frame = shown(&s).join("\n");
    // Once, and for whom it is.
    assert!(frame.contains("sent 2h") && !frame.contains("read 2h ago"));
    assert_eq!(frame.matches("by hand").count(), 1, "{frame}");
    s.view.selected = Some(jobs::Pick::Provider(CLAUDE.into()));
    assert!(key(&mut s, b'<').contains("come by themselves"));
    // The week is over and nothing came since.
    usage.read_at = None;
    usage.unavailable_since = Some("2026-12-17T00:00:00Z".into());
    usage.last_good = Some("40% used, 3h ago at 2026-12-16T21:00:00Z".into());
    s.readings.insert("Claude".into(), usage);
    assert_eq!(cell(&s, CLAUDE), "sent");
    assert!(shown(&s).join("\n").contains("last good: 40% used, 3h ago"));
}

#[test]
fn the_keys_change_the_minutes_of_the_provider_under_the_cursor() {
    let (mut s, t) = some();
    due(&mut s, t);
    for provider in [CODEX, GROK, GOOGLE] {
        answer(&mut s, provider, read(), t);
    }
    // From any row of the provider.
    s.view.selected = Some(job(CODEX, "301"));
    assert_eq!(
        key(&mut s, b'>'),
        "Codex (OpenAI): account read every 31 minutes"
    );
    assert_eq!(
        (cell(&s, CODEX), cell(&s, GROK)),
        ("31:00".into(), "30:00".into())
    );
    key(&mut s, b'.');
    assert_eq!(cell(&s, CODEX), "32:00");
    key(&mut s, b',');
    key(&mut s, b'<');
    assert_eq!(cell(&s, CODEX), "30:00");
    for _ in 0..99 {
        key(&mut s, b'>');
    }
    assert_eq!(cell(&s, CODEX), "90:00");
    s.view.accounts.tick(t + S);
    assert_eq!(cell(&s, CODEX), "89:59");
    // Shorter than what has passed: now.
    assert!(due(&mut s, t + 90 * S).is_empty());
    let mut said = String::new();
    for _ in 0..99 {
        said = key(&mut s, b'<');
    }
    assert_eq!(said, "Codex (OpenAI): account read every minute");
    assert_eq!(due(&mut s, t + 90 * S), [CODEX]);
    assert_eq!(
        s.view.choices().minutes,
        BTreeMap::from([(CODEX.into(), 1)])
    );
    // While a search is typed they are letters.
    key(&mut s, b'/');
    for letter in *b"<>,." {
        key(&mut s, letter);
    }
    assert_eq!(s.view.filter, "<>,.");
    assert_eq!(s.view.accounts.minutes[CODEX], 1);
    // What was chosen before holds from the start.
    let mut kept = Accounts::new(t, BTreeMap::from([(GROK.into(), 2)]));
    kept.due(t, Path::new("state"));
    kept.answered(GROK, &read(), t);
    assert_eq!(kept.cell(GROK).unwrap(), "2:00");
}

#[test]
fn reload_reads_all_at_once_but_no_tool_twice_in_15_seconds() {
    let reload = keys::code(keys::Act::Reload).unwrap();
    let (mut s, t) = some();
    due(&mut s, t);
    answer(&mut s, CODEX, read(), t + S);
    answer(&mut s, GROK, Answer::Failed, t + S);
    // Google's still hangs: it is not asked a second time.
    s.view.accounts.tick(t + 14 * S);
    let said = key(&mut s, reload);
    assert_eq!(said, "Asked less than 15 s ago, not again: Grok (xAI)");
    assert_eq!(due(&mut s, t + 14 * S), [CODEX]);
    assert_eq!(cell(&s, GROK), "failed 29:47");
    answer(&mut s, CODEX, read(), t + 14 * S);
    answer(&mut s, GOOGLE, read(), t + 14 * S);
    s.view.accounts.tick(t + 15 * S);
    let said = key(&mut s, reload);
    assert_eq!(said, "Reading the account figures of all providers");
    assert_eq!(cell(&s, GROK), "reading");
    assert_eq!(due(&mut s, t + 15 * S), [CODEX, GROK, GOOGLE]);
    // Every countdown starts again.
    for provider in [CODEX, GROK, GOOGLE] {
        answer(&mut s, provider, read(), t + 20 * S);
        s.view.accounts.tick(t + 20 * S);
        assert_eq!(cell(&s, provider), "30:00");
    }
}

#[test]
fn balance_and_pace_stay_where_they_are_and_the_column_has_room_or_none() {
    let line = |s: &Snapshot, name: &str| {
        let mut lines = shown(s).into_iter();
        lines.find(|l| l.contains(name)).unwrap()
    };
    for (width, column, load, procs) in [
        (120, true, true, true),
        (94, true, true, true),
        (93, true, true, false),
        (80, true, false, false),
        (79, false, false, false),
        (60, false, false, false),
        (40, false, false, false),
    ] {
        let (mut s, t) = some();
        s.size = (width, 60);
        s.view.accounts.minutes.insert(GOOGLE.into(), 90);
        due(&mut s, t);
        answer(&mut s, GOOGLE, Answer::Failed, t);
        s.view.accounts.tick(t + S);
        let frame = render(&s).0;
        let head = line(&s, "AGENT PROVIDER");
        let has = |word: &str| head.contains(word);
        assert_eq!(
            [has("REFRESH"), has("LOAD"), has("PROCS")],
            [column, load, procs],
            "{width}: {frame}"
        );
        for name in [CLAUDE, CODEX, GOOGLE] {
            let row = line(&s, name);
            if width >= 60 {
                assert!(row.contains("unknown  unknown") || row.contains("unknown unknown"));
            }
        }
        let own = line(&s, GOOGLE);
        assert_eq!(own.contains("failed 89:59"), column, "{width}: {frame}");
        if column {
            let end = head.find("REFRESH").unwrap() + "REFRESH".len();
            assert_eq!(own.find("failed 89:59").unwrap() + WIDTH, end);
            let end = head.find("PACE").unwrap() + "PACE".len();
            assert_eq!(own.rfind("unknown").unwrap() + "unknown".len(), end);
        } else if width >= 60 {
            assert!(frame.contains("refresh failed 89:59"), "{width}: {frame}");
        }
        let mut lines = shown(&s);
        lines.pop();
        assert!(
            lines.iter().all(|l| l.chars().count() < width.into()),
            "{frame}"
        );
    }
    // Off, nothing speaks of it: a print has no next reading.
    let mut s = agents_fixture();
    s.size = (120, 40);
    s.reconcile();
    let frame = render(&s).0;
    assert!(!frame.contains("REFRESH") && !frame.contains("by hand") && !frame.contains("F5"));
    let mut off = Accounts::default();
    assert!(off.due(Instant::now(), Path::new("state")).is_empty());
    assert!(off.reload().is_none() && off.step(CODEX, true).is_none());
}

#[test]
fn the_bar_and_the_help_name_the_keys() {
    let (mut s, _) = some();
    for (width, all) in [
        (
            120,
            "F1 Help F2 Search F3 Actions F4 View F5 Reload F9 Pause F12 Admin +/- 2000ms Enter Details F10 Quit",
        ),
        (
            80,
            "F1 Help F2 Find F3 Act F4 View F9 Pause +/- 2000ms Enter Info F10 Quit",
        ),
    ] {
        s.size = (width, 40);
        let bar = shown(&s).pop().unwrap();
        let bar = bar.replace(['[', ']'], " ");
        let words: Vec<_> = bar.split_whitespace().collect();
        assert_eq!(words.join(" "), all);
    }
    key(&mut s, b'?');
    s.view.help = Some(20);
    let help = shown(&s).join("\n");
    for text in ["> .", "< ,", "the provider's account", "the screen"] {
        assert!(help.contains(text), "{text}: {help}");
    }
}
