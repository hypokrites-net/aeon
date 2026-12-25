// SPDX-License-Identifier: BSD-3-Clause
//! A single as-of view for the live table and hourly report. OpenRouter
//! credits measure the account, while charges identify individual clients.
use super::metered;
use crate::names::agent_name;
use crate::{
    history::amount,
    ledger::Ledger,
    report::hourly::{is_retired, when},
    target::{self, Standing},
};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

type Time = DateTime<Utc>;

#[derive(Default, Serialize, Clone)]
pub(crate) struct Usage {
    pub balance_usd: Option<f64>,
    pub balance_pct: Option<f64>,
    pub usd_per_day: Option<f64>,
    pub pace: &'static str,
    pub eta: Option<String>,
    pub models: BTreeMap<String, Model>,
    /// Where it is to be by a date, when somebody said so ([`crate::target`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Standing>,
    /// When the window of the last good reading ended, or the newest probe
    /// failed with no good reading at all: usage is then unknown and
    /// `last_good` says how old the old figure is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_good: Option<String>,
    /// When the newest probe failed after the last good reading. Until its
    /// window ends that reading stays in use, and [`Usage::note`] says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_failed_at: Option<String>,
    /// When the reading in use was taken.
    #[serde(skip)]
    pub read_at: Option<Time>,
    /// That reading, or the last one, came by itself with the agent's work,
    /// not by hand.
    #[serde(skip)]
    pub automatic: bool,
    /// It is from a file that changes only while the agent works.
    #[serde(skip)]
    pub last_run: bool,
    /// How much of the money last paid in is left, from 0 to 1.
    #[serde(skip)]
    pub left_share: Option<f64>,
    #[serde(skip)]
    probe: Option<f64>,
    #[serde(skip)]
    pub reset: Option<Time>,
    #[serde(skip)]
    spent: Option<f64>,
}

#[derive(Default, Serialize, Clone)]
pub(crate) struct Model {
    pub spent_usd: Option<f64>,
    pub used_pct: Option<f64>,
    pub usd_per_day: Option<f64>,
    pub pace: &'static str,
    #[serde(skip)]
    pub runs: Vec<String>,
}

impl Usage {
    /// Say when the good figure was read and, `since` it stopped being the
    /// current one, keep it as the last good one only.
    fn observe(&mut self, since: Option<Time>, good: Option<(Time, String)>, now: Time) {
        self.unavailable_since = since.map(|t| t.to_rfc3339());
        if since.is_none() {
            self.read_at = good.map(|(at, _)| at);
        } else {
            self.last_good = good.map(|(at, figure)| {
                format!("{figure}, {} ago at {}", age(now - at), at.to_rfc3339())
            });
        }
    }
    /// How old the reading in use is: once that is over 20 minutes, or at any
    /// age when a later probe failed.
    pub fn note(&self, now: Time) -> Option<String> {
        let old = now - self.read_at?;
        let read = match self.last_run {
            true => format!("last run {} ago", age(old)),
            false => format!("read {} ago", age(old)),
        };
        if self.probe_failed_at.is_some() {
            return Some(format!("{read}, probe failed"));
        }
        (old > Duration::minutes(20)).then_some(read)
    }
    /// What is left of the plan now at an even pace to the end of the window
    /// or, before that, to the target.
    pub fn even(&self, now: Time) -> Option<f64> {
        let reset = self.reset?;
        Some(match &self.target {
            Some(t) => 1. - line(reset - Duration::weeks(1), now, t) / 100.,
            None => days(now, reset) / 7.,
        })
        .map(|even| even.clamp(0., 1.))
    }
    pub fn balance(&self) -> String {
        if self.unavailable_since.is_some() {
            match &self.last_good {
                Some(last) => format!("unknown (last good {last})"),
                None => "unknown".into(),
            }
        } else if let Some(usd) = self.balance_usd {
            format!("${usd:.2}")
        } else if let Some(pct) = self.balance_pct {
            format!("{}%", (pct * 10.).round() / 10.)
        } else {
            "unknown".into()
        }
    }
    pub fn daily(&self) -> String {
        self.usd_per_day
            .map_or_else(|| "unknown".into(), |v| format!("${v:.2}/day"))
    }
}

impl Model {
    pub fn spend(&self) -> String {
        match (self.spent_usd, self.used_pct) {
            (Some(v), Some(p)) => format!("${v:.2} {p:.1}%"),
            (Some(v), _) => format!("${v:.2}"),
            (_, Some(p)) => format!("{p:.1}%"),
            _ => "–".into(),
        }
    }
    pub fn daily(&self) -> String {
        self.usd_per_day
            .map_or_else(|| "–".into(), |v| format!("${v:.2}/day"))
    }
}

fn days(start: Time, now: Time) -> f64 {
    (now - start).num_milliseconds() as f64 / 86_400_000.
}

/// The percent to have used by `now`, on a straight line from the start of the
/// period to the target.
fn line(start: Time, now: Time, target: &Standing) -> f64 {
    let whole = days(start, target.ends_effective);
    let part = if whole > 0. {
        days(start, now) / whole
    } else {
        1.
    };
    target.used * part.clamp(0., 1.)
}

fn daily(cost: Option<f64>, elapsed: Option<f64>) -> Option<f64> {
    let rate = cost? / elapsed?.max(1. / 24.);
    rate.is_finite().then_some(rate)
}

fn pace(used: Option<f64>, target: Option<f64>) -> &'static str {
    match used.zip(target).map(|(u, t)| u - t) {
        None => "unknown",
        Some(gap) if gap > 5. => "ahead",
        Some(gap) if gap < -5. => "behind",
        _ => "on time",
    }
}

#[derive(Default)]
struct Account {
    opening: Option<(Time, f64)>,
    balance: Option<(Time, f64)>,
    /// The newest failed probe of the account.
    failed: Option<Time>,
}

/// Whether a balance was read after money was paid in: what is spent counts
/// anew from there.
pub(crate) fn paid_in(balance: &Value) -> bool {
    let note = balance["note"].as_str().unwrap_or("").to_ascii_lowercase();
    note.starts_with("opening") || note.starts_with("deposit")
}

impl Account {
    fn observe(&mut self, at: Time, event: &Value) {
        let Some(value) = event["usd_remaining"].as_f64() else {
            return;
        };
        if paid_in(event) && self.opening.is_none_or(|(prev, _)| at >= prev) {
            self.opening = Some((at, value.max(0.)));
        }
        if self.balance.is_none_or(|(prev, _)| at >= prev) {
            self.balance = Some((at, value.max(0.)));
        }
    }

    /// The dollars left. They have no reset: the last reading stays, marked
    /// when a later probe failed.
    fn fill(&self, row: &mut Usage, now: Time) {
        let failed = self
            .failed
            .filter(|f| self.balance.is_none_or(|(at, _)| *f > at));
        let since = failed.filter(|_| self.balance.is_none());
        row.probe_failed_at = failed.map(|t| t.to_rfc3339());
        let left = self
            .balance
            .map(|(at, usd)| (at, format!("${usd:.2} left")));
        row.observe(since, left, now);
        if since.is_none() {
            row.balance_usd = self.balance.map(|(_, usd)| usd);
            let paid = self.opening.map(|(_, usd)| usd).filter(|usd| *usd > 0.);
            let share = |(left, paid): (f64, f64)| (left / paid).clamp(0., 1.);
            row.left_share = row.balance_usd.zip(paid).map(share);
        }
    }

    fn spend(&self, charges: f64) -> Option<f64> {
        let (start, budget) = self.opening?;
        let (seen, balance) = self.balance?;
        // With only an opening observation, later run charges still measure
        // spend. Never synthesize a new credits reading from those charges.
        Some(if seen == start {
            charges
        } else {
            (budget - balance).max(0.)
        })
    }

    /// When all is spent at this rate, or as much as the target says.
    fn eta(&self, now: Time, spent: Option<f64>, target: Option<&Standing>) -> Option<String> {
        let (start, paid) = self.opening?;
        let (_, balance) = self.balance?;
        let kept = target.map_or(0., |t| paid * (1. - t.used / 100.));
        let balance = (balance - kept).max(0.);
        let rate = daily(spent, Some(days(start, now)))?;
        if rate == 0. {
            return Some("no spend yet".into());
        }
        let seconds = balance / rate * 86400.;
        let date = now.checked_add_signed(Duration::try_seconds(seconds.round() as i64)?)?;
        Some(format!("ETA {}", date.format("%a %-d %b")))
    }
}

fn add(total: &mut Option<f64>, value: Option<f64>) {
    if let Some(v) = value {
        *total = Some(total.unwrap_or_default() + v);
    }
}

fn text<'a>(run: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    ["end", "progress", "start"].into_iter().find_map(|stage| {
        run.get(stage)?[field]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
    })
}

fn model_label(run: &Map<String, Value>) -> String {
    let model = text(run, "model")
        .and_then(|s| s.rsplit('/').next())
        .unwrap_or("");
    if model.is_empty() {
        return "·?".into();
    }
    let version = text(run, "model_version").filter(|v| !model.ends_with(v));
    let effort = text(run, "effort").unwrap_or("?");
    match version {
        Some(v) => format!("{model}·{v}·{effort}"),
        None => format!("{model}·{effort}"),
    }
}

fn quota_used(end: &Value) -> Option<f64> {
    if end["window"].as_str().is_some_and(|w| w != "weekly") {
        return None;
    }
    amount(&end["quota_pct"])
        .or_else(|| amount(&end["points"]))
        .or_else(|| {
            let delta = amount(&end["quota_after_pct"])? - amount(&end["quota_before_pct"])?;
            (delta >= 0.).then_some(delta)
        })
}

type Rows = BTreeMap<String, Usage>;
type Charge = (Time, String, f64);

// Multiple events can carry the same run's cost. Keep the latest charge
// by ID, and treat unlinked events as independent measurements.
fn credits<'a>(
    ledger: &'a Ledger,
    now: Time,
    rows: &mut Rows,
) -> (Account, BTreeMap<&'a str, Charge>, Vec<Charge>) {
    let mut unlinked = Vec::new();
    let mut account = Account::default();
    let mut charges = BTreeMap::new();
    for (name, events) in &ledger.balances {
        let name = agent_name(name);
        if !metered(&name) {
            continue;
        }
        for event in events {
            let Some(at) = when(event).filter(|t| *t <= now) else {
                continue;
            };
            account.observe(at, event);
            if name != "OpenRouter" {
                rows.entry(name.clone()).or_default();
            }
            if let Some(cost) = amount(&event["cost_usd"]) {
                let charge = (at, name.clone(), cost);
                if let Some(id) = event["run_id"].as_str().filter(|s| !s.is_empty()) {
                    if charges.get(id).is_none_or(|c: &Charge| at >= c.0) {
                        charges.insert(id, charge);
                    }
                } else {
                    unlinked.push(charge);
                }
            }
        }
    }
    account.failed = crate::ledger::newest::newest(ledger, now)
        .into_iter()
        .filter(|((agent, _), _)| metered(agent))
        .filter_map(|(_, row)| row.failed)
        .max();
    (account, charges, unlinked)
}

fn subscriptions(ledger: &Ledger, now: Time, rows: &mut Rows) {
    for ((agent, window), newest) in crate::ledger::newest::newest(ledger, now) {
        if window != "weekly" || metered(&agent) {
            continue;
        }
        let row = rows.entry(agent).or_default();
        let since = newest.unknown_since();
        let good = newest.good.as_ref();
        row.probe_failed_at = newest.failed.map(|t| t.to_rfc3339());
        let source = good.map_or("", |g| g.source.as_str());
        row.automatic = matches!(source, crate::store::statusline::SOURCE | "claude-stream");
        row.last_run = matches!(source, "rollout.rate_limits" | "session");
        row.reset = good.and_then(|g| g.reset).filter(|t| *t > now);
        let used = good.map(|g| (g.at, format!("{}% used", (g.used_pct * 10.).round() / 10.)));
        row.observe(since, used, now);
        if since.is_none() {
            row.probe = good.map(|g| g.used_pct);
        }
    }
}

/// A percentage for a line of text; the stores and JSON keep it whole.
pub(crate) fn percent(p: f64) -> f64 {
    (p * 100.).round() / 100.
}

/// How old something is, and 0 when the clock is behind it.
pub(crate) fn age(old: Duration) -> String {
    crate::words::largest(old.to_std().unwrap_or_default())
}

pub(crate) fn rows(ledger: &Ledger, now: Time) -> Rows {
    rows_without(ledger, now, &super::retired())
}

/// [`rows`] without those of the `retired` agents.
pub(crate) fn rows_without(ledger: &Ledger, now: Time, retired: &[&str]) -> Rows {
    let mut rows = Rows::new();
    subscriptions(ledger, now, &mut rows);
    let (account, mut charges, unlinked) = credits(ledger, now, &mut rows);
    let opening = account.opening.map(|(t, _)| t);
    for (id, run) in &ledger.runs {
        let start = run.get("start").and_then(when);
        let end = run.get("end").unwrap_or(&Value::Null);
        let Some(at) = when(end).or(start).filter(|t| *t <= now) else {
            continue;
        };
        let Some(agent) = text(run, "agent") else {
            continue;
        };
        let name = agent_name(agent);
        let paid = metered(&name);
        let since = if paid {
            opening
        } else {
            rows.get(&name)
                .and_then(|r| r.reset)
                .map(|t| t - Duration::weeks(1))
        };
        let live = start.is_some()
            && end.is_null()
            && !run.contains_key("outcome")
            && !run.contains_key("verdict");
        let charge = charges.remove(id.as_str());
        let in_period =
            charge.as_ref().map_or(at, |c| c.0) >= since.unwrap_or(now - Duration::weeks(1));
        if !live && !in_period {
            continue;
        }
        let row = rows.entry(name).or_default();
        let cost = in_period
            .then(|| {
                amount(&end["cost_usd"])
                    .or(charge.map(|(_, _, cost)| cost))
                    .or_else(|| amount(&end["usd"]))
                    .or_else(|| amount(&run.get("progress")?["cost_usd"]))
            })
            .flatten();
        add(&mut row.spent, cost);
        let label = model_label(run);
        if (!live && text(run, "model").is_none())
            || end["retired"] == true
            || run.get("start").is_some_and(|s| s["retired"] == true)
            || is_retired(label.split('·').next().unwrap_or(""), retired)
        {
            continue;
        }
        let model = row.models.entry(label).or_default();
        add(&mut model.spent_usd, cost);
        if !paid {
            add(&mut model.used_pct, quota_used(end));
        }
        if live {
            model.runs.push(id.clone());
        }
    }
    for (at, name, cost) in charges.into_values().chain(unlinked) {
        if opening.is_some_and(|t| at >= t) {
            add(&mut rows.entry(name).or_default().spent, Some(cost));
        }
    }
    let targets = target::holding(ledger, now);
    for (name, row) in &mut rows {
        // Money at OpenRouter is one account for all who are paid from it.
        let account = || targets.get("OpenRouter").filter(|_| metered(name));
        row.target = targets.get(name).or_else(account).cloned();
    }
    compute_rates(&mut rows, &account, now, retired);
    rows
}

/// The OpenRouter account itself, which [`rows`] leaves out: its newest
/// recorded credits.
pub(crate) fn router(ledger: &Ledger, now: Time) -> Option<Usage> {
    let (account, ..) = credits(ledger, now, &mut Rows::new());
    account.balance.map(|(t, _)| t).or(account.failed)?;
    let mut row = Usage::default();
    account.fill(&mut row, now);
    row.target = target::holding(ledger, now).remove("OpenRouter");
    Some(row)
}

fn compute_rates(rows: &mut Rows, account: &Account, now: Time, retired: &[&str]) {
    let opening = account.opening.map(|(t, _)| t);
    let total = rows
        .iter()
        .filter(|(a, _)| metered(a))
        .filter_map(|(_, r)| r.spent)
        .sum();
    let spent = account.spend(total);
    rows.retain(|name, _| name != "OpenRouter" && !is_retired(name, retired));
    let single = rows.keys().filter(|a| metered(a)).count() == 1;
    for (name, row) in rows {
        let paid = metered(name);
        let start = if paid {
            opening
        } else {
            row.reset.map(|t| t - Duration::weeks(1))
        };
        let elapsed = start.map(|t| days(t, now));
        let target = start.zip(elapsed).map(|(start, d)| match &row.target {
            Some(target) => line(start, now, target),
            None if paid => 10. * d,
            None => 98. * d / 7.,
        });
        let share = |cost: Option<f64>| {
            let (_, budget) = account.opening?;
            (budget > 0.).then_some(100. * cost? / budget)
        };
        if paid {
            account.fill(row, now);
            let cost = row.spent.or(spent.filter(|v| single || *v == 0.));
            row.usd_per_day = daily(cost, elapsed);
            // The pace stands with the reading: unknown when that is.
            let current = row.unavailable_since.is_none();
            let eta = account.eta(now, spent, row.target.as_ref());
            row.eta = eta.filter(|_| current);
            row.pace = pace(share(cost).filter(|_| current), target);
        } else {
            let used = row.probe;
            row.balance_pct = used.map(|v| 100. - v);
            row.pace = pace(used, target);
        }
        for model in row.models.values_mut() {
            model.usd_per_day = daily(model.spent_usd, elapsed);
            let used = if paid {
                share(model.spent_usd)
            } else {
                model.used_pct
            };
            model.pace = if used.is_some() {
                pace(used, target)
            } else {
                "–"
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::hourly::parse_time;

    fn time(s: &str) -> Time {
        parse_time(s).unwrap()
    }

    fn read(input: &str) -> BTreeMap<String, Usage> {
        rows(
            &crate::ledger::read(input.as_bytes()).unwrap(),
            parse_time("2026-12-17T12:00:00Z").unwrap(),
        )
    }

    #[test]
    fn a_figure_shows_its_age_after_twenty_minutes_and_how_it_came() {
        let row = |source: &str, at: &str| {
            let line = format!(
                r#"{{"event":"probe","agent":"Claude","window":"weekly","used_pct":40,"resets_at":"2026-12-20T00:00:00Z","ts":"{at}","source":"{source}"}}"#
            );
            let row = read(&line).remove("Claude").unwrap();
            (row.note(time("2026-12-17T12:00:00Z")), row.automatic)
        };
        assert_eq!(row("record", "2026-12-17T11:40:00Z"), (None, false));
        let read = |s: &str| Some(s.to_owned());
        assert_eq!(
            row("record", "2026-12-17T11:39:00Z"),
            (read("read 21m ago"), false)
        );
        assert_eq!(
            row("claude-code", "2026-12-17T11:39:00Z"),
            (read("read 21m ago"), true)
        );
        assert!(row("claude-stream", "2026-12-17T11:39:00Z").1);
        // Codex writes its file only while it works.
        assert_eq!(
            row("rollout.rate_limits", "2026-12-17T11:39:00Z"),
            (read("last run 21m ago"), false)
        );
    }

    #[test]
    fn account_readings_without_charges_and_zero_or_missing_balance() {
        let opening = r#"{"event":"balance","agent":"DeepSeek-OR","usd_remaining":51,"note":"Opening","ts":"2026-12-14T00:00:00Z"}"#;
        let none = read(opening);
        assert_eq!(none["DeepSeek-OR"].eta.as_deref(), Some("no spend yet"));
        let rows = read(&format!(
            r#"{opening}
{{"event":"balance","agent":"DeepSeek-OR","usd_remaining":44,"ts":"2026-12-17T11:59:59Z"}}"#
        ));
        let row = &rows["DeepSeek-OR"];
        assert_eq!(row.balance(), "$44.00");
        assert_eq!(row.daily(), "$2.00/day");
        assert_eq!(row.eta.as_deref(), Some("ETA Fri 8 Jan"));
        let missing = read(
            r#"{"event":"balance","agent":"DeepSeek-OR","cost_usd":7,"ts":"2026-12-17T11:00:00Z"}"#,
        );
        let row = &missing["DeepSeek-OR"];
        assert_eq!(
            (row.balance(), row.daily(), row.pace, row.eta.as_deref()),
            ("unknown".into(), "unknown".into(), "unknown", None)
        );
    }

    #[test]
    fn new_deposit_restarts_spend_and_first_hour_is_bounded() {
        let rows = read(
            r#"{"event":"balance","agent":"DeepSeek-OR","usd_remaining":500,"note":"Opening","ts":"2026-12-01T12:00:00Z"}
{"event":"balance","agent":"DeepSeek-OR","cost_usd":200,"ts":"2026-12-16T11:00:00Z"}
{"event":"balance","agent":"OpenRouter","usd_remaining":1,"note":"deposit","ts":"2026-12-17T11:45:00Z"}
{"event":"balance","agent":"DeepSeek-OR","usd_remaining":-1,"cost_usd":1,"ts":"2026-12-17T11:59:59Z"}"#,
        );
        let row = &rows["DeepSeek-OR"];
        assert_eq!(row.daily(), "$24.00/day");
        assert_eq!(row.balance(), "$0.00");
        assert_eq!(row.eta.as_deref(), Some("ETA Thu 17 Dec"));
    }

    #[test]
    fn a_run_costs_what_its_corrected_end_says_not_its_balance() {
        let rows = read(
            r#"{"event":"balance","agent":"GLM-OR","usd_remaining":60,"note":"opening","ts":"2026-12-16T12:00:00Z"}
{"event":"end","run_id":"r","agent":"GLM-OR","cost_usd":7,"ts":"2026-12-17T11:00:00Z"}
{"event":"balance","run_id":"r","agent":"GLM-OR","cost_usd":7,"ts":"2026-12-17T11:01:00Z"}
{"event":"correction","run_id":"r","cost_usd":9}"#,
        );
        assert_eq!(rows["GLM-OR"].daily(), "$9.00/day");
    }

    #[test]
    fn only_agents_marked_as_retired_are_left_out() {
        let input = r#"{"event":"balance","agent":"nemotron","usd_remaining":60,"note":"opening","ts":"2026-12-16T12:00:00Z"}
{"event":"balance","agent":"GLM-OR","cost_usd":2,"ts":"2026-12-17T11:00:00Z"}"#;
        let ledger = crate::ledger::read(input.as_bytes()).unwrap();
        let names = |retired: &[&str]| {
            let rows = rows_without(&ledger, time("2026-12-17T12:00:00Z"), retired);
            rows.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(names(&[]), ["GLM-OR", "Nemotron-OR"]);
        assert_eq!(names(&["Nemotron-OR"]), ["GLM-OR"]);
    }

    #[test]
    fn money_has_the_share_that_is_left_of_the_last_payment() {
        let left = |usd: f64| {
            let lines = format!(
                r#"{{"event":"balance","agent":"DeepSeek-OR","note":"opening","usd_remaining":50,"ts":"2026-12-16T12:00:00Z"}}
{{"event":"balance","agent":"DeepSeek-OR","usd_remaining":{usd},"ts":"2026-12-17T09:00:00Z"}}"#
            );
            read(&lines)["DeepSeek-OR"].left_share
        };
        assert_eq!(left(42.), Some(0.84));
        assert_eq!((left(0.), left(60.)), (Some(0.), Some(1.)));
        let unpaid = read(
            r#"{"event":"balance","agent":"DeepSeek-OR","usd_remaining":42,"ts":"2026-12-17T09:00:00Z"}"#,
        );
        assert_eq!(unpaid["DeepSeek-OR"].left_share, None);
    }

    #[test]
    fn five_point_band_is_inclusive_for_both_lines() {
        let rows = read(
            r#"{"event":"balance","agent":"OpenRouter","note":"opening","usd_remaining":100,"ts":"2026-12-16T12:00:00Z"}
{"event":"balance","agent":"GLM-OR","cost_usd":5,"ts":"2026-12-17T09:00:00Z"}
{"event":"balance","agent":"DeepSeek-OR","cost_usd":15.1,"ts":"2026-12-17T09:00:00Z"}
{"event":"balance","agent":"Ember-OR","cost_usd":4.9,"ts":"2026-12-17T09:00:00Z"}
{"event":"probe","agent":"Codex","ts":"2026-12-17T11:59:00Z","window":"weekly","resets_at":"2026-12-21T00:00:00Z","used_pct":54}
{"event":"probe","agent":"Grok","ts":"2026-12-17T11:59:00Z","window":"weekly","resets_at":"2026-12-21T00:00:00Z","used_pct":54.1}"#,
        );
        assert_eq!(rows["GLM-OR"].pace, "on time");
        assert_eq!(rows["DeepSeek-OR"].pace, "ahead");
        assert_eq!(rows["Ember-OR"].pace, "behind");
        assert_eq!(rows["Codex"].pace, "on time");
        assert_eq!(rows["Grok"].pace, "ahead");
    }

    #[test]
    fn failed_probe_after_good_reading_keeps_it_with_age() {
        let good = r#"{"event":"probe","agent":"Grok","window":"weekly","used_pct":40,"resets_at":"2026-12-20T00:00:00Z","ts":"2026-12-16T12:00:00Z"}"#;
        let fail = |ts: &str| {
            format!(
                r#"{{"event":"probe","agent":"Grok","window":"weekly","failed":"refused","ts":"{ts}"}}"#
            )
        };
        let shown = read(&format!("{good}\n{}", fail("2026-12-16T11:00:00Z")));
        assert_eq!(shown["Grok"].balance(), "60%");
        assert!(shown["Grok"].probe_failed_at.is_none());
        let pace = shown["Grok"].pace;
        assert_ne!(pace, "unknown");
        let rows = read(&format!("{good}\n{}", fail("2026-12-17T11:00:00Z")));
        let row = &rows["Grok"];
        assert_eq!((row.balance(), row.pace), ("60%".into(), pace));
        assert!(row.unavailable_since.is_none() && row.last_good.is_none());
        assert_eq!(
            row.probe_failed_at.as_deref(),
            Some("2026-12-17T11:00:00+00:00")
        );
        assert_eq!(
            row.note(time("2026-12-17T12:00:00Z")).as_deref(),
            Some("read 24h ago, probe failed")
        );
    }

    #[test]
    fn helper_boundaries_and_non_finite_rates() {
        let start = time("2026-12-17T00:00:00Z");
        assert_eq!(days(start, start), 0.);
        assert_eq!(days(start, start + Duration::hours(12)), 0.5);
        assert_eq!(daily(Some(3.), Some(0.)), Some(72.));
        assert_eq!(daily(Some(3.), Some(-2.)), Some(72.));
        assert_eq!(daily(Some(f64::INFINITY), Some(1.)), None);
        assert_eq!(daily(Some(9.), None), None);
        assert_eq!(pace(None, Some(10.)), "unknown");
        assert_eq!(pace(Some(15.), Some(10.)), "on time");
        assert_eq!(pace(Some(15.01), Some(10.)), "ahead");
        assert_eq!(pace(Some(4.99), Some(10.)), "behind");
    }

    #[test]
    fn account_ignores_malformed_and_future_observations() {
        let now = time("2026-12-17T12:00:00Z");
        let mut account = Account::default();
        account.observe(
            now,
            &serde_json::json!({"usd_remaining":"bad", "note":"opening"}),
        );
        account.observe(
            now + Duration::seconds(1),
            &serde_json::json!({"usd_remaining":12}),
        );
        assert!(account.opening.is_none());
        account.observe(
            now,
            &serde_json::json!({"usd_remaining":20, "note":"opening"}),
        );
        account.observe(
            now - Duration::seconds(1),
            &serde_json::json!({"usd_remaining":99}),
        );
        assert_eq!(account.spend(7.), Some(8.));
        assert_eq!(
            account.eta(now, Some(0.), None).as_deref(),
            Some("no spend yet")
        );
        assert_eq!(account.eta(now, None, None), None);
    }

    #[test]
    fn model_labels_and_quota_fields_handle_missing_and_invalid_values() {
        let empty = Map::new();
        assert_eq!(model_label(&empty), "·?");
        assert_eq!(quota_used(&Value::Null), None);
        assert_eq!(
            quota_used(&serde_json::json!({"window":"daily", "quota_pct":20})),
            None
        );
        assert_eq!(
            quota_used(&serde_json::json!({"window":"weekly", "quota_pct":"bad", "points":37})),
            Some(37.)
        );
        assert_eq!(
            quota_used(
                &serde_json::json!({"window":"weekly", "quota_before_pct":80, "quota_after_pct":72})
            ),
            None
        );
        let run = serde_json::json!({"start":{"model":"vendor/model-x", "model_version":"x", "effort":"high"}});
        assert_eq!(model_label(run.as_object().unwrap()), "model-x·high");
    }

    #[test]
    fn empty_ledger_has_no_rows_and_formatters_cover_optional_fields() {
        assert!(read("").is_empty());
        let usage = Usage {
            balance_pct: Some(12.34),
            usd_per_day: Some(1.236),
            ..Usage::default()
        };
        assert_eq!(usage.balance(), "12.3%");
        assert_eq!(usage.daily(), "$1.24/day");
        let model = Model {
            spent_usd: Some(2.345),
            used_pct: Some(8.76),
            usd_per_day: Some(0.4),
            ..Model::default()
        };
        assert_eq!(model.spend(), "$2.35 8.8%");
        assert_eq!(model.daily(), "$0.40/day");
        assert_eq!(Model::default().spend(), "–");
        assert_eq!(Model::default().daily(), "–");
    }
}
