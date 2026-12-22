// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROMPT model tiers. A tier is read only from measured profile data
//! (A1-PROFILE): the landed rate and the empty-diff (exit 5) rate over the
//! last `WINDOW` finished runs of one agent·model. Never guessed: no data, or
//! fewer than `MIN_N` runs, is T3.

use super::tags::Scope;
use serde_json::{Value, json};

/// Runs looked at, newest first.
pub const WINDOW: usize = 20;
/// Fewer measured runs than this = T3 ("too few runs").
pub const MIN_N: usize = crate::profile::MIN_N as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    T1,
    T2,
    T3,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::T1 => "T1",
            Tier::T2 => "T2",
            Tier::T3 => "T3",
        }
    }
    /// The widest task scope a tier takes without a split or a route up.
    pub fn max_scope(self) -> Scope {
        match self {
            Tier::T1 => Scope::CrossRepo,
            Tier::T2 => Scope::File,
            Tier::T3 => Scope::Function,
        }
    }
}

/// The one threshold table: (tier, minimum landed rate, maximum empty-diff
/// rate). The first row a measurement meets is its tier; none = T3.
pub const THRESHOLDS: &[(Tier, f64, f64)] = &[(Tier::T1, 0.70, 0.10), (Tier::T2, 0.40, 0.25)];

#[derive(Debug, PartialEq)]
pub struct Measure {
    pub n: usize,
    pub landed_rate: Option<f64>,
    pub empty_diff_rate: Option<f64>,
    pub tier: Tier,
}

impl Measure {
    pub fn to_json(&self) -> Value {
        let r = |x: Option<f64>| x.map(|x| (x * 1000.0).round() / 1000.0);
        json!({
            "tier": self.tier.name(),
            "landed_rate": r(self.landed_rate),
            "empty_diff_rate": r(self.empty_diff_rate),
            "n": self.n,
            "window": WINDOW,
        })
    }
}

pub fn tier_of(n: usize, landed: f64, empty: f64) -> Tier {
    if n < MIN_N {
        return Tier::T3;
    }
    THRESHOLDS
        .iter()
        .find(|(_, lo, hi)| landed >= *lo && empty <= *hi)
        .map_or(Tier::T3, |(t, _, _)| *t)
}

/// Runs as (end timestamp, landed, empty diff); the newest `WINDOW` count.
pub fn measure(runs: &[(&str, bool, bool)]) -> Measure {
    let mut v: Vec<&(&str, bool, bool)> = runs.iter().collect();
    v.sort_by(|a, b| b.0.cmp(a.0));
    v.truncate(WINDOW);
    let n = v.len();
    if n == 0 {
        return Measure {
            n,
            landed_rate: None,
            empty_diff_rate: None,
            tier: Tier::T3,
        };
    }
    let rate = |f: &dyn Fn(&(&str, bool, bool)) -> bool| {
        v.iter().filter(|r| f(r)).count() as f64 / n as f64
    };
    let (landed, empty) = (rate(&|r| r.1), rate(&|r| r.2));
    Measure {
        n,
        landed_rate: Some(landed),
        empty_diff_rate: Some(empty),
        tier: tier_of(n, landed, empty),
    }
}

/// Tier of a profile document's entry ("T1".."T3"); anything else is T3.
pub fn parse(name: &str) -> Tier {
    match name {
        "T1" => Tier::T1,
        "T2" => Tier::T2,
        _ => Tier::T3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Run<'a> = (&'a str, bool, bool);

    fn stamps(prefix: &str, n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i:02}")).collect()
    }

    #[test]
    fn names_and_scopes() {
        assert_eq!(Tier::T1.name(), "T1");
        assert_eq!(Tier::T2.name(), "T2");
        assert_eq!(Tier::T3.name(), "T3");
        assert_eq!(Tier::T1.max_scope(), Scope::CrossRepo);
        assert_eq!(Tier::T2.max_scope(), Scope::File);
        assert_eq!(Tier::T3.max_scope(), Scope::Function);
    }

    #[test]
    fn parse_known_and_unknown() {
        assert_eq!(parse("T1"), Tier::T1);
        assert_eq!(parse("T2"), Tier::T2);
        assert_eq!(parse("T3"), Tier::T3);
        for bad in ["", "t1", " T1", "T4", "T1\n", "tier"] {
            assert_eq!(parse(bad), Tier::T3, "{bad:?}");
        }
    }

    #[test]
    fn tier_of_too_few_runs_is_t3() {
        assert_eq!(tier_of(MIN_N - 1, 1.0, 0.0), Tier::T3);
        assert_eq!(tier_of(0, 1.0, 0.0), Tier::T3);
        assert_eq!(tier_of(MIN_N, 1.0, 0.0), Tier::T1);
    }

    #[test]
    fn tier_of_boundaries() {
        assert_eq!(tier_of(10, 0.70, 0.10), Tier::T1);
        assert_eq!(tier_of(10, 0.69, 0.10), Tier::T2);
        assert_eq!(tier_of(10, 0.70, 0.11), Tier::T2);
        assert_eq!(tier_of(10, 0.40, 0.25), Tier::T2);
        assert_eq!(tier_of(10, 0.39, 0.25), Tier::T3);
        assert_eq!(tier_of(10, 0.40, 0.26), Tier::T3);
        assert_eq!(tier_of(10, 0.95, 0.30), Tier::T3);
        assert_eq!(tier_of(10, 0.0, 0.0), Tier::T3);
    }

    #[test]
    fn tier_of_nan_is_t3() {
        assert_eq!(tier_of(10, f64::NAN, 0.0), Tier::T3);
        assert_eq!(tier_of(10, 1.0, f64::NAN), Tier::T3);
    }

    #[test]
    fn measure_empty() {
        let m = measure(&[]);
        assert_eq!(m.n, 0);
        assert_eq!(m.landed_rate, None);
        assert_eq!(m.empty_diff_rate, None);
        assert_eq!(m.tier, Tier::T3);
    }

    #[test]
    fn measure_rates_and_tier() {
        let r: Vec<Run> = vec![
            ("2026-01-01", true, false),
            ("2026-01-02", true, false),
            ("2026-01-03", true, false),
            ("2026-01-04", false, true),
            ("2026-01-05", true, false),
        ];
        let m = measure(&r);
        assert_eq!(m.n, 5);
        assert_eq!(m.landed_rate, Some(0.8));
        assert_eq!(m.empty_diff_rate, Some(0.2));
        assert_eq!(m.tier, Tier::T2); // empty 0.2 > 0.10
    }

    #[test]
    fn measure_few_runs_is_t3_even_if_perfect() {
        let r: Vec<Run> = vec![("a", true, false), ("b", true, false)];
        let m = measure(&r);
        assert_eq!(m.n, 2);
        assert_eq!(m.landed_rate, Some(1.0));
        assert_eq!(m.tier, Tier::T3);
    }

    #[test]
    fn measure_window_keeps_newest_regardless_of_input_order() {
        // 20 newest landed; 5 older failed. Input is oldest first.
        let s = stamps("2026-02-", 25);
        let r: Vec<Run> = s
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i >= 5, false))
            .collect();
        let m = measure(&r);
        assert_eq!(m.n, WINDOW);
        assert_eq!(m.landed_rate, Some(1.0));
        assert_eq!(m.tier, Tier::T1);
        let mut rev = r.clone();
        rev.reverse();
        assert_eq!(measure(&rev), m);
    }

    #[test]
    fn measure_window_drops_old_landings_not_new() {
        // newest 20 all failed, older 5 landed
        let s = stamps("2026-03-", 25);
        let r: Vec<Run> = s
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i < 5, false))
            .collect();
        let m = measure(&r);
        assert_eq!(m.n, WINDOW);
        assert_eq!(m.landed_rate, Some(0.0));
        assert_eq!(m.tier, Tier::T3);
    }

    #[test]
    fn measure_t1_boundary() {
        // 20 runs: 14 landed (0.70), 2 empty (0.10) -> T1
        let s = stamps("t", 20);
        let r: Vec<Run> = s
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i < 14, i >= 18))
            .collect();
        let m = measure(&r);
        assert_eq!(m.landed_rate, Some(0.7));
        assert_eq!(m.empty_diff_rate, Some(0.1));
        assert_eq!(m.tier, Tier::T1);
    }

    #[test]
    fn to_json_rounds_and_names() {
        let m = Measure {
            n: 3,
            landed_rate: Some(2.0 / 3.0),
            empty_diff_rate: Some(0.12345),
            tier: Tier::T2,
        };
        let j = m.to_json();
        assert_eq!(j["tier"], "T2");
        assert_eq!(j["landed_rate"], 0.667);
        assert_eq!(j["empty_diff_rate"], 0.123);
        assert_eq!(j["n"], 3);
        assert_eq!(j["window"], WINDOW);
    }

    #[test]
    fn to_json_none_is_null() {
        let j = measure(&[]).to_json();
        assert!(j["landed_rate"].is_null());
        assert!(j["empty_diff_rate"].is_null());
        assert_eq!(j["tier"], "T3");
        assert_eq!(j["n"], 0);
    }

    #[test]
    fn tier_order_and_thresholds_monotonic() {
        assert!(Tier::T1 < Tier::T2 && Tier::T2 < Tier::T3);
        assert!(
            THRESHOLDS
                .windows(2)
                .all(|w| w[0].1 >= w[1].1 && w[0].2 <= w[1].2)
        );
    }
}
