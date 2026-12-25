// SPDX-License-Identifier: BSD-3-Clause
//! How often the figures are read again, chosen with `+` and `-`. Keys and
//! menus do not wait for it.
use std::time::Duration;

const STEP: u32 = 100;

/// Milliseconds from one reading to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delay(u32);

impl Default for Delay {
    fn default() -> Self {
        Self(2000)
    }
}

impl std::fmt::Display for Delay {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

impl Delay {
    const LEAST: u32 = 100;
    const MOST: u32 = 10_000;

    pub(super) fn new(ms: u32) -> Option<Self> {
        (Self::LEAST..=Self::MOST).contains(&ms).then_some(Self(ms))
    }

    /// `500ms`, `2s` or `1.5s`, from 100ms to 10s.
    pub fn parse(text: &str) -> Option<Self> {
        let (number, unit) = match text.strip_suffix("ms") {
            Some(n) => (n, 1),
            None => (text.strip_suffix('s')?, 1000),
        };
        let (whole, part) = number.split_once('.').unwrap_or((number, "0"));
        let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || !digits(part) || part.len() > 3 || unit == 1 && number.contains('.') {
            return None;
        }
        let part = part.parse::<u32>().ok()? * 10_u32.pow(3 - part.len() as u32);
        let whole = whole.parse::<u32>().ok()?.checked_mul(unit)?;
        Self::new(whole.checked_add(part)?)
    }

    pub(super) fn ms(self) -> u32 {
        self.0
    }

    pub(super) fn time(self) -> Duration {
        Duration::from_millis(self.0.into())
    }

    /// The next full step up.
    pub(super) fn longer(self) -> Self {
        Self(((self.0 / STEP + 1) * STEP).min(Self::MOST))
    }

    pub(super) fn shorter(self) -> Self {
        Self((self.0.div_ceil(STEP) - 1).max(1) * STEP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_read_in_both_units_and_only_within_its_range() {
        for (text, ms) in [
            ("100ms", 100),
            ("250ms", 250),
            ("10000ms", 10_000),
            ("1s", 1000),
            ("10s", 10_000),
            ("0.1s", 100),
            ("1.25s", 1250),
        ] {
            assert_eq!(Delay::parse(text), Some(Delay(ms)), "{text}");
        }
        for text in [
            "",
            "s",
            "ms",
            "2",
            "99ms",
            "10001ms",
            "0s",
            "11s",
            "10.001s",
            "-1s",
            "+1s",
            "1.5ms",
            ".5s",
            "1.s",
            "1.2345s",
            "1 s",
            "2S",
            "4294967296ms",
            "4294968s",
            "1.1.1s",
        ] {
            assert_eq!(Delay::parse(text), None, "{text}");
        }
        assert_eq!(Delay::default().to_string(), "2000ms");
    }

    #[test]
    fn steps_are_of_100_ms_and_stop_at_both_ends() {
        let steps = |from: u32, f: fn(Delay) -> Delay| f(Delay(from)).0;
        for (from, up, down) in [
            (100, 200, 100),
            (200, 300, 100),
            (250, 300, 200),
            (2000, 2100, 1900),
            (9950, 10_000, 9900),
            (10_000, 10_000, 9900),
        ] {
            assert_eq!(steps(from, Delay::longer), up, "{from} +");
            assert_eq!(steps(from, Delay::shorter), down, "{from} -");
        }
    }
}
