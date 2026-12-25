// SPDX-License-Identifier: BSD-3-Clause
//! Invented input, invented clock, folders of their own.
use super::*;
use std::fs;

const WEEK_ENDS: &str = "2026-12-28T18:00:00Z";
const HOURS_END: &str = "2026-12-23T14:00:00Z";

fn at(s: &str) -> Time {
    s.parse().unwrap()
}

/// What Claude Code sends when its last answer came at `answer`.
fn input(week: f64, hours: f64, answer: Option<&str>) -> String {
    let limit = |used: f64, reset: &str| json!({"used_percentage": used, "resets_at": at(reset).timestamp()});
    let mut v = json!({"session_id": "s", "model": {"display_name": "M"}, "rate_limits": {
        "seven_day": limit(week, WEEK_ENDS), "five_hour": limit(hours, HOURS_END),
        "spend_limit": limit(12., WEEK_ENDS)}});
    if let Some(answer) = answer {
        v["prompt_cache"] = json!({"ttl": "1h", "expires_at": at(answer).timestamp() + 3600});
    }
    v.to_string()
}

/// The stored readings: window, share, time.
fn stored(root: &Path) -> Vec<(String, f64, String)> {
    let text = fs::read_to_string(crate::store::records_file(root)).unwrap_or_default();
    let rows = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap());
    let word = |v: &Value| v.as_str().unwrap().to_owned();
    rows.filter(|v| v["event"] == "probe")
        .map(|v| {
            assert_eq!(
                (word(&v["agent"]), word(&v["source"])),
                ("Claude".into(), SOURCE.into())
            );
            assert_eq!(v["ts"], v["observed_at"]);
            (
                word(&v["window"]),
                v["used_pct"].as_f64().unwrap(),
                word(&v["observed_at"]),
            )
        })
        .collect()
}

fn weeks(root: &Path) -> Vec<(f64, String)> {
    let week = |(w, used, at): (String, f64, String)| (w == "weekly").then_some((used, at));
    stored(root).into_iter().filter_map(week).collect()
}

#[test]
fn both_windows_are_stored_and_one_short_line_comes_back() {
    let d = crate::scratch::test_dir("statusline-both");
    let line = take(
        &d,
        &input(41.2, 23.5, Some("2026-12-23T12:00:00Z")),
        at("2026-12-23T12:00:01Z"),
    );
    assert_eq!(line, "Claude week 41.2%, 5h 23.5%");
    let time = "2026-12-23T12:00:00Z".to_owned();
    assert_eq!(
        stored(&d),
        [
            ("weekly".into(), 41.2, time.clone()),
            ("5h".into(), 23.5, time)
        ]
    );
    // `aeon quota` and the view find it, and no database had to be built.
    assert!(!crate::store::ledger_db(&d).exists());
    let rows = crate::store::readings(&d, at("2026-12-23T12:30:00Z"));
    let quota = crate::agents::get("Claude").unwrap().quota(&d).unwrap();
    assert_eq!(quota.len(), 2);
    let row = &rows["Claude"];
    assert_eq!((row.balance(), row.automatic), ("58.8%".into(), true));
    assert_eq!(
        row.note(at("2026-12-23T12:30:00Z")).as_deref(),
        Some("read 30m ago")
    );
}

#[test]
fn a_number_that_repeats_moves_its_time_once_a_minute_and_a_new_one_is_stored_at_once() {
    let d = crate::scratch::test_dir("statusline-same");
    let send = |week, answer: &str| {
        let line = take(&d, &input(week, 5., Some(answer)), at(answer));
        assert!(line.starts_with(&format!("Claude week {week}%")), "{line}");
        weeks(&d).len()
    };
    assert_eq!(send(41., "2026-12-23T12:00:00Z"), 1);
    assert_eq!(send(41., "2026-12-23T12:00:59Z"), 1);
    assert_eq!(send(42., "2026-12-23T12:00:59Z"), 2);
    assert_eq!(send(42., "2026-12-23T12:01:58Z"), 2);
    let read = || {
        let rows = crate::store::readings(&d, at("2026-12-23T12:30:00Z"));
        crate::clock::seconds(rows["Claude"].read_at.unwrap())
    };
    assert_eq!(read(), "2026-12-23T12:00:59Z");
    assert_eq!(send(42., "2026-12-23T12:01:59Z"), 2);
    assert_eq!(read(), "2026-12-23T12:01:59Z");
}

#[test]
fn an_old_answer_is_never_stored_as_a_new_one() {
    let d = crate::scratch::test_dir("statusline-idle");
    let send = |week, answer, now| take(&d, &input(week, 5., answer), at(now));
    let first = Some("2026-12-23T12:00:00Z");
    send(41., first, "2026-12-23T12:20:00Z");
    let kept = [(41., "2026-12-23T12:00:00Z".to_owned())];
    assert_eq!(weeks(&d), kept, "with the time of the answer");
    // The same session again, idle, and another that has been idle for longer.
    send(41., first, "2026-12-23T13:00:00Z");
    send(30., Some("2026-12-23T11:00:00Z"), "2026-12-23T13:01:00Z");
    assert_eq!(weeks(&d), kept);
    // Without the time of the answer only a higher number is surely new.
    send(41., None, "2026-12-23T13:02:00Z");
    send(30., None, "2026-12-23T13:02:00Z");
    assert_eq!(weeks(&d), kept);
    send(43., None, "2026-12-23T13:03:00Z");
    assert_eq!(weeks(&d)[1..], [(43., "2026-12-23T13:03:00Z".to_owned())]);
    // Or one of the next week, however low.
    let next = input(1., 5., None).replace(
        &at(WEEK_ENDS).timestamp().to_string(),
        &at("2027-01-04T18:00:00Z").timestamp().to_string(),
    );
    take(&d, &next, at("2026-12-28T18:05:00Z"));
    assert_eq!(weeks(&d)[2..], [(1., "2026-12-28T18:05:00Z".to_owned())]);
    // An answer from after now is one of now.
    send(44., Some("2026-12-28T17:30:00Z"), "2026-12-28T17:00:00Z");
    assert_eq!(weeks(&d).len(), 3, "older than the last one");
}

#[test]
fn an_answer_that_seems_to_come_later_counts_as_now() {
    let d = crate::scratch::test_dir("statusline-ahead");
    let text = input(41., 5., Some("2026-12-23T12:00:07Z"));
    take(&d, &text, at("2026-12-23T12:00:00Z"));
    assert_eq!(weeks(&d), [(41., "2026-12-23T12:00:00Z".to_owned())]);
    // The short lifetime is known as well.
    let text = input(42., 5., Some("2026-12-23T12:05:00Z"));
    let end = at("2026-12-23T12:05:00Z").timestamp();
    let text = text.replace("1h", "5m");
    let text = text.replace(&(end + 3600).to_string(), &(end + 300).to_string());
    take(&d, &text, at("2026-12-23T12:30:00Z"));
    assert_eq!(weeks(&d)[1..], [(42., "2026-12-23T12:05:00Z".to_owned())]);
}

#[test]
fn what_has_no_usable_limits_is_ignored() {
    let d = crate::scratch::test_dir("statusline-none");
    let now = "2026-12-23T12:00:00Z";
    let limit = |used: Value, reset: Value| {
        json!({"rate_limits": {"seven_day": {"used_percentage": used, "resets_at": reset}}})
            .to_string()
    };
    let ends = json!(at(WEEK_ENDS).timestamp());
    for text in [
        String::new(),
        "no JSON".into(),
        "[]".into(),
        r#"{"session_id":"s"}"#.into(),
        r#"{"rate_limits":null}"#.into(),
        r#"{"rate_limits":{}}"#.into(),
        limit(Value::Null, ends.clone()),
        limit(json!(-1), ends.clone()),
        limit(json!(101), ends.clone()),
        limit(json!(41), Value::Null),
        limit(json!(41), json!(i64::MAX)),
        // Over already, or further away than the window is long.
        limit(json!(41), json!(at(now).timestamp())),
        limit(json!(41), json!(at("2027-01-04T18:00:00Z").timestamp())),
    ] {
        assert_eq!(take(&d, &text, at(now)), "", "{text}");
    }
    assert!(
        fs::read_dir(&*d).unwrap().next().is_none(),
        "nothing written"
    );
    // One window alone is enough.
    assert_eq!(
        take(&d, &limit(json!(41), ends), at(now)),
        "Claude week 41%"
    );
}

#[test]
fn a_folder_that_cannot_be_written_costs_only_the_reading() {
    let d = crate::scratch::test_dir("statusline-full");
    let file = d.join("file");
    fs::write(&file, "").unwrap();
    let text = input(41., 5., None);
    let line = take(&file, &text, at("2026-12-23T12:00:00Z"));
    assert_eq!(line, "Claude week 41%, 5h 5%");
    // A note that is no longer readable is as good as none.
    fs::write(d.join(NOTE), "{").unwrap();
    take(&d, &text, at("2026-12-23T12:00:00Z"));
    assert_eq!(weeks(&d).len(), 1);
}
