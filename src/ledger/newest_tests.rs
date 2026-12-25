// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::ledger::quota::read_at;
use std::fs;

const RESET: &str = "2026-12-26T21:58:26Z";

struct State(crate::scratch::Scratch);
impl State {
    fn new(name: &str) -> Self {
        let dir = crate::scratch::test_dir(&format!("newest-{name}"));
        fs::create_dir_all(crate::store::ledger_dir(&dir)).unwrap();
        Self(dir)
    }
    /// Replace the event file.
    fn events(&self, lines: &[String]) -> &Self {
        let path = crate::store::records_file(&self.0);
        fs::write(path, lines.join("\n") + "\n").unwrap();
        self
    }
    /// Replace the database.
    fn db(&self, rows: &[String]) -> &Self {
        let path = crate::store::ledger_db(&self.0);
        let _ = fs::remove_file(&path);
        let db = Connection::open(path).unwrap();
        db.execute_batch(crate::ledger::db::SCHEMA).unwrap();
        db.execute_batch(&rows.concat()).unwrap();
        self
    }
    /// The balance column, and the last good reading.
    fn balance(&self, agent: &str) -> (Option<f64>, String, Option<String>) {
        let mut rows = crate::store::readings(&self.0, now());
        let row = rows.remove(agent).unwrap_or_default();
        let last = row
            .last_good
            .map(|l| l.split(" at ").next().unwrap().into());
        (row.balance_pct, row.pace.into(), last)
    }
    /// The second line under the balance.
    fn note(&self, agent: &str) -> Option<String> {
        crate::store::readings(&self.0, now())
            .remove(agent)?
            .note(now())
    }
}

fn now() -> Time {
    parse_time("2026-12-22T03:24:00Z").unwrap()
}
fn event(agent: &str, window: &str, at: &str, used: f64, reset: Option<&str>) -> String {
    json!({"event":"probe","agent":agent,"window":window,"ts":at,"observed_at":at,
        "used_pct":used,"resets_at":reset,"source":"session"})
    .to_string()
}
fn failed(agent: &str, window: &str, at: &str) -> String {
    json!({"event":"probe","agent":agent,"window":window,"ts":at,"failed":"refused"}).to_string()
}
fn row(agent: &str, window: &str, at: &str, used: f64, reset: &str) -> String {
    format!("INSERT INTO quota VALUES('{agent}','{window}','{at}',{used},'{reset}','rollout');")
}
fn miss(agent: &str, window: &str, at: &str) -> String {
    format!(
        "INSERT INTO quota_dispatch VALUES('{agent}','{window}','{at}','r','end','s','none','m');"
    )
}
fn codex(at: &str, used: f64) -> String {
    row(
        "Codex",
        "primary",
        at,
        used,
        "2026-12-26T21:58:26.000000000Z",
    )
}
fn unknown(last: &str) -> (Option<f64>, String, Option<String>) {
    (None, "unknown".into(), Some(last.into()))
}

const EARLY: &str = "2026-12-21T07:02:03Z";
const LATE: &str = "2026-12-22T03:00:00.266000000Z";

#[test]
fn the_newest_reading_wins_whichever_store_holds_it() {
    let s = State::new("order");
    let week = |at, used| event("Codex", "weekly", at, used, Some(RESET));
    // The case of 2026-12-22: 24% imported a day ago, 36% from `aeon run`.
    s.events(&[week(EARLY, 24.)]).db(&[codex(LATE, 36.)]);
    assert_eq!(s.balance("Codex"), (Some(64.), "on time".into(), None));
    let q = read_at(&s.0, now());
    assert_eq!(q.len(), 1);
    assert_eq!((&*q[0].window, q[0].used_pct), ("weekly", 36.));
    // The other way round, and each store alone.
    s.events(&[week(LATE, 60.)]).db(&[codex(EARLY, 24.)]);
    assert_eq!(s.balance("Codex"), (Some(40.), "ahead".into(), None));
    s.events(&[]);
    assert_eq!(s.balance("Codex").0, Some(76.));
    fs::remove_dir_all(crate::store::ledger_dir(&s.0)).unwrap();
    assert_eq!(s.balance("Codex").0, Some(76.));
    fs::create_dir(crate::store::ledger_dir(&s.0)).unwrap();
    s.events(&[week(LATE, 60.)]).db(&[]);
    assert_eq!(s.balance("Codex").0, Some(40.));
    // A row that calls a longer window the week is no reading of the week.
    let month = event(
        "Codex",
        "weekly",
        "2026-12-22T03:20:00Z",
        99.,
        Some("2027-01-20T00:00:00Z"),
    );
    s.events(&[week(LATE, 60.), month]);
    assert_eq!(s.balance("Codex").0, Some(40.));
    // Nothing from the future counts.
    s.db(&[codex("2026-12-22T04:00:00Z", 99.)]);
    assert_eq!(s.balance("Codex").0, Some(40.));
}

#[test]
fn a_position_is_weekly_only_when_its_reset_says_so() {
    let s = State::new("windows");
    let windows = || -> Vec<_> {
        let rows = read_at(&s.0, now()).into_iter();
        rows.map(|q| (q.window, q.used_pct)).collect()
    };
    let named = |w: &str, used| (w.to_owned(), used);
    // Two limits: the first resets within five hours, the second is the week.
    s.db(&[
        row("Codex", "primary", LATE, 11., "2026-12-22T08:00:01Z"),
        row("Codex", "secondary", LATE, 36., RESET),
    ]);
    assert_eq!(windows(), [named("primary", 11.), named("weekly", 36.)]);
    // An hour before its end the distance says nothing; the shared reset does.
    let end = "2026-12-22T04:00:00Z";
    s.db(&[row("Codex", "primary", LATE, 90., end)]);
    assert_eq!(windows(), [named("primary", 90.)]);
    s.db(&[
        row("Codex", "primary", EARLY, 80., "2026-12-22T04:00:01Z"),
        row("Codex", "primary", LATE, 90., end),
    ]);
    assert_eq!(windows(), [named("weekly", 90.)]);
    // A weekly reading of the other store says it as well.
    s.events(&[event("Codex", "weekly", EARLY, 80., Some(end))]);
    s.db(&[row("Codex", "primary", LATE, 90., end)]);
    assert_eq!(windows(), [named("weekly", 90.)]);
    // Longer than a week, or without a reset: not known to be weekly.
    s.events(&[event("Codex", "primary", LATE, 5., None)]);
    s.db(&[row("Codex", "secondary", LATE, 7., "2027-01-20T00:00:00Z")]);
    assert_eq!(windows(), [named("primary", 5.), named("secondary", 7.)]);
}

#[test]
fn a_newer_failed_probe_of_either_store_marks_the_balance_and_hides_nothing() {
    let s = State::new("failed");
    let after = "2026-12-22T03:10:00Z";
    let good = event("Codex", "weekly", LATE, 36., Some(RESET));
    let kept = (Some(64.), "on time".into(), None);
    let note = Some("read 23m ago, probe failed".to_owned());
    // Failure in the database, reading in the database.
    s.db(&[codex(LATE, 36.), miss("Codex", "primary", after)]);
    assert_eq!((s.balance("Codex"), s.note("Codex")), (kept, note.clone()));
    let q = &read_at(&s.0, now())[0];
    assert_eq!((q.used_pct, &q.unavailable_since), (36., &None));
    let at = Some("2026-12-22T03:10:00.000000000Z");
    assert_eq!(q.probe_failed_at.as_deref(), at);
    // Failure in the event file, reading in the database.
    s.events(&[failed("Codex", "weekly", after)]);
    s.db(&[codex(LATE, 36.)]);
    assert_eq!((s.balance("Codex").0, s.note("Codex")), (Some(64.), note));
    // Failure in the database, reading in the event file.
    s.events(std::slice::from_ref(&good));
    s.db(&[codex(EARLY, 24.), miss("Codex", "primary", after)]);
    assert_eq!(s.balance("Codex").0, Some(64.));
    assert!(s.note("Codex").unwrap().ends_with("probe failed"));
    // A newer good reading clears an older failure; its age stays.
    // The event is one from Codex's own session file.
    let own = Some("last run 23m ago".to_owned());
    let aged = Some("read 23m ago".to_owned());
    s.db(&[codex(EARLY, 24.), miss("Codex", "primary", EARLY)]);
    assert_eq!((s.balance("Codex").0, s.note("Codex")), (Some(64.), own));
    assert!(read_at(&s.0, now())[0].probe_failed_at.is_none());
    // The second position, which this plan does not have, fails every time.
    s.events(&[]);
    s.db(&[codex(LATE, 36.), miss("Codex", "secondary", after)]);
    assert_eq!(
        (s.balance("Codex").0, s.note("Codex")),
        (Some(64.), aged.clone())
    );
    // Also when the week was in the second position under an earlier plan.
    let old = row("Codex", "secondary", EARLY, 9., RESET);
    s.db(&[old, codex(LATE, 36.), miss("Codex", "secondary", after)]);
    assert_eq!(
        (s.balance("Codex").0, s.note("Codex")),
        (Some(64.), aged.clone())
    );
}

#[test]
fn a_failed_probe_keeps_no_reading_past_its_reset() {
    let s = State::new("failed-ended");
    let end = "2026-12-21T18:00:00Z";
    let good = event("Grok", "weekly", EARLY, 3., Some(end));
    // Failed inside the window, or after its reset: over at the reset.
    for at in ["2026-12-21T09:00:00Z", LATE] {
        s.events(&[good.clone(), failed("Grok", "weekly", at)]);
        assert_eq!(s.balance("Grok"), unknown("3% used, 20h ago"));
        assert_eq!(s.note("Grok"), None);
        let q = &read_at(&s.0, now())[0];
        let since = q.unavailable_since.as_deref();
        assert_eq!(since, Some("2026-12-21T18:00:00.000000000Z"));
        let failed = q.probe_failed_at.as_deref().and_then(parse_time);
        assert_eq!(failed, parse_time(at));
    }
    // No good reading at all.
    s.events(&[failed("Grok", "weekly", LATE)]);
    assert_eq!(s.balance("Grok"), (None, "unknown".into(), None));
    assert_eq!(s.note("Grok"), None);
    let row = crate::store::readings(&s.0, now()).remove("Grok").unwrap();
    assert!(row.unavailable_since.is_some());
    assert!(read_at(&s.0, now()).is_empty());
}

#[test]
fn a_reading_of_an_ended_window_is_only_the_last_good_one() {
    let s = State::new("ended");
    let (at, end) = ("2026-12-20T23:24:00Z", "2026-12-21T18:00:00Z");
    let last = unknown("85% used, 28h ago");
    s.events(&[event("Claude", "weekly", at, 85., Some(end))]);
    assert_eq!(s.balance("Claude"), last);
    let q = read_at(&s.0, now());
    let since = q[0].unavailable_since.as_deref();
    assert_eq!(since, Some("2026-12-21T18:00:00.000000000Z"));
    s.events(&[]).db(&[row("Claude", "weekly", at, 85., end)]);
    assert_eq!(s.balance("Claude"), last);
    // Typed in without a reset: the known window around it counts.
    s.events(&[event("Claude", "weekly", at, 85., None)]);
    s.db(&[row(
        "Claude",
        "weekly",
        EARLY.replace("21T", "19T").as_str(),
        70.,
        end,
    )]);
    assert_eq!(s.balance("Claude"), last);
    // No window known: a week later it is over in any case.
    s.db(&[]);
    assert_eq!(s.balance("Claude").0, Some(15.));
    let old = "2026-12-15T03:24:00Z";
    s.events(&[event("Claude", "weekly", old, 85., None)]);
    assert_eq!(s.balance("Claude"), unknown("85% used, 7d ago"));
    // A new reading after the reset is current again.
    s.db(&[row("Claude", "weekly", LATE, 2., "2026-12-28T18:00:00Z")]);
    assert_eq!(s.balance("Claude").0, Some(98.));
}

#[test]
fn a_bad_row_or_file_hides_no_other_reading() {
    let s = State::new("bad");
    let lines = [
        "{".into(),
        r#"{"event":"probe","agent":"Codex","window":"weekly","used_pct":"x"}"#.into(),
        event("Codex", "weekly", LATE, 400., Some(RESET)),
        event("Codex", "weekly", "yesterday", 1., Some(RESET)),
        event("Grok", "weekly", LATE, 10., Some(RESET)),
    ];
    let bad = [
        "INSERT INTO quota VALUES('Codex','primary','2026-12-22T03:01:00Z','many',NULL,'x');",
        "INSERT INTO quota VALUES('Codex','primary','2026-12-22T03:02:00Z',130,NULL,'x');",
        "INSERT INTO quota VALUES('Codex','primary','2026-12-22T03:03:00Z',5,x'00','x');",
        "INSERT INTO quota VALUES('Codex','primary','zz',5,NULL,'x');",
        "INSERT INTO quota VALUES(x'00','primary','2026-12-22T03:04:00Z',5,NULL,'x');",
        "INSERT INTO quota_dispatch VALUES('Codex','primary','zz','r','end','s','none','m');",
    ];
    let mut rows = vec![codex(LATE, 36.)];
    rows.extend(bad.map(str::to_owned));
    s.events(&lines).db(&rows);
    // A folder where a file should be cannot be read.
    fs::create_dir(crate::store::ledger_dir(&s.0).join("0.jsonl")).unwrap();
    assert_eq!(s.balance("Codex").0, Some(64.));
    assert_eq!(s.balance("Grok").0, Some(90.));
    assert_eq!(read_at(&s.0, now()).len(), 2);
    // What counts money still says that a file is missing.
    assert!(crate::history::storage::read_ledger(&s.0).is_err());
    let db = Connection::open(crate::store::ledger_db(&s.0)).unwrap();
    db.execute_batch("DROP VIEW quota_reading; DROP TABLE quota_dispatch;")
        .unwrap();
    drop(db);
    assert_eq!(s.balance("Codex").0, Some(64.));
    fs::write(crate::store::ledger_db(&s.0), "no database").unwrap();
    assert_eq!(s.balance("Grok").0, Some(90.));
}

#[test]
fn dollars_follow_the_same_rules() {
    let s = State::new("dollars");
    let usd = |agent: &str, at: &str, left: f64, note: &str| {
        json!({"event":"balance","agent":agent,"usd_remaining":left,"note":note,"ts":at})
            .to_string()
    };
    let opening = usd("OpenRouter", "2026-12-20T00:00:00Z", 50., "opening");
    let newest = usd("DeepSeek-OR", "2026-12-22T01:00:00Z", 42.3233, "");
    let older = usd("OpenRouter", EARLY, 45., "");
    s.events(&[opening.clone(), newest.clone(), older.clone()]);
    let router = || {
        crate::store::readings(&s.0, now())
            .remove("OpenRouter")
            .unwrap()
    };
    let row = router();
    assert_eq!(row.balance(), "$42.32");
    assert_eq!(row.read_at, parse_time("2026-12-22T01:00:00Z"));
    let refused = failed("OpenRouter", "weekly", "2026-12-22T02:00:00Z");
    s.events(&[opening.clone(), newest.clone(), older, refused.clone()]);
    let row = router();
    assert_eq!(row.balance(), "$42.32");
    assert!(row.unavailable_since.is_none());
    let note = Some("read 2h ago, probe failed".to_owned());
    assert_eq!(row.note(now()), note);
    let client = crate::store::readings(&s.0, now())
        .remove("DeepSeek-OR")
        .unwrap();
    assert_eq!(
        (client.balance(), client.note(now())),
        (row.balance(), note)
    );
    assert_eq!(client.pace, "behind");
    assert!(client.eta.is_some());
    // Dollars have no reset: weeks later the last balance still stands.
    let later = now() + Duration::weeks(3);
    let old = crate::store::readings(&s.0, later).remove("OpenRouter");
    let old = old.unwrap();
    assert_eq!(old.balance(), "$42.32");
    let note = Some("read 21d ago, probe failed".to_owned());
    assert_eq!(old.note(later), note);
    // A failure alone leaves nothing to show.
    s.events(std::slice::from_ref(&refused));
    let none = router();
    assert_eq!((none.balance(), none.note(now())), ("unknown".into(), None));
    assert!(none.unavailable_since.is_some());
    let again = usd("OpenRouter", "2026-12-22T03:00:00Z", 41., "");
    s.events(&[opening, newest, refused, again]);
    let row = router();
    let note = Some("read 24m ago".to_owned());
    assert_eq!((row.balance(), row.note(now())), ("$41.00".into(), note));
    assert!(row.probe_failed_at.is_none());
}

#[test]
fn every_command_reads_both_stores() {
    let s = State::new("commands");
    // `aeon scan` calls the agy pool Gemini.
    s.events(&[
        event("Codex", "weekly", EARLY, 24., Some(RESET)),
        event(
            "Gemini",
            "weekly",
            LATE,
            5.,
            Some("2026-12-27T16:35:25.000000000Z"),
        ),
    ]);
    s.db(&[
        // The event file's own reading, stored again in finer time.
        row(
            "Codex",
            "primary",
            "2026-12-21T07:02:03.400000000Z",
            24.,
            RESET,
        ),
        codex(LATE, 36.),
        row("Gemini-AG", "weekly", EARLY, 4., "2026-12-27T16:35:25Z"),
    ]);
    assert_eq!(s.balance("Gemini-AG").0, Some(95.));
    // `aeon history` and `aeon export`: one series, no reading twice.
    let (ledger, _) = crate::history::storage::read_ledger(&s.0).unwrap();
    let series: Vec<_> = ledger
        .probes
        .iter()
        .map(|(p, r)| (p.agent.as_str(), p.window.as_str(), r.len()))
        .collect();
    assert_eq!(series[0], ("Codex", "weekly", 2));
    assert!(series[1..].iter().all(|p| p.0 == "Gemini-AG"));
    // The usage summary of the Gemini sessions.
    use crate::sessions::{GeminiAg, SessionAdapter};
    let report = GeminiAg.scan(&s.0, None).unwrap();
    assert_eq!(report.probes["Gemini-AG"].len(), 2);
    // Reports and the tuning schedule.
    let records = crate::report::hourly::read_records(&s.0).unwrap().unwrap();
    assert_eq!(
        crate::prompt::tune::quota_used(&records, "Codex", now()),
        Some(36.)
    );
    let (series, _) = crate::report::pace::current_week(&records, now());
    assert_eq!(series["Codex"].last().unwrap().1, 36.);
    // MCP and `aeon quota --json` share `read`; the id names the stored row.
    let id = |agent: &str| {
        newest(&ledger, now())[&(agent.into(), "weekly".into())]
            .good
            .as_ref()
            .and_then(|g| g.id.clone())
    };
    assert_eq!(id("Codex"), Some(format!("Codex:primary:{LATE}")));
    assert_eq!(id("Gemini-AG"), None);
    // A state dir that holds only the database.
    fs::remove_dir_all(crate::store::ledger_dir(&s.0)).unwrap();
    assert!(crate::report::hourly::read_records(&s.0).unwrap().is_some());
    fs::remove_file(crate::store::ledger_db(&s.0)).unwrap();
    assert!(crate::report::hourly::read_records(&s.0).unwrap().is_none());
}
