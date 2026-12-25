// SPDX-License-Identifier: BSD-3-Clause
//! How paths, ages, counts and sizes are worded, the same way everywhere.
use std::time::Duration;

/// What parts a path on either system: a log may come from the other one.
const PARTS: [char; 2] = ['/', '\\'];

/// What stands behind the last sign; nothing for a path that ends with one.
pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(PARTS).next().unwrap_or(path)
}

/// The last folder of a path, also of one that ends with a sign.
pub(crate) fn folder_name(path: &str) -> &str {
    file_name(path.trim_end_matches(PARTS))
}

/// The program of a path to its file: in small letters, without `.exe`.
pub(crate) fn program(path: &str) -> String {
    let name = file_name(path).to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// `42s`, `1m34s`, `1h05m`: where the seconds matter for as long as an hour.
pub(crate) fn age(seconds: Option<i64>) -> String {
    let Some(s) = seconds else { return "-".into() };
    let s = s.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s / 60 % 60),
    }
}

/// `42s`, `47m`, `1h25m`, `2d04h`: a time in other words, without seconds
/// from a minute on.
pub(crate) fn short(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h{:02}m", s / 3600, s / 60 % 60),
        _ => format!("{}d{:02}h", s / 86_400, s / 3600 % 24),
    }
}

/// CPU time in seconds, from a minute on in minutes: `42s`, `125m`; `-`
/// for one that is not known.
pub(crate) fn processor(ms: Option<u64>) -> String {
    match ms.map(|ms| ms / 1000) {
        None => "-".into(),
        Some(s @ 0..60) => format!("{s}s"),
        Some(s) => format!("{}m", s / 60),
    }
}

/// `42s`, `12m`, `1h 05m`, `2d 4h`.
pub(crate) fn span(time: Duration) -> String {
    let s = time.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h {:02}m", s / 3600, s / 60 % 60),
        _ => format!("{}d {}h", s / 86_400, s / 3600 % 24),
    }
}

/// The same without its smaller unit, in hours for two days: `30h`, `2d`.
pub(crate) fn largest(time: Duration) -> String {
    if let hours @ 24..48 = time.as_secs() / 3600 {
        return format!("{hours}h");
    }
    let text = span(time);
    text.split(' ').next().unwrap_or_default().to_owned()
}

pub(crate) fn ago(time: Duration) -> String {
    format!("{} ago", largest(time))
}

/// A share of one.
pub(crate) fn percent(share: f64) -> String {
    // Not "-0%", which a sum of nothing gives.
    format!("{:.0}%", (100. * share).round().abs())
}

/// A size in the largest unit that says something.
pub(crate) fn gigabytes(bytes: f64) -> String {
    match bytes / 1e9 {
        n if n >= 0.095 => format!("{n:.1} GB"),
        n if n >= 0.00095 => format!("{:.0} MB", 1e3 * n),
        n => format!("{:.0} KB", 1e6 * n),
    }
}

/// `950`, `17.2k`, `3.1M`.
pub(crate) fn count(n: u64) -> String {
    match n {
        0..10_000 => n.to_string(),
        10_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// Bytes a second.
pub(crate) fn rate(bytes: f64) -> String {
    match bytes {
        b if b >= 1e8 => format!("{:.0} MB/s", b / 1e6),
        b if b >= 1e5 => format!("{:.1} MB/s", b / 1e6),
        b => format!("{:.0} KB/s", b / 1e3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_formats_seconds_minutes_and_hours() {
        assert_eq!(age(None), "-");
        assert_eq!(age(Some(-5)), "0s");
        assert_eq!(age(Some(0)), "0s");
        assert_eq!(age(Some(59)), "59s");
        assert_eq!(age(Some(60)), "1m00s");
        assert_eq!(age(Some(3599)), "59m59s");
        assert_eq!(age(Some(3600)), "1h00m");
        assert_eq!(age(Some(7265)), "2h01m");
    }

    #[test]
    fn ages_counts_and_sizes_change_their_unit_where_they_should() {
        let at = |s| Duration::from_secs(s);
        assert_eq!(
            [59, 60, 3599, 3900, 100_800].map(|s| span(at(s))),
            ["59s", "1m", "59m", "1h 05m", "1d 4h"]
        );
        assert_eq!(
            (largest(at(3900)), ago(at(125))),
            ("1h".into(), "2m ago".into())
        );
        assert_eq!(
            [86_399, 86_400, 172_799, 172_800].map(|s| largest(at(s))),
            ["23h", "24h", "47h", "2d"]
        );
        assert_eq!(
            [950, 9_999, 17_249, 3_100_000].map(count),
            ["950", "9999", "17.2k", "3.1M"]
        );
        assert_eq!([0.824, -0.001].map(percent), ["82%", "0%"]);
        assert_eq!(
            [4e3, 4.2e7, 2.5e9].map(gigabytes),
            ["4 KB", "42 MB", "2.5 GB"]
        );
        assert_eq!(
            [9e4, 2.5e6, 3e8].map(rate),
            ["90 KB/s", "2.5 MB/s", "300 MB/s"]
        );
    }

    #[test]
    fn a_path_of_either_system_gives_its_file_its_folder_and_its_program() {
        for path in ["C:\\bin\\Claude.EXE", "/opt/bin/Claude.EXE", "Claude.EXE"] {
            assert_eq!(file_name(path), "Claude.EXE");
            assert_eq!(program(path), "claude");
        }
        assert_eq!(program("/usr/bin/python3"), "python3");
        assert_eq!((file_name("/w/a/"), folder_name("/w/a/")), ("", "a"));
        assert_eq!(folder_name("C:\\w\\a"), "a");
        assert_eq!((file_name(""), folder_name("/")), ("", ""));
    }
}
