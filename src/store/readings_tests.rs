// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use std::fs;

const RESET: &str = "2026-12-30T09:00:00Z";

struct Desk(crate::scratch::Scratch);

impl Desk {
    fn new(name: &str) -> Self {
        Self(crate::scratch::test_dir(&format!("last-read-{name}")))
    }

    /// Record a reading of the week of Codex; what the command prints.
    fn read(&self, hhmm: &str, used: f64) -> Value {
        self.with(hhmm, json!({"used_pct": used, "resets_at": RESET}))
    }

    fn with(&self, hhmm: &str, more: Value) -> Value {
        let mut event = json!({"event": "probe", "ts": format!("2026-12-24T{hhmm}:00Z"),
            "agent": "Codex", "window": "weekly", "source": "app-server"});
        for (key, value) in more.as_object().unwrap() {
            event[key] = value.clone();
        }
        let event = event.as_object().unwrap().clone();
        let line = crate::store::record::append(&self.0, event).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn records(&self) -> Vec<Value> {
        let text = fs::read_to_string(super::super::records_file(&self.0)).unwrap();
        let lines = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        lines.filter(|r| r["event"] == "probe").collect()
    }

    /// The balance and the time of the reading, as the screen has them.
    fn shown(&self) -> (String, String) {
        let now = "2026-12-24T23:00:00Z".parse().unwrap();
        let rows = super::super::readings(&self.0, now);
        let row = &rows["Codex"];
        let read = crate::clock::seconds(row.read_at.unwrap());
        (row.balance(), read[11..16].into())
    }
}

#[test]
fn a_reading_that_repeats_the_last_one_is_no_record_and_its_time_is_known() {
    let desk = Desk::new("repeat");
    assert!(desk.read("10:00", 30.).get("recorded").is_none());
    assert_eq!(desk.shown(), ("70%".into(), "10:00".into()));
    for hhmm in ["10:10", "10:20"] {
        assert_eq!(desk.read(hhmm, 30.)["recorded"], false);
        assert_eq!(desk.shown(), ("70%".into(), hhmm.into()));
    }
    // A provider rounds the same reset differently by a second.
    let later = json!({"used_pct": 30, "resets_at": "2026-12-30T09:00:01Z"});
    assert_eq!(desk.with("10:30", later)["recorded"], false);
    // It is compared with the record, not with the last rounding.
    assert_eq!(again(&desk.0)[0]["resets_at"], RESET);
    assert_eq!(desk.records().len(), 1);

    // Another figure is one, and says how long the last one stood.
    desk.read("10:40", 31.);
    let records = desk.records();
    assert_eq!(records.len(), 2);
    let held = &records[1][HELD];
    assert_eq!(
        (&held["used_pct"], &held["until"]),
        (&json!(30.0), &json!("2026-12-24T10:30:00Z"))
    );
    assert_eq!(desk.shown(), ("69%".into(), "10:40".into()));
    // So does another reset with the same figure.
    let next = json!({"used_pct": 31, "resets_at": "2027-01-06T09:00:00Z"});
    desk.with("10:50", next);
    assert_eq!(desk.records().len(), 3);
    // It was not read again before: there is nothing to say of it.
    assert!(desk.records()[2].get(HELD).is_none());
}

/// The screen keeps what it read until a file of it changes.
#[test]
fn the_screen_sees_that_a_figure_was_read_again() {
    let desk = Desk::new("screen");
    let mut screen = super::super::Readings::default();
    let mut read = || {
        let now = "2026-12-24T23:00:00Z".parse().unwrap();
        let rows = screen.at(&desk.0, now, &[]);
        crate::clock::seconds(rows["Codex"].read_at.unwrap())[11..16].to_owned()
    };
    for hhmm in ["10:00", "10:10", "10:20"] {
        desk.read(hhmm, 30.);
        assert_eq!(read(), hhmm);
    }
}

/// The ledger alone tells the time a figure stood until, without the note.
#[test]
fn the_records_alone_say_until_when_a_figure_was_read() {
    let desk = Desk::new("held");
    for (hhmm, used) in [("10:00", 30.), ("11:00", 30.), ("12:00", 34.)] {
        desk.read(hhmm, used);
    }
    fs::remove_file(file(&desk.0)).unwrap();
    let records = crate::report::records::read_records(&desk.0)
        .unwrap()
        .unwrap();
    let mut read: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "probe")
        .map(|r| {
            (
                r["ts"].as_str().unwrap()[11..16].to_owned(),
                r["used_pct"].as_f64(),
            )
        })
        .collect();
    read.sort_by(|a, b| a.0.cmp(&b.0));
    let want = [("10:00", 30.), ("11:00", 30.), ("12:00", 34.)];
    assert_eq!(read, want.map(|(at, used)| (at.to_owned(), Some(used))));
}

/// `aeon quota` and records.db take it from here as well.
#[test]
fn the_reading_of_an_agent_has_the_time_it_was_read_last() {
    let desk = Desk::new("quota");
    for hhmm in ["10:00", "10:10"] {
        let more =
            json!({"agent": "Claude", "source": "record", "used_pct": 30, "resets_at": RESET});
        desk.with(hhmm, more);
    }
    let read = crate::agents::get("Claude")
        .unwrap()
        .quota(&desk.0)
        .unwrap();
    let times: Vec<_> = read.iter().map(|q| &q.observed_at[11..16]).collect();
    assert_eq!(times.last(), Some(&"10:10"), "{times:?}");
}

/// So that a share read again is not counted to an account nobody named.
#[test]
fn a_figure_that_was_read_again_is_of_the_account_of_its_record() {
    let desk = Desk::new("account");
    let of = |hhmm: &str, used: f64, account: &str| {
        let marks = json!({"used_pct": used, "resets_at": RESET, OS: "a-0a1b2c", ACCOUNT: account});
        desk.with(hhmm, marks);
    };
    for (hhmm, used, account) in [
        ("10:00", 30., "plus"),
        ("10:10", 30., "plus"),
        ("10:20", 4., "team"),
        ("10:30", 4., "team"),
        // One that came late.
        ("09:00", 2., "former"),
    ] {
        of(hhmm, used, account);
    }
    assert_eq!(desk.records().len(), 3);
    let read = between(&desk.0, &desk.records());
    let read: Vec<_> = read
        .iter()
        .map(|r| (r["used_pct"].as_f64(), r[ACCOUNT].as_str(), r[OS].as_str()))
        .collect();
    let me = Some("a-0a1b2c");
    assert_eq!(
        read,
        [(Some(30.), Some("plus"), me), (Some(4.), Some("team"), me)]
    );
}

/// The time of a reading that is no record comes from the note only while
/// its figure is in the records.
#[test]
fn a_note_without_its_record_says_nothing() {
    let desk = Desk::new("alone");
    desk.read("10:00", 30.);
    desk.read("10:10", 30.);
    assert_eq!(again(&desk.0).len(), 1);
    assert_eq!(between(&desk.0, &desk.records()).len(), 1);
    assert_eq!(between(&desk.0, &[]).len(), 0);
}

#[test]
fn what_is_news_is_recorded_all_the_same() {
    let desk = Desk::new("news");
    desk.read("10:00", 30.);
    // Nobody answered since: that it answers again is news.
    desk.with("10:10", json!({"failed": "no answer"}));
    assert!(desk.read("10:20", 30.).get("recorded").is_none());
    assert_eq!(desk.read("10:30", 30.)["recorded"], false);
    // One from before that comes late, and one that belongs to a run.
    assert!(desk.read("09:00", 30.).get("recorded").is_none());
    let of_a_run = json!({"used_pct": 30, "resets_at": RESET, "run_id": "r1"});
    assert!(desk.with("10:40", of_a_run).get("recorded").is_none());
    assert_eq!(desk.records().len(), 5);
    // The late one moved nothing.
    assert_eq!(desk.shown().1, "10:40");
    // A clock that was ahead once does not stop the saving for good.
    desk.with(
        "10:42",
        json!({"used_pct": 30, "resets_at": RESET, "ts": "2999-01-01T00:00:00Z"}),
    );
    assert_eq!(desk.read("10:43", 31.).get("recorded"), None);
    assert_eq!(desk.read("10:44", 31.)["recorded"], false);
    // Another window is another figure.
    let short = json!({"used_pct": 30, "resets_at": RESET, "window": "5h"});
    assert!(desk.with("10:50", short).get("recorded").is_none());
    // Without its records there is nothing that it repeats.
    fs::remove_file(super::super::records_file(&desk.0)).unwrap();
    assert!(desk.read("10:55", 31.).get("recorded").is_none());
}
