// SPDX-License-Identifier: BSD-3-Clause
//! The first line: date and time, the whole computer's use, the delay between
//! two readings with its two buttons, and the day's counts.
use super::{
    Snapshot, Time,
    bar::{Line, Shade},
    keys::Act,
    outcomes::letter,
    panes,
};
use std::time::Duration;

fn percent(share: Option<f64>) -> String {
    share.map_or("-".into(), crate::words::percent)
}

/// Date and time, the longest first: the seconds leave before the date.
pub(super) fn clocks(now: Time) -> [String; 3] {
    let date = now.format("%d %b %y").to_string().to_uppercase();
    let minutes = now.format("%H:%M UTC");
    [
        format!("{date}  {}", now.format("%H:%M:%S UTC")),
        format!("{date}  {minutes}"),
        minutes.to_string(),
    ]
}

/// The first line as it fits, and where its buttons and counts stand. Without
/// room for all of it the seconds leave first, then the date, then the last
/// counts; only then the rest.
pub(super) fn head(s: &Snapshot) -> Line {
    let width = panes::width(s.size);
    let beat = s.view.beat.as_ref();
    let cpu = percent(beat.and_then(|b| b.cpu));
    let memory = percent(beat.and_then(|b| b.memory));
    let load = match s.paused_word() {
        Some(paused) => paused,
        None => format!("CPU {cpu}  MEM {memory}"),
    };
    let clocks = clocks(s.now);
    let counts = s.counts();
    // While the readings that need the rights of the system are taken.
    let name = if s.admin() { "Aeon  ADMIN" } else { "Aeon" };
    if width == usize::MAX {
        // A print is not read again: it has no delay, and no keys.
        let counts: Vec<_> = counts.into_iter().map(|(_, text)| text).collect();
        let text = format!("{name}  {}  {load}  {}", clocks[0], counts.join("  "));
        return Line {
            text,
            ..Line::default()
        };
    }
    let delay = s.view.delay.to_string();
    // Shown while the figures come later than they should.
    let late = s.view.late.map(|t| format!("{}ms", hundreds(t)));
    let late = late.unwrap_or_default();
    let button = format!("{load}  - {delay} +");
    let cells = |clock: &str, late: &str, n: usize| -> usize {
        let one = |p: &str| p.len() + 2 * usize::from(!p.is_empty());
        let counts: usize = counts[..n].iter().map(|(_, text)| one(text)).sum();
        clock.len() + button.len() + one(late) + counts
    };
    let whole: Vec<_> = clocks.iter().map(|c| format!("{name}  {c}  ")).collect();
    // The word stays when the name and the date have left.
    let word = if s.admin() { "ADMIN  " } else { "" };
    let short = [
        format!("{word}{}  ", clocks[2]),
        format!("{word}{}  ", s.now.format("%H:%M")),
        word.to_owned(),
    ];
    let tries = (0..=counts.len())
        .rev()
        .flat_map(|n| whole.iter().map(move |clock| (clock, n)))
        .map(|(clock, n)| (clock, late.as_str(), n))
        .chain(whole.iter().chain(&short).map(|clock| (clock, "", 0)));
    let last = (&short[2], "", 0);
    let mut tries = tries.into_iter();
    let fits = tries.find(|(clock, late, n)| cells(clock, late, *n) <= width);
    let (clock, late, n) = fits.unwrap_or(last);
    let minus = clock.len() + load.len() + 2;
    let plus = minus + delay.len() + 3;
    let mut text = format!("{clock}{button}");
    let mut at = text.len();
    if minus + delay.len() + 4 > width {
        text = text.chars().take(width).collect();
    }
    // Bright: colour takes no cells, so the buttons stay where they are.
    text = text.replacen("ADMIN", "\x1b[1mADMIN\x1b[22m", 1);
    if !late.is_empty() {
        text.push_str(&format!("  \x1b[2m{late}\x1b[22m"));
        at += 2 + late.len();
    }
    // With the cell beside each: a single one is hard to hit.
    let mut spans = vec![
        (Act::Shorter, minus.saturating_sub(1)..minus + 2),
        (Act::Longer, plus - 1..plus + 2),
    ];
    for (what, word) in &counts[..n] {
        text.push_str("  ");
        text.push_str(&keyed(word, letter(*what), s.view.shade));
        spans.push((Act::Runs(*what), at + 2..at + 2 + word.len()));
        at += 2 + word.len();
    }
    Line { text, spans }
}

/// A word with its letter lit.
fn keyed(word: &str, letter: char, shade: Shade) -> String {
    let (on, off) = shade.letter();
    word.replacen(letter, &format!("{on}{letter}{off}"), 1)
}

/// Full hundreds: a figure that changes with every reading says less.
fn hundreds(t: Duration) -> u128 {
    t.as_millis().div_ceil(100) * 100
}

#[cfg(test)]
mod tests {
    use super::super::{keys, pulse::Beat, render, tests::agents_fixture};
    use super::*;
    use std::path::Path;

    fn some() -> Snapshot {
        let mut s = agents_fixture();
        s.now = "2026-12-17T07:50:12Z".parse().unwrap();
        s.outcomes = super::super::outcomes::tests::day(s.now, [129, 3, 1, 2]);
        let mut beat = Beat::default();
        (beat.cpu, beat.memory) = (Some(0.824), Some(0.57));
        s.view.beat = Some(beat);
        s
    }

    /// The line without its colours.
    fn plain(text: &str) -> String {
        let mut parts = text.split('\x1b');
        let first = parts.next().unwrap().to_owned();
        parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
    }

    const OWN: &str = "CPU 82%  MEM 57%  - 2000ms +";

    #[test]
    fn the_seconds_leave_first_then_the_date_then_the_last_counts() {
        let mut s = some();
        let all = "landed 129  failed 3  lost 1  left out 2";
        for (width, expected) in [
            (120, format!("Aeon  17 DEC 26  07:50:12 UTC  {OWN}  {all}")),
            (102, format!("Aeon  17 DEC 26  07:50:12 UTC  {OWN}  {all}")),
            (101, format!("Aeon  17 DEC 26  07:50 UTC  {OWN}  {all}")),
            (99, format!("Aeon  17 DEC 26  07:50 UTC  {OWN}  {all}")),
            (98, format!("Aeon  07:50 UTC  {OWN}  {all}")),
            (88, format!("Aeon  07:50 UTC  {OWN}  {all}")),
            // With less to count there is room for the date again.
            (
                87,
                format!("Aeon  17 DEC 26  07:50 UTC  {OWN}  landed 129  failed 3  lost 1"),
            ),
            (
                86,
                format!("Aeon  07:50 UTC  {OWN}  landed 129  failed 3  lost 1"),
            ),
            (75, format!("Aeon  07:50 UTC  {OWN}  landed 129  failed 3")),
            (65, format!("Aeon  07:50 UTC  {OWN}  landed 129")),
            (58, format!("Aeon  07:50 UTC  {OWN}  landed 129")),
            (57, format!("Aeon  17 DEC 26  07:50 UTC  {OWN}")),
            (50, format!("Aeon  07:50 UTC  {OWN}")),
            (42, format!("07:50 UTC  {OWN}")),
            (37, format!("07:50  {OWN}")),
            (30, OWN.into()),
            (20, OWN[..19].into()),
        ] {
            s.size = (width, 24);
            assert_eq!(plain(&head(&s).text), expected, "{width}");
        }
        // The longest figures, where nothing else is left.
        s.view.beat.as_mut().unwrap().cpu = Some(1.);
        s.view.delay = super::super::Delay::parse("10s").unwrap();
        s.size.0 = 36;
        assert_eq!(head(&s).text, "CPU 100%  MEM 57%  - 10000ms +");
        s.size = (0, 0);
        let print = head(&s).text;
        let whole = format!("Aeon  17 DEC 26  07:50:12 UTC  CPU 100%  MEM 57%  {all}");
        assert_eq!(print, whole, "a print has no colours");
    }

    #[test]
    fn a_click_finds_the_word_of_each_count_behind_the_late_figure() {
        let mut s = some();
        s.size = (130, 24);
        for late in [None, Some(Duration::from_millis(2841))] {
            s.view.late = late;
            let line = head(&s);
            let text = plain(&line.text);
            for word in ["landed 129", "failed 3", "lost 1", "left out 2"] {
                let x = text.find(word).unwrap() as u16 + 1;
                let end = x + word.len() as u16;
                let hit = |x| match line.at(x) {
                    Some(Act::Runs(what)) => what.word(),
                    _ => "",
                };
                assert!(word.starts_with(hit(x)) && !hit(x).is_empty(), "{word}");
                assert_eq!((hit(end - 1), hit(end), hit(x - 1)), (hit(x), "", ""));
            }
        }
    }

    #[test]
    fn a_reading_that_is_late_shows_how_late_beside_the_delay() {
        let mut s = some();
        s.size = (120, 24);
        s.view.late = Some(Duration::from_millis(2841));
        let frame = render(&s).0;
        let first = frame.lines().next().unwrap();
        assert!(
            first.contains("- 2000ms +  \x1b[2m2900ms\x1b[22m  la"),
            "{first:?}"
        );
        // It gives way after the counts and before the clock.
        for (width, clock, late) in [
            (58, "Aeon  07:50 UTC", "  2900ms"),
            (52, "Aeon  07:50 UTC", ""),
        ] {
            s.size.0 = width;
            let own = format!("{clock}  {OWN}{late}");
            assert!(plain(&head(&s).text).ends_with(&own[4..]), "{width}");
        }
        // Colour takes no cells: the last word is whole.
        for width in 50..130 {
            s.size.0 = width;
            let text = plain(&head(&s).text);
            assert!(text.len() < usize::from(width), "{width}: {text}");
            assert!(render(&s).0.starts_with(&head(&s).text), "{width}");
        }
    }

    #[test]
    fn keys_and_clicks_on_the_buttons_change_the_delay() {
        let logs = Path::new("tests/fixtures/top");
        let mut s = some();
        s.reconcile();
        for (size, above) in [((120, 24), ""), ((40, 24), ""), ((120, 24), "co")] {
            s.size = size;
            s.view.filter = above.into();
            s.view.delay = Default::default();
            let click = |s: &mut Snapshot, sign: &str| {
                let frame = render(s).0;
                let y = frame.lines().position(|l| l.contains("CPU ")).unwrap();
                let line = frame.lines().nth(y).unwrap();
                let x = line.find(&format!("- {}", s.view.delay)).unwrap() + 1;
                let x = x + line[x - 1..].find(sign).unwrap();
                let was = s.view.selected.clone();
                assert!(!s.click(x as u16, y as u16 + 1, logs));
                assert!(s.view.selected == was && s.view.form.is_none());
                s.view.delay.to_string()
            };
            assert_eq!(click(&mut s, "+"), "2100ms", "{size:?}");
            assert_eq!(click(&mut s, "-"), "2000ms", "{size:?}");
            assert_eq!(click(&mut s, "-"), "1900ms", "{size:?}");
        }
        s.handle(b'+', logs);
        s.handle(b'+', logs);
        assert_eq!(s.view.delay.to_string(), "2100ms");
        for _ in 0..40 {
            s.handle(b'-', logs);
        }
        assert_eq!(s.view.delay.to_string(), "100ms");
        // In a search they are text.
        s.handle(b'/', logs);
        s.handle(b'+', logs);
        assert_eq!(
            (s.view.filter.as_str(), s.view.delay.to_string().as_str()),
            ("+", "100ms")
        );
        s.handle(keys::ESC, logs);
    }
}
