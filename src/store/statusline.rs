// SPDX-License-Identifier: BSD-3-Clause
//! `aeon record statusline`: the share of Claude's plan that Claude Code hands
//! to a status line on standard input, kept as a reading of Claude's.
//!
//! Claude Code runs a status line often, also when nothing new came: after a
//! change of mode, on a timer, in a session that has been idle for hours. The
//! figure is then that of the session's last answer, and is kept with the time
//! of that answer, never with the present one.
use super::record;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    io::{IsTerminal, Read},
    path::Path,
};

/// What a reading from here names as its source.
pub(crate) const SOURCE: &str = "claude-code";
/// Claude Code's name for a window, Aeon's, the word in the line, its length.
const WINDOWS: [(&str, &str, &str, i64); 2] = [
    ("seven_day", "weekly", "week", 7 * 24),
    ("five_hour", "5h", "5h", 5),
];
/// The time of the same figure is kept again after this long.
const AGAIN: Duration = Duration::minutes(1);
/// Two times of one reset may be this far apart.
const SLACK: Duration = Duration::minutes(1);
/// In the state dir: what was stored last.
const NOTE: &str = "statusline.json";
const INPUT_MAX: u64 = 1 << 20;

type Time = DateTime<Utc>;

#[derive(Clone, Debug, PartialEq)]
struct Reading {
    used: f64,
    reset: Time,
    at: Time,
}

/// Read standard input and store what it says. It has no errors of its own: a
/// status line that fails would trouble the user's screen.
pub(super) fn run(root: &Path) -> String {
    let input = std::io::stdin();
    if input.is_terminal() {
        return "aeon record statusline reads what Claude Code hands to a status line".into();
    }
    let mut text = Vec::new();
    let read = input.lock().take(INPUT_MAX).read_to_end(&mut text);
    let text = read.ok().and_then(|_| String::from_utf8(text).ok());
    take(root, &text.unwrap_or_default(), crate::clock::now())
}

/// Store the readings in `text` that are news at `now`; the status line.
fn take(root: &Path, text: &str, now: Time) -> String {
    let input: Value = serde_json::from_str(text).unwrap_or_default();
    let answer = answered(&input).map(|t| t.min(now));
    let mut noted = noted(root);
    let mut fresh = Vec::new();
    let mut words = Vec::new();
    for (theirs, window, word, hours) in WINDOWS {
        let limit = &input["rate_limits"][theirs];
        let used = limit["used_percentage"].as_f64();
        let used = used.filter(|p| (0. ..=100.).contains(p));
        let reset = limit["resets_at"].as_i64();
        let reset = reset.and_then(|s| DateTime::from_timestamp(s, 0));
        let at = answer.unwrap_or(now);
        let inside = |t: &Time| *t > now && *t - at <= Duration::hours(hours) + SLACK;
        let (Some(used), Some(reset)) = (used, reset.filter(inside)) else {
            continue;
        };
        words.push(format!("{word} {}%", crate::agents::usage::percent(used)));
        let reading = Reading { used, reset, at };
        if news(noted.get(window), &reading, answer.is_some()) {
            noted.insert(window.into(), reading.clone());
            fresh.push((window, reading));
        }
    }
    if !fresh.is_empty() {
        // First: cut off in between, a reading is lost and none is stored twice.
        note(root, &noted);
    }
    for (window, reading) in fresh {
        let _ = record::add(root, event(window, &reading), None);
    }
    match words.is_empty() {
        true => String::new(),
        false => format!("Claude {}", words.join(", ")),
    }
}

/// When the session's last answer came: its cache lives `ttl` from then on.
fn answered(input: &Value) -> Option<Time> {
    let cache = &input["prompt_cache"];
    let lives = match cache["ttl"].as_str()? {
        "5m" => Duration::minutes(5),
        "1h" => Duration::hours(1),
        _ => return None,
    };
    DateTime::from_timestamp(cache["expires_at"].as_i64()?, 0)?.checked_sub_signed(lives)
}

/// Whether `new` says more than the last stored one. `timed`: its time is that
/// of the answer. Without that an idle session's old figure looks like a new
/// one, and only a share that grew, or one of the next window, surely is.
fn news(last: Option<&Reading>, new: &Reading, timed: bool) -> bool {
    let Some(last) = last else {
        return true;
    };
    let next = new.reset > last.reset + SLACK;
    if !timed {
        return next || new.used > last.used;
    }
    let same = !next && new.used == last.used;
    new.at > last.at && (!same || new.at - last.at >= AGAIN)
}

fn text(t: Time) -> Value {
    json!(crate::clock::seconds(t))
}

fn event(window: &str, r: &Reading) -> Map<String, Value> {
    let fields = [
        ("event", json!("probe")),
        ("agent", json!("Claude")),
        ("source", json!(SOURCE)),
        ("window", json!(window)),
        ("used_pct", json!(r.used)),
        ("resets_at", text(r.reset)),
        ("observed_at", text(r.at)),
        ("ts", text(r.at)),
    ];
    fields.map(|(k, v)| (k.to_owned(), v)).into_iter().collect()
}

/// The last reading stored from here, by window: searching the records for it
/// would take too long for a status line.
fn noted(root: &Path) -> BTreeMap<String, Reading> {
    let text = crate::bounded::read_text(&root.join(NOTE), INPUT_MAX).unwrap_or_default();
    let all: BTreeMap<String, Value> = serde_json::from_str(&text).unwrap_or_default();
    let time = |v: &Value| v.as_str()?.parse::<Time>().ok();
    let reading = |v: &Value| {
        Some(Reading {
            used: v["used_pct"].as_f64()?,
            reset: time(&v["resets_at"])?,
            at: time(&v["at"])?,
        })
    };
    let known = |(window, v): (String, Value)| Some((window, reading(&v)?));
    all.into_iter().filter_map(known).collect()
}

fn note(root: &Path, all: &BTreeMap<String, Reading>) {
    let row =
        |r: &Reading| json!({"used_pct": r.used, "resets_at": text(r.reset), "at": text(r.at)});
    let all: BTreeMap<_, _> = all.iter().map(|(window, r)| (window, row(r))).collect();
    let _ = crate::files::replace(&root.join(NOTE), json!(all).to_string().as_bytes());
}

#[cfg(test)]
#[path = "statusline_tests.rs"]
mod tests;
