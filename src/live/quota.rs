// SPDX-License-Identifier: BSD-3-Clause
use super::{Snapshot, Time, age, label, panes::wrap};
use crate::Agent;

struct Reading {
    window: String,
    /// The window of the last good reading is over.
    unknown: bool,
    /// A later probe failed: the figure never appears without its age.
    failed: bool,
    used: String,
    reset: String,
    age: String,
}

pub(super) struct Gauge(Vec<Reading>);

impl Snapshot {
    pub(super) fn quota(&self, agent: Agent) -> Gauge {
        let readings = self
            .quotas
            .iter()
            .filter(|q| crate::agents::matches_process(agent, &q.agent));
        Gauge(
            readings
                .filter_map(|q| {
                    let observed = q.observed_at.parse::<Time>().ok()?;
                    if q.window.is_empty() || !(0.0..=100.0).contains(&q.used_pct) {
                        return None;
                    }
                    let reset = q.resets_at.as_deref().and_then(|s| s.parse::<Time>().ok());
                    Some(Reading {
                        window: label(&q.window, 32),
                        unknown: q.unavailable_since.is_some(),
                        failed: q.probe_failed_at.is_some(),
                        // JSON "-0" is -0.0: it passes the range check and would print "-0%".
                        used: format!("{}%", crate::agents::usage::percent(q.used_pct.abs())),
                        reset: reset.map_or_else(
                            || "n/a".into(),
                            |t| t.format("%Y-%m-%d %H:%MZ").to_string(),
                        ),
                        age: age(Some((self.now - observed).num_seconds())),
                    })
                })
                .collect(),
        )
    }
}

impl Reading {
    fn line(&self) -> String {
        if self.unknown {
            return format!(
                "Quota {} unknown  last {} age {}",
                self.window, self.used, self.age
            );
        }
        format!(
            "Quota {} {}  reset {}  age {}{}",
            self.window,
            self.used,
            self.reset,
            self.age,
            self.failure()
        )
    }

    fn failure(&self) -> &'static str {
        if self.failed { " probe failed" } else { "" }
    }

    /// The figure where there is no room for its age.
    fn bare(&self) -> &str {
        if self.unknown || self.failed {
            "?"
        } else {
            &self.used
        }
    }
}

impl Gauge {
    pub(super) fn rows(&self, width: usize) -> Vec<String> {
        let mut rows = Vec::new();
        for reading in &self.0 {
            wrap(&mut rows, &reading.line(), width);
        }
        rows
    }

    pub(super) fn append(&self, rows: &mut Vec<String>, width: usize) {
        if self.0.is_empty() {
            if let Some(last) = rows.last_mut()
                && last.len() + "  Quota n/a".len() <= width
            {
                last.push_str("  Quota n/a");
            } else {
                wrap(rows, "Quota n/a", width);
            }
        } else {
            rows.extend(self.rows(width));
        }
    }

    // Keep complete percentages on a single line, even if names no longer fit.
    pub(super) fn summary(&self, space: usize) -> String {
        if self.0.is_empty() {
            return match space {
                9.. => "Quota n/a",
                5.. => "Q n/a",
                _ => "",
            }
            .into();
        }
        let full = self
            .0
            .iter()
            .map(Reading::line)
            .collect::<Vec<_>>()
            .join("  ");
        if full.len() <= space {
            return full;
        }
        let mut aged = String::from("Quota");
        let mut named = String::from("Quota");
        let mut short = String::from("Q");
        for r in &self.0 {
            // A stale figure never appears without its age.
            let used = if r.unknown { "?" } else { r.used.as_str() };
            let failed = if r.unknown { "" } else { r.failure() };
            aged.push_str(&format!(" {} {} age {}{failed}", r.window, used, r.age));
            named.push_str(&format!(" {} {}", r.window, r.bare()));
            short.push_str(&format!(" {}", r.bare()));
        }
        let first = format!("Q {}+{}", self.0[0].bare(), self.0.len() - 1);
        for choice in [aged, named, short, first] {
            if choice.len() <= space {
                return choice;
            }
        }
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{Gauge, Snapshot};
    use crate::{Agent, sessions::Quota};

    const NOW: &str = "2026-12-17T12:00:00Z";
    const OBS: &str = "2026-12-17T11:59:55Z";

    fn q(agent: &str, window: &str, used_pct: f64, resets_at: Option<&str>, at: &str) -> Quota {
        Quota {
            agent: agent.into(),
            window: window.into(),
            used_pct,
            resets_at: resets_at.map(Into::into),
            observed_at: at.into(),
            source: "test".into(),
            unavailable_since: None,
            probe_failed_at: None,
        }
    }

    fn gauge(quotas: Vec<Quota>, agent: Agent) -> Gauge {
        Snapshot {
            quotas,
            now: NOW.parse().unwrap(),
            ..super::super::tests::empty_snapshot()
        }
        .quota(agent)
    }

    fn two_readings() -> Gauge {
        gauge(
            vec![
                q("Codex", "primary", 12.5, Some("2026-12-17T14:00:00Z"), OBS),
                q("Codex", "secondary", 42.0, None, "2026-12-17T09:00:00Z"),
            ],
            Agent::Codex,
        )
    }

    #[test]
    fn a_stale_reading_shows_unknown_with_its_age_never_as_current() {
        let mut stale = q("Grok", "weekly", 26.11, Some("2026-12-20T00:00:00Z"), OBS);
        stale.unavailable_since = Some(NOW.into());
        let g = gauge(vec![stale], Agent::Grok);
        assert_eq!(g.rows(80), ["Quota weekly unknown  last 26.11% age 5s"]);
        assert_eq!(g.summary(22), "Quota weekly ? age 5s");
        assert_eq!(g.summary(6), "Q ?");
    }

    #[test]
    fn a_reading_with_a_later_failed_probe_shows_only_with_its_age() {
        let mut old = q(
            "Grok",
            "weekly",
            3.001950162513543,
            Some("2026-12-20T00:00:00Z"),
            OBS,
        );
        old.probe_failed_at = Some(NOW.into());
        let g = gauge(vec![old], Agent::Grok);
        let full = "Quota weekly 3%  reset 2026-12-20 00:00Z  age 5s probe failed";
        assert_eq!(g.rows(80), [full]);
        assert_eq!(g.summary(40), "Quota weekly 3% age 5s probe failed");
        assert_eq!(g.summary(34), "Quota weekly ?");
        assert_eq!(g.summary(6), "Q ?");
    }

    #[test]
    fn rows_keep_valid_readings_for_the_agent_in_input_order() {
        let g = gauge(
            vec![
                q("Codex", "primary", 12.5, Some("2026-12-17T14:00:00Z"), OBS),
                q("Grok", "weekly", 81.0, None, OBS),
                q("Codex", "secondary", 42.0, None, "2026-12-17T09:00:00Z"),
            ],
            Agent::Codex,
        );
        assert_eq!(
            g.rows(80),
            [
                "Quota primary 12.5%  reset 2026-12-17 14:00Z  age 5s",
                "Quota secondary 42%  reset n/a  age 3h00m",
            ]
        );
    }

    #[test]
    fn agent_names_match_case_insensitively_and_others_are_excluded() {
        let quotas = || {
            vec![
                q("codex", "primary", 1.0, None, OBS),
                q("Nobody", "primary", 2.0, None, OBS),
            ]
        };
        assert_eq!(
            gauge(quotas(), Agent::Codex).rows(80),
            ["Quota primary 1%  reset n/a  age 5s"]
        );
        assert!(gauge(quotas(), Agent::Grok).rows(80).is_empty());
    }

    #[test]
    fn invalid_readings_are_dropped_and_range_edges_are_kept() {
        let g = gauge(
            vec![
                q("Codex", "edge-low", 0.0, None, OBS),
                q("Codex", "edge-high", 100.0, None, OBS),
                q("Codex", "", 50.0, None, OBS),
                q("Codex", "below", -0.5, None, OBS),
                q("Codex", "above", 100.5, None, OBS),
                q("Codex", "nan", f64::NAN, None, OBS),
                q("Codex", "inf", f64::INFINITY, None, OBS),
                q("Codex", "no-time", 40.0, None, "yesterday"),
            ],
            Agent::Codex,
        );
        assert_eq!(
            g.rows(80),
            [
                "Quota edge-low 0%  reset n/a  age 5s",
                "Quota edge-high 100%  reset n/a  age 5s",
            ]
        );
    }

    #[test]
    fn negative_zero_reads_as_zero_percent() {
        let g = gauge(vec![q("Codex", "neg-zero", -0.0, None, OBS)], Agent::Codex);
        assert_eq!(g.rows(80), ["Quota neg-zero 0%  reset n/a  age 5s"]);
    }

    #[test]
    fn window_names_are_ascii_and_capped_at_32_chars() {
        let long = "w".repeat(40);
        let g = gauge(
            vec![
                q("Codex", "tab\tname", 1.0, None, OBS),
                q("Codex", "caf\u{e9}", 2.0, None, OBS),
                q("Codex", &long, 3.0, None, OBS),
            ],
            Agent::Codex,
        );
        let rows = g.rows(200);
        assert_eq!(rows[0], "Quota tab?name 1%  reset n/a  age 5s");
        assert_eq!(rows[1], "Quota caf? 2%  reset n/a  age 5s");
        assert_eq!(
            rows[2],
            format!("Quota {} 3%  reset n/a  age 5s", "w".repeat(32))
        );
    }

    #[test]
    fn reset_times_are_shown_in_utc_or_n_a() {
        let g = gauge(
            vec![
                q(
                    "Codex",
                    "zoned",
                    5.0,
                    Some("2026-12-17T14:00:00+01:00"),
                    OBS,
                ),
                q("Codex", "junk", 6.0, Some("soon"), OBS),
            ],
            Agent::Codex,
        );
        assert_eq!(
            g.rows(80),
            [
                "Quota zoned 5%  reset 2026-12-17 13:00Z  age 5s",
                "Quota junk 6%  reset n/a  age 5s",
            ]
        );
    }

    #[test]
    fn ages_format_seconds_minutes_hours_and_floor_future_at_zero() {
        let g = gauge(
            vec![
                q("Codex", "future", 1.0, None, "2026-12-17T12:00:30Z"),
                q("Codex", "s59", 1.0, None, "2026-12-17T11:59:01Z"),
                q("Codex", "m1", 1.0, None, "2026-12-17T11:59:00Z"),
                q("Codex", "m59", 1.0, None, "2026-12-17T11:00:01Z"),
                q("Codex", "h1", 1.0, None, "2026-12-17T11:00:00Z"),
                q("Codex", "h1m1", 1.0, None, "2026-12-17T10:59:00Z"),
            ],
            Agent::Codex,
        );
        assert_eq!(
            g.rows(200),
            [
                "Quota future 1%  reset n/a  age 0s",
                "Quota s59 1%  reset n/a  age 59s",
                "Quota m1 1%  reset n/a  age 1m00s",
                "Quota m59 1%  reset n/a  age 59m59s",
                "Quota h1 1%  reset n/a  age 1h00m",
                "Quota h1m1 1%  reset n/a  age 1h01m",
            ]
        );
    }

    #[test]
    fn rows_wrap_at_word_boundaries_within_width() {
        let g = gauge(
            vec![q(
                "Codex",
                "primary",
                12.5,
                Some("2026-12-17T14:00:00Z"),
                OBS,
            )],
            Agent::Codex,
        );
        assert_eq!(
            g.rows(20),
            ["Quota primary 12.5%", "reset 2026-12-17", "14:00Z  age 5s"]
        );
    }

    #[test]
    fn summary_drops_detail_in_order_until_it_fits() {
        let g = two_readings();
        let full = "Quota primary 12.5%  reset 2026-12-17 14:00Z  age 5s  \
                    Quota secondary 42%  reset n/a  age 3h00m";
        assert_eq!(g.summary(95), full);
        assert_eq!(
            g.summary(94),
            "Quota primary 12.5% age 5s secondary 42% age 3h00m"
        );
        assert_eq!(
            g.summary(50),
            "Quota primary 12.5% age 5s secondary 42% age 3h00m"
        );
        assert_eq!(g.summary(49), "Quota primary 12.5% secondary 42%");
        assert_eq!(g.summary(33), "Quota primary 12.5% secondary 42%");
        assert_eq!(g.summary(32), "Q 12.5% 42%");
        assert_eq!(g.summary(11), "Q 12.5% 42%");
        assert_eq!(g.summary(10), "Q 12.5%+1");
        assert_eq!(g.summary(8), "");
    }

    #[test]
    fn empty_summary_shrinks_then_disappears() {
        let none = gauge(Vec::new(), Agent::Codex);
        assert_eq!(none.summary(9), "Quota n/a");
        assert_eq!(none.summary(5), "Q n/a");
        assert_eq!(none.summary(4), "");
    }

    #[test]
    fn append_without_readings_joins_the_last_row_only_when_it_fits() {
        let none = gauge(Vec::new(), Agent::Codex);

        let mut rows = vec!["frame".to_string()];
        none.append(&mut rows, 80);
        assert_eq!(rows, ["frame  Quota n/a"]);

        let mut rows = vec!["a".repeat(69)];
        none.append(&mut rows, 80);
        assert_eq!(rows, [format!("{}  Quota n/a", "a".repeat(69))]);

        let mut rows = vec!["a".repeat(69)];
        none.append(&mut rows, 79);
        assert_eq!(rows, ["a".repeat(69), "Quota n/a".to_string()]);

        let mut rows = Vec::new();
        none.append(&mut rows, 5);
        assert_eq!(rows, ["Quota", "n/a"]);
    }

    #[test]
    fn append_with_readings_adds_their_rows() {
        let g = gauge(vec![q("Codex", "primary", 12.5, None, OBS)], Agent::Codex);
        let mut rows = vec!["frame".to_string()];
        g.append(&mut rows, 80);
        assert_eq!(rows, ["frame", "Quota primary 12.5%  reset n/a  age 5s"]);
    }
}
