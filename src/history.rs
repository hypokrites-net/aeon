// SPDX-License-Identifier: BSD-3-Clause
//! Daily UTC history. All completed attempts contribute to cost.
pub(crate) mod storage;
use crate::{git::Counts, ledger::Ledger};
use chrono::{DateTime, NaiveDate};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub use storage::execute;

#[derive(Default)]
struct Bucket<'a> {
    runs: usize,
    tasks: BTreeSet<&'a str>,
    missing_task: bool,
    spend: f64,
    missing_spend: bool,
    quota: Option<f64>,
    input: u128,
    output: u128,
    missing_tokens: bool,
}

pub(crate) fn amount(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| *x >= 0.0 && x.is_finite())
}

fn day(v: &Value) -> Option<NaiveDate> {
    Some(
        DateTime::parse_from_rfc3339(v.as_str()?)
            .ok()?
            .naive_utc()
            .date(),
    )
}

pub(crate) fn ratio(total: Option<f64>, divisor: f64) -> Option<f64> {
    total
        .filter(|_| divisor > 0.)
        .map(|n| n / divisor)
        .filter(|n| n.is_finite())
}

fn crossed(limit: &Value, value: Option<f64>) -> Option<bool> {
    let cap = amount(limit)?;
    Some(value? >= cap)
}

/// Inclusive date range. A missing day in git means unknown coverage.
/// Rates and daily caps are keyed by agent, market standard USD by date.
pub fn aggregate(
    ledger: &Ledger,
    git: &BTreeMap<NaiveDate, Counts>,
    rates: &Value,
    market: &BTreeMap<NaiveDate, f64>,
    first: NaiveDate,
    last: NaiveDate,
) -> BTreeMap<NaiveDate, Vec<Value>> {
    let mut buckets = BTreeMap::<(NaiveDate, &str), Bucket>::new();
    let mut costs = BTreeMap::new();
    for (agent, events) in &ledger.balances {
        for e in events {
            if let Some(id) = e["run_id"].as_str()
                && e.get("cost_usd").is_some()
            {
                costs.insert((agent.as_str(), id), amount(&e["cost_usd"]));
            }
        }
    }
    for (id, run) in &ledger.runs {
        // A landing counts on the day it landed, as in records.db.
        let outcome = run.get("outcome");
        if let Some(o) = outcome.filter(|o| o["result"] == "landed") {
            let stage = |s: &str| run.get(s).unwrap_or(&Value::Null);
            let of = |key: &str| {
                ["end", "start", "outcome"]
                    .iter()
                    .find_map(|s| stage(s)[key].as_str())
            };
            if let (Some(date), Some(agent)) = (
                day(&o["ts"]).or_else(|| day(&stage("end")["ts"])),
                of("agent"),
            ) && (first..=last).contains(&date)
            {
                let b = buckets.entry((date, agent)).or_default();
                match of("task").filter(|s| !s.trim().is_empty()) {
                    Some(task) => {
                        b.tasks.insert(task);
                    }
                    None => b.missing_task = true,
                }
            }
        }
        let Some(end) = run.get("end") else { continue };
        let field = |key: &str| {
            end[key]
                .as_str()
                .or_else(|| run.get("start")?[key].as_str())
        };
        let (Some(date), Some(agent)) = (day(&end["ts"]), field("agent")) else {
            continue;
        };
        if !(first..=last).contains(&date) {
            continue;
        }
        let b = buckets.entry((date, agent)).or_default();
        b.runs += 1;
        let cost = match end.get("cost_usd") {
            Some(v) => amount(v),
            None => costs.get(&(agent, id.as_str())).copied().flatten(),
        };
        if let Some(n) = cost {
            b.spend += n
        } else {
            b.missing_spend = true
        }
        if let (Some(i), Some(o)) = (end["tokens"]["in"].as_u64(), end["tokens"]["out"].as_u64()) {
            b.input += i as u128;
            b.output += o as u128;
        } else {
            b.missing_tokens = true
        }
    }
    for (pool, events) in &ledger.probes {
        if pool.window != "weekly" || pool.resets_at.is_none() {
            continue;
        }
        for pair in events.windows(2) {
            let observed = |v: &Value| day(&v["observed_at"]).or_else(|| day(&v["ts"]));
            let Some(date) = observed(&pair[1]) else {
                continue;
            };
            if !(first..=last).contains(&date) || observed(&pair[0]).is_none() {
                continue;
            }
            let (Some(a), Some(b)) = (amount(&pair[0]["used_pct"]), amount(&pair[1]["used_pct"]))
            else {
                continue;
            };
            if a <= b && b <= 100. {
                *buckets
                    .entry((date, &pool.agent))
                    .or_default()
                    .quota
                    .get_or_insert(0.) += b - a;
            }
        }
    }
    for (date, counts) in git {
        if (first..=last).contains(date) {
            for agent in counts.by_agent.keys() {
                buckets.entry((*date, agent)).or_default();
            }
        }
    }
    let mut days = BTreeMap::<_, Vec<_>>::new();
    for ((date, agent), b) in buckets {
        let rate = crate::names::rate(rates, agent);
        let known = rate.as_object().is_some_and(|o| !o.is_empty());
        let plan = rate["billing"] == "plan";
        let cost = if !known {
            None
        } else if plan {
            amount(&rate["monthly_usd"])
                .zip(b.quota)
                .map(|(price, q)| price * (12. / 52.) * (q / 100.))
        } else {
            (b.runs > 0 && !b.missing_spend).then_some(b.spend)
        }
        .filter(|n| n.is_finite());
        let tasks = (!b.missing_task).then_some(b.tasks.len());
        let lines = git
            .get(&date)
            .map(|c| c.by_agent.get(agent).copied().unwrap_or_default());
        let standard = market
            .get(&date)
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.);
        // Even partial spend can establish a crossing, never an all-clear.
        let spend_cap = if !plan && b.missing_spend {
            crossed(&rate["spend_cap_usd"], Some(b.spend)).filter(|v| *v)
        } else {
            crossed(&rate["spend_cap_usd"], cost)
        };
        let tokens = (b.input + b.output) as f64;
        let equivalent = ratio(cost, tokens)
            .filter(|_| !b.missing_tokens)
            .map(|n| n * 2e6);
        days.entry(date).or_default().push(json!({
            "agent":agent,"runs":b.runs,"landed_tasks":tasks,
            "added":lines.map(|l|l.added),"removed":lines.map(|l|l.removed),
            "quota_points":b.quota,"cost_usd":cost,
            "usd_per_landed_task":tasks.and_then(|n|ratio(cost,n as f64)),
            "usd_per_landed_line":lines.and_then(|l|ratio(cost,l.added as f64+l.removed as f64)),
            "spend_cap_reached":spend_cap,
            "quota_cap_reached":crossed(&rate["quota_cap_points"],b.quota),
            "market_standard_usd":standard,"usd_per_2m_tokens":equivalent,
            "multiple_of_market":standard.and_then(|n|ratio(equivalent,n))
        }));
    }
    days
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn amount_accepts_positive_and_zero() {
        assert_eq!(amount(&json!(5.5)), Some(5.5));
        assert_eq!(amount(&json!(0.0)), Some(0.0));
    }

    #[test]
    fn amount_rejects_negative() {
        assert_eq!(amount(&json!(-0.1)), None);
    }

    #[test]
    fn amount_rejects_non_numbers() {
        assert_eq!(amount(&json!("5")), None);
        assert_eq!(amount(&Value::Null), None);
    }

    #[test]
    fn day_converts_offset_to_utc_date() {
        let stamp = json!("2026-12-16T01:00:00+05:00");
        assert_eq!(day(&stamp), Some(date(2026, 12, 15)));
    }

    #[test]
    fn day_accepts_utc_suffix() {
        let stamp = json!("2026-12-16T01:00:00Z");
        assert_eq!(day(&stamp), Some(date(2026, 12, 16)));
    }

    #[test]
    fn day_rejects_garbage_and_non_strings() {
        assert_eq!(day(&json!("not a timestamp")), None);
        assert_eq!(day(&json!(42)), None);
    }

    #[test]
    fn ratio_divides_total_by_divisor() {
        assert_eq!(ratio(Some(10.0), 4.0), Some(2.5));
    }

    #[test]
    fn ratio_rejects_zero_and_negative_divisor() {
        assert_eq!(ratio(Some(10.0), 0.0), None);
        assert_eq!(ratio(Some(10.0), -1.0), None);
    }

    #[test]
    fn ratio_rejects_missing_total() {
        assert_eq!(ratio(None, 4.0), None);
    }

    #[test]
    fn ratio_rejects_non_finite_result() {
        assert_eq!(ratio(Some(f64::INFINITY), 1.0), None);
    }

    #[test]
    fn crossed_flags_value_at_or_above_cap() {
        assert_eq!(crossed(&json!(5.0), Some(5.0)), Some(true));
        assert_eq!(crossed(&json!(5.0), Some(6.0)), Some(true));
    }

    #[test]
    fn crossed_passes_value_below_cap() {
        assert_eq!(crossed(&json!(5.0), Some(4.9)), Some(false));
    }

    #[test]
    fn crossed_rejects_missing_value() {
        assert_eq!(crossed(&json!(5.0), None), None);
    }

    #[test]
    fn crossed_rejects_negative_or_non_numeric_cap() {
        assert_eq!(crossed(&json!(-1.0), Some(0.0)), None);
        assert_eq!(crossed(&json!("5"), Some(5.0)), None);
    }
}
