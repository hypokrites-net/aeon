// SPDX-License-Identifier: BSD-3-Clause
//! The time now, how a time is written, and the days that reports count. All
//! of it is UTC; only `aeon export --brief` has a zone of its own.
use chrono::{DateTime, NaiveDate, NaiveTime, SecondsFormat, Utc};

pub type Time = DateTime<Utc>;

pub fn now() -> Time {
    std::time::SystemTime::now().into()
}

/// The day it is.
pub fn today() -> NaiveDate {
    now().date_naive()
}

/// The time now as Aeon's records have it, with milliseconds.
pub fn stamp() -> String {
    millis(now())
}

/// `2026-12-24T09:05:00Z`
pub fn seconds(t: Time) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// `2026-12-24T09:05:00.250Z`
pub(crate) fn millis(t: Time) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `2026-12-24T09:05:00.250000000Z`
pub(crate) fn nanos(t: Time) -> String {
    t.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

/// With as many places of a second as it has.
pub(crate) fn exact(t: Time) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// The midnight that ends a day.
pub(crate) fn end_of_day(day: NaiveDate) -> Time {
    let next = day.succ_opt().unwrap_or(day);
    next.and_time(NaiveTime::MIN).and_utc()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_in_utc_and_a_day_ends_at_midnight() {
        let t: Time = "2026-12-24T10:05:00.25+01:00".parse().unwrap();
        assert_eq!(
            [seconds(t), millis(t), nanos(t), exact(t)],
            [
                "2026-12-24T09:05:00Z",
                "2026-12-24T09:05:00.250Z",
                "2026-12-24T09:05:00.250000000Z",
                "2026-12-24T09:05:00.250Z"
            ]
        );
        let last = "2026-12-31".parse().unwrap();
        assert_eq!(seconds(end_of_day(last)), "2027-01-01T00:00:00Z");
        assert_eq!(end_of_day(NaiveDate::MAX).date_naive(), NaiveDate::MAX);
    }
}
