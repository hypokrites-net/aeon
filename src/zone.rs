// SPDX-License-Identifier: BSD-3-Clause
//! The computer's own time zone: how far it is from UTC at a moment and what
//! it is called then, and times as a person types and reads them.

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDateTime, NaiveTime, Utc, Weekday};

type Time = DateTime<Utc>;

/// A zone at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Zone {
    /// Seconds east of UTC.
    pub east: i32,
    /// `PST`, or `UTC-08:00` where it has no short name.
    pub name: String,
}

/// The zone that counts at a moment.
pub(crate) type At<'a> = &'a dyn Fn(Time) -> Zone;

impl Zone {
    fn new(east: i32, name: Option<&str>) -> Self {
        let named = name.filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphabetic()));
        Self {
            east,
            name: named.map_or_else(|| offset(east), str::to_owned),
        }
    }

    pub fn fixed(&self) -> FixedOffset {
        FixedOffset::east_opt(self.east).unwrap_or_else(|| FixedOffset::east_opt(0).unwrap())
    }
}

fn offset(east: i32) -> String {
    let (sign, minutes) = (if east < 0 { '-' } else { '+' }, east.abs() / 60);
    match minutes {
        0 => "UTC".into(),
        _ => format!("UTC{sign}{:02}:{:02}", minutes / 60, minutes % 60),
    }
}

/// The zone of this computer; UTC when it can't be told.
pub(crate) fn here(t: Time) -> Zone {
    system::here(t).unwrap_or_else(|| Zone::new(0, None))
}

/// The moment a clock on the wall shows `wall`: the first of two when the
/// clocks go back, and none when they skip it.
fn moment(wall: NaiveDateTime, at: At) -> Result<DateTime<FixedOffset>, String> {
    let plain = wall.and_utc();
    let mut found: Vec<_> = [-1, 1]
        .into_iter()
        .filter_map(|days| {
            let zone = at(plain.checked_add_signed(Duration::days(days))?);
            let t = plain.checked_sub_signed(Duration::seconds(zone.east.into()))?;
            (at(t).east == zone.east).then(|| t.with_timezone(&zone.fixed()))
        })
        .collect();
    found.sort();
    found.into_iter().next().ok_or_else(|| {
        format!(
            "there is no {} here: the clocks go forward over it",
            wall.format("%Y-%m-%d %H:%M")
        )
    })
}

const FORMS: &str = "a time is 2026-12-24 23:00, 23:00 (the next one), Thu 23:00 or one with its zone, 2026-12-24T23:00:00-08:00";

/// A time as a person types it. One without a zone is the computer's own.
pub(crate) fn parse(text: &str, now: Time, at: At) -> Result<DateTime<FixedOffset>, String> {
    let text = text.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Ok(t);
    }
    let forms = [
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ];
    let whole = |form| NaiveDateTime::parse_from_str(text, form).ok();
    if let Some(wall) = forms.into_iter().find_map(whole) {
        return moment(wall, at);
    }
    let (day, clock) = match text.split_once(' ') {
        Some((day, clock)) => (Some(day.parse::<Weekday>().map_err(|_| FORMS)?), clock),
        None => (None, text),
    };
    let clock = NaiveTime::parse_from_str(clock.trim(), "%H:%M").map_err(|_| FORMS)?;
    let today = now.with_timezone(&at(now).fixed()).date_naive();
    let days = today.iter_days().take(9);
    let mut days = days.filter(|d| day.is_none_or(|day| d.weekday() == day));
    days.find_map(|d| moment(d.and_time(clock), at).ok().filter(|t| *t > now))
        .ok_or_else(|| FORMS.into())
}

/// `Thu 23:00 PST`, with the date where the weekday alone could mislead.
pub(crate) fn short(t: Time, now: Time, at: At) -> String {
    let zone = at(t);
    let form = match (Duration::zero()..Duration::days(6)).contains(&(t - now)) {
        true => "%a %H:%M",
        false => "%a %-d %b %H:%M",
    };
    let wall = t.with_timezone(&zone.fixed());
    format!("{} {}", wall.format(form), zone.name)
}

/// `Thu 2026-12-24 23:00 PST (UTC-08:00)`.
pub(crate) fn full(t: Time, at: At) -> String {
    let zone = at(t);
    let wall = t.with_timezone(&zone.fixed());
    let said = format!("{} {}", wall.format("%a %Y-%m-%d %H:%M"), zone.name);
    match offset(zone.east) {
        plain if plain == zone.name => said,
        plain => format!("{said} ({plain})"),
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod system {
    use super::{Time, Zone};
    use chrono::{Datelike, NaiveDate, Timelike};
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation,
        SystemTimeToTzSpecificLocalTimeEx,
    };

    /// Windows has no short names. Its own ones are the same in every
    /// language: name, winter, summer.
    const NAMES: [(&str, &str, &str); 14] = [
        ("Pacific Standard Time", "PST", "PDT"),
        ("Mountain Standard Time", "MST", "MDT"),
        ("US Mountain Standard Time", "MST", "MST"),
        ("Central Standard Time", "CST", "CDT"),
        ("Eastern Standard Time", "EST", "EDT"),
        ("Alaskan Standard Time", "AKST", "AKDT"),
        ("Hawaiian Standard Time", "HST", "HDT"),
        ("GMT Standard Time", "GMT", "BST"),
        ("W. Europe Standard Time", "CET", "CEST"),
        ("Romance Standard Time", "CET", "CEST"),
        ("Central Europe Standard Time", "CET", "CEST"),
        ("Central European Standard Time", "CET", "CEST"),
        ("FLE Standard Time", "EET", "EEST"),
        ("Tokyo Standard Time", "JST", "JST"),
    ];

    pub fn here(t: Time) -> Option<Zone> {
        // SAFETY: plain numbers, for which zero is a value.
        let mut zone: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: room for the one it fills in.
        if unsafe { GetDynamicTimeZoneInformation(&mut zone) } == u32::MAX {
            return None;
        }
        let utc = SYSTEMTIME {
            wYear: t.year().try_into().ok()?,
            wMonth: t.month() as u16,
            wDayOfWeek: 0,
            wDay: t.day() as u16,
            wHour: t.hour() as u16,
            wMinute: t.minute() as u16,
            wSecond: t.second() as u16,
            wMilliseconds: 0,
        };
        let mut wall = utc;
        // SAFETY: both are whole, and the zone was filled in above.
        if unsafe { SystemTimeToTzSpecificLocalTimeEx(&zone, &utc, &mut wall) } == 0 {
            return None;
        }
        let seconds = |s: &SYSTEMTIME| {
            let day = NaiveDate::from_ymd_opt(s.wYear.into(), s.wMonth.into(), s.wDay.into())?;
            let t = day.and_hms_opt(s.wHour.into(), s.wMinute.into(), s.wSecond.into())?;
            Some(t.and_utc().timestamp())
        };
        let east = i32::try_from(seconds(&wall)? - seconds(&utc)?).ok()?;
        let winter = -60 * (zone.Bias + zone.StandardBias);
        let name = String::from_utf16_lossy(&zone.TimeZoneKeyName);
        let name = name.split('\0').next().unwrap_or_default();
        let known = NAMES.iter().find(|n| n.0 == name);
        let short = known.map(|(_, std, dst)| if east == winter { *std } else { *dst });
        Some(Zone::new(east, short))
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod system {
    use super::{Time, Zone};

    pub fn here(t: Time) -> Option<Zone> {
        let seconds: libc::time_t = t.timestamp();
        // SAFETY: numbers and a pointer, for which zero is a value.
        let mut wall: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both live as long as the call.
        if unsafe { libc::localtime_r(&seconds, &mut wall) }.is_null() || wall.tm_zone.is_null() {
            return None;
        }
        // SAFETY: a text of the C library that ends with a zero and is kept
        // by it; it is copied at once.
        let name = unsafe { std::ffi::CStr::from_ptr(wall.tm_zone) };
        let east = i32::try_from(wall.tm_gmtoff).ok()?;
        Some(Zone::new(east, name.to_str().ok()))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    pub fn here(_: super::Time) -> Option<super::Zone> {
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The west coast of the USA in 2026.
    pub fn west(t: Time) -> Zone {
        let time = |s: &str| s.parse::<Time>().unwrap();
        let summer = time("2026-03-08T10:00:00Z")..time("2026-11-01T09:00:00Z");
        match summer.contains(&t) {
            true => Zone::new(-7 * 3600, Some("PDT")),
            false => Zone::new(-8 * 3600, Some("PST")),
        }
    }

    fn read(text: &str) -> Result<String, String> {
        let now = "2026-12-23T20:30:00Z".parse().unwrap();
        parse(text, now, &west).map(|t| t.to_rfc3339())
    }

    #[test]
    fn a_time_without_a_zone_is_the_computers_own() {
        for (typed, is) in [
            ("2026-12-24 23:00", "2026-12-24T23:00:00-08:00"),
            ("2026-12-24T23:00", "2026-12-24T23:00:00-08:00"),
            ("2026-12-24 23:00:30", "2026-12-24T23:00:30-08:00"),
            ("2026-07-01 23:00", "2026-07-01T23:00:00-07:00"),
            ("2026-12-25T07:00:00Z", "2026-12-25T07:00:00+00:00"),
            // It is Wednesday, 12:30.
            ("23:00", "2026-12-23T23:00:00-08:00"),
            ("06:00", "2026-12-24T06:00:00-08:00"),
            ("Thu 09:00", "2026-12-24T09:00:00-08:00"),
            ("wed 13:00", "2026-12-23T13:00:00-08:00"),
            ("Wednesday 09:00", "2026-12-30T09:00:00-08:00"),
        ] {
            assert_eq!(read(typed).as_deref(), Ok(is), "{typed}");
        }
        for wrong in ["", "tomorrow", "2026-12-24", "25:00", "Foo 09:00"] {
            assert!(read(wrong).unwrap_err().contains("a time is"), "{wrong}");
        }
    }

    #[test]
    fn hours_that_come_twice_or_not_at_all() {
        // At 2:00 on 8 March the clocks went to 3:00.
        assert!(
            read("2026-03-08 02:30")
                .unwrap_err()
                .contains("no 2026-03-08 02:30")
        );
        assert_eq!(
            read("2026-03-08 03:30").unwrap(),
            "2026-03-08T03:30:00-07:00"
        );
        assert_eq!(
            read("2026-11-01 01:30").unwrap(),
            "2026-11-01T01:30:00-07:00"
        );
        assert_eq!(
            read("2026-11-01 02:30").unwrap(),
            "2026-11-01T02:30:00-08:00"
        );
    }

    #[test]
    fn times_are_said_with_their_zone() {
        let time = |s: &str| s.parse::<Time>().unwrap();
        let (now, t) = (time("2026-12-23T20:30:00Z"), time("2026-12-25T07:00:00Z"));
        assert_eq!(short(t, now, &west), "Thu 23:00 PST");
        assert_eq!(
            short(t + Duration::days(7), now, &west),
            "Thu 31 Dec 23:00 PST"
        );
        assert_eq!(full(t, &west), "Thu 2026-12-24 23:00 PST (UTC-08:00)");
        let india = |_| Zone::new(19_800, None);
        assert_eq!(full(t, &india), "Fri 2026-12-25 12:30 UTC+05:30");
        assert_eq!(Zone::new(0, Some("-03")).name, "UTC");
    }

    #[test]
    fn this_computers_zone_is_told() {
        let t = "2026-12-25T07:00:00Z".parse().unwrap();
        let zone = system::here(t).unwrap();
        assert!(zone.east.abs() <= 14 * 3600 && !zone.name.is_empty());
        let there = parse("2026-12-24 23:00", t, &here).unwrap();
        assert!(full(there.to_utc(), &here).starts_with("Thu 2026-12-24 23:00 "));
    }
}
