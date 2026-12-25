// SPDX-License-Identifier: BSD-3-Clause
//! A snapshot uses complete Pacific calendar days, unlike the reports, which use UTC.
use crate::{
    git::{Counts, Lines},
    history::{amount, ratio, storage},
    ledger::Ledger,
};
use chrono::{DateTime, Datelike, Days, Duration, NaiveDate, Utc, Weekday};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

type Time = DateTime<Utc>;

/// How long a brief export stays current for readers (they check `generated_at`): six hours.
const VALID_SECONDS: u64 = 6 * 3600;

// America/Los_Angeles under the US rules in effect since 2007.
fn pacific(t: Time) -> NaiveDate {
    let sunday = |m, n, h| {
        NaiveDate::from_weekday_of_month_opt(t.year(), m, Weekday::Sun, n)
            .unwrap()
            .and_hms_opt(h, 0, 0)
            .unwrap()
            .and_utc()
    };
    let dst = (sunday(3, 2, 10)..sunday(11, 1, 9)).contains(&t);
    t.checked_sub_signed(Duration::hours(if dst { 7 } else { 8 }))
        .unwrap_or(Time::MIN_UTC)
        .date_naive()
}
fn midnight(d: NaiveDate) -> Time {
    let early = d.and_hms_opt(7, 0, 0).unwrap().and_utc();
    if pacific(early) == d {
        early
    } else {
        early + Duration::hours(1)
    }
}
fn time(v: &Value) -> Option<Time> {
    v.as_str()?.parse().ok()
}

fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > 1024 * 1024 {
        return Err(io::Error::other("brief exceeds 1 MiB"));
    }
    crate::files::replace_private(path, bytes)
}

/// `aeon export`: reads the state dir and writes only `path`.
pub fn execute(state: &Path, path: &Path, day: Option<NaiveDate>) -> io::Result<()> {
    export(state, path, day, crate::clock::now())
}

fn export(state: &Path, path: &Path, day: Option<NaiveDate>, now: Time) -> io::Result<()> {
    let date = day.unwrap_or_else(|| pacific(now));
    if !(2007..=9999).contains(&date.year()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let config = storage::optional(&state.join("history.json"))?.unwrap_or_default();

    let (ledger, files) = storage::read_ledger(state)?;
    let git = storage::landed(
        pacific,
        &config["git"],
        date - Days::new(14),
        date - Days::new(1),
    )?;
    let archive = crate::store::market_archive(state).join(format!("{date}.json"));
    let market = match storage::optional(&archive)? {
        Some(v) => v,
        None => storage::optional(&crate::store::market_prices(state))?.unwrap_or_default(),
    };
    let data = Sources {
        ledger: &ledger,
        files,
        git: &git,
        rates: &config["agents"],
        market: &market,
    };
    publish(path, &data.snapshot(date, now)?)
}

struct Sources<'a> {
    ledger: &'a Ledger,
    files: usize,
    git: &'a BTreeMap<NaiveDate, Counts>,
    rates: &'a Value,
    market: &'a Value,
}

struct Run<'a> {
    at: Time,
    end: Option<&'a Value>,
    task: Option<&'a str>,
    result: Option<&'a str>,
    failed: bool,
    cost: Option<f64>,
}

type ProbeGroups<'a> = BTreeMap<(&'a str, Option<Time>), Vec<(Time, f64)>>;

#[derive(Default)]
struct Agent<'a> {
    runs: Vec<Run<'a>>,
    probes: ProbeGroups<'a>,
    seen: bool,
}

impl Sources<'_> {
    fn agents(&self) -> BTreeMap<&str, Agent<'_>> {
        let mut agents = BTreeMap::<&str, Agent>::new();
        for name in ["Claude", "Codex", "Grok", "Gemini-AG", "DeepSeek-OR"] {
            agents.entry(name).or_default();
        }
        let mut costs = BTreeMap::new();
        for (a, events) in &self.ledger.balances {
            agents.entry(a).or_default().seen = true;
            for e in events {
                if let (Some(id), Some(v)) = (e["run_id"].as_str(), e.get("cost_usd")) {
                    costs.insert((a.as_str(), id), amount(v));
                }
            }
        }
        // What somebody noted by hand counts to the week that encloses it.
        let mut resets = BTreeMap::<&str, BTreeSet<Time>>::new();
        for pool in self.ledger.probes.keys() {
            if pool.window == "weekly"
                && let Some(reset) = pool.resets_at.as_deref().and_then(|s| s.parse().ok())
            {
                resets.entry(&pool.agent).or_default().insert(reset);
            }
        }
        for (pool, events) in &self.ledger.probes {
            let agent = agents.entry(&pool.agent).or_default();
            agent.seen = true;
            let reset: Option<Time> = pool.resets_at.as_deref().and_then(|s| s.parse().ok());
            for e in events {
                let Some(seen) = time(&e["observed_at"]).or_else(|| time(&e["ts"])) else {
                    continue;
                };
                let period = if pool.window == "weekly" {
                    let contains = |t: &Time| *t > seen && *t - seen <= Duration::weeks(1);
                    match reset {
                        Some(t) if !contains(&t) => continue,
                        Some(t) => Some(t),
                        None => resets
                            .get(pool.agent.as_str())
                            .and_then(|ts| ts.range(seen..).copied().find(contains)),
                    }
                } else {
                    reset
                };
                if let Some(used) = e["used_pct"].as_f64() {
                    agent
                        .probes
                        .entry((&pool.window, period))
                        .or_default()
                        .push((seen, used));
                }
            }
        }
        for agent in agents.values_mut() {
            for events in agent.probes.values_mut() {
                events.sort_by_key(|p| p.0)
            }
        }
        let revised: BTreeSet<_> = self
            .ledger
            .runs
            .values()
            .filter_map(|r| r.get("outcome")?["fix_of"].as_str())
            .collect();
        for (id, r) in &self.ledger.runs {
            let end = r.get("end");
            let field = |k: &str| {
                end.and_then(|e| e.get(k))
                    .or_else(|| r.get("start")?.get(k))
                    .unwrap_or(&Value::Null)
            };
            let Some(name) = field("agent").as_str() else {
                continue;
            };
            let agent = agents.entry(name).or_default();
            agent.seen = true;
            let Some(at) = end.or_else(|| r.get("start")).and_then(|v| time(&v["ts"])) else {
                continue;
            };
            let raw = r
                .get("outcome")
                .and_then(|o| o["result"].as_str())
                .or_else(|| field("result").as_str());
            let failed = matches!(raw, Some("failed" | "dropped" | "dead"))
                || raw.is_none()
                    && (field("exit").as_i64().is_some_and(|n| n != 0)
                        || r.get("verdict").is_some_and(|v| v["outcome"] == "failed"));
            let result = match raw {
                Some("landed") => raw,
                Some("superseded") => Some("retried"),
                _ if revised.contains(id.as_str()) => Some("retried"),
                Some("failed" | "dropped") => Some("dead"),
                None if r.get("verdict").is_some_and(|v| v["outcome"] == "failed") => Some("dead"),
                Some("held" | "dead" | "retried" | "stalled") => raw,
                _ => None,
            };
            let cost = match end.and_then(|e| e.get("cost_usd")) {
                Some(v) => amount(v),
                None => costs.get(&(name, id.as_str())).copied().flatten(),
            };
            agent.runs.push(Run {
                at,
                end,
                task: field("task").as_str().filter(|s| !s.is_empty()),
                result,
                failed,
                cost,
            });
        }
        for counts in self.git.values() {
            for a in counts.by_agent.keys() {
                agents.entry(a).or_default();
            }
        }
        agents
    }

    fn prices(&self, date: NaiveDate) -> (Option<f64>, Option<f64>, Option<f64>) {
        let m = self.market;
        if m["schema"] != 1
            || !crate::market::supported_source(&m["source"])
            || m["tier"] != "coding-standard"
            || m["date"] != date.to_string()
        {
            return (None, None, None);
        }
        let task_price = amount(&m["standard_price_per_task"]).filter(|p| *p > 0.);
        let standard = amount(&m["standard"]);
        let (Some(i), Some(o)) = (amount(&m["in"]), amount(&m["out"])) else {
            return (standard, None, task_price);
        };
        let (mut usd, mut lines) = (0., 0.);
        for r in self.ledger.runs.values() {
            let (Some(e), Some(out)) = (r.get("end"), r.get("outcome")) else {
                continue;
            };
            if out["result"] != "landed" || !time(&e["ts"]).is_some_and(|t| pacific(t) < date) {
                continue;
            }
            let n = amount(&out["landed_added"]).unwrap_or_default()
                + amount(&out["landed_removed"]).unwrap_or_default();
            let tok = &e["tokens"];
            if n > 0.
                && let (Some(a), Some(b)) = (
                    amount(&tok["fresh_in"]).or_else(|| amount(&tok["in"])),
                    amount(&tok["out"]),
                )
            {
                usd += i * a + o * b;
                lines += n;
            }
        }
        (standard, ratio(standard.map(|_| usd), lines), task_price)
    }

    fn snapshot(&self, date: NaiveDate, now: Time) -> io::Result<Vec<u8>> {
        let agents = self.agents();
        let (standard, mpl, task_price) = self.prices(date);
        let window = |days| {
            let start = date - Days::new(days);
            let rows: Vec<_> = agents
                .iter()
                .map(|(name, a)| {
                    self.stats(name, a, start, date)
                        .row(name, standard, mpl, task_price)
                })
                .collect();
            json!({"start":start.to_string(),"end_exclusive":date.to_string(),"rows":rows})
        };
        let mut bytes = crate::canonical::text(&json!(&json!({
            "schema": 1,
            "generated_at": now.to_rfc3339(),
            "valid_seconds": VALID_SECONDS,
            "zone": "America/Los_Angeles",
            "date": date.to_string(),
            "coverage": {
                "ledger_files": self.files,
                "malformed": self.ledger.malformed,
                "unknown_events": self.ledger.unknown,
                "git": !self.git.is_empty(),
                "market": standard.is_some() || task_price.is_some()
            },
            "standard_price_per_task": task_price,
            "day": window(1),
            "week": window(7)
        })))
        .into_bytes();
        bytes.push(b'\n');
        Ok(bytes)
    }
}

struct Stats<'a> {
    runs: Vec<&'a Run<'a>>,
    stalled: usize,
    available: bool,
    lines: Option<Lines>,
    pools: Vec<Value>,
    weekly: Option<f64>,
    cost: Option<f64>,
    cost_reason: &'static str,
}

impl Sources<'_> {
    fn stats<'a>(&self, name: &str, a: &'a Agent, start: NaiveDate, stop: NaiveDate) -> Stats<'a> {
        let until = midnight(stop);
        let range = midnight(start)..until;
        let mut runs = Vec::new();
        let mut stalled = 0;
        for r in a.runs.iter().filter(|r| range.contains(&r.at)) {
            if r.result == Some("stalled")
                || (r.result.is_none()
                    && !r.failed
                    && match r.end {
                        None => until - r.at >= Duration::hours(2),
                        Some(e) => e["exit"] == 0 && until - r.at >= Duration::hours(12),
                    })
            {
                stalled += 1
            }
            if r.end.is_some() {
                runs.push(r)
            }
        }
        let lines =
            start
                .iter_days()
                .take_while(|d| *d < stop)
                .try_fold(Lines::default(), |mut l, d| {
                    if let Some(x) = self.git.get(&d)?.by_agent.get(name) {
                        l.added += x.added;
                        l.removed += x.removed;
                        l.tests_added += x.tests_added;
                    }
                    Some(l)
                });
        let mut pools = Vec::new();
        let mut weeks = Vec::new();
        for ((window, reset), events) in &a.probes {
            let readings: Vec<_> = events
                .iter()
                .filter(|(seen, _)| range.contains(seen))
                .map(|(_, used)| *used)
                .collect();
            let Some(last) = readings.last() else {
                continue;
            };
            let valid = readings.iter().all(|v| (0.0..=100.).contains(v));
            let points = (reset.is_some()
                && valid
                && readings.len() >= 2
                && readings.windows(2).all(|p| p[0] <= p[1]))
            .then(|| last - readings[0]);
            if *window == "weekly" {
                weeks.push(points)
            }
            let mut entry = json!({"window":window,"resets_at":reset.map(crate::clock::exact),"used_pct":valid.then_some(last),"points":points,"reasons":{}});
            explain(&mut entry, "resets_at", "missing reset");
            explain(&mut entry, "used_pct", "invalid percentage");
            explain(
                &mut entry,
                "points",
                "need monotone readings within a known reset",
            );
            pools.push(entry);
        }
        let weekly = if weeks.is_empty() {
            None
        } else {
            weeks.into_iter().sum::<Option<f64>>()
        };
        let rate = crate::names::rate(self.rates, name);
        let (cost, cost_reason) = if rate["billing"] == "plan" {
            let price = amount(&rate["monthly_usd"]);
            (
                price.zip(weekly).map(|(p, q)| p * (12. / 52.) * (q / 100.)),
                if price.is_none() {
                    "missing monthly rate"
                } else {
                    "missing weekly points"
                },
            )
        } else {
            (
                if runs.is_empty() {
                    None
                } else {
                    runs.iter().map(|r| r.cost).sum()
                },
                "missing run cost",
            )
        };
        Stats {
            runs,
            stalled,
            available: self.files > 0 && (a.seen || lines.is_some_and(|l| l.added + l.removed > 0)),
            lines,
            pools,
            weekly,
            cost: cost.filter(|n| n.is_finite()),
            cost_reason,
        }
    }
}

fn explain(row: &mut Value, key: &str, why: &str) {
    if row[key].is_null() {
        row["reasons"][key] = json!(why)
    }
}

impl Stats<'_> {
    fn churn(&self) -> Option<u128> {
        self.lines.map(|l| l.added + l.removed)
    }
    fn landed_tasks(&self) -> Option<usize> {
        self.runs
            .iter()
            .filter(|r| r.result == Some("landed"))
            .map(|r| r.task)
            .collect::<Option<BTreeSet<_>>>()
            .map(|v| v.len())
    }
    fn row(
        self,
        name: &str,
        standard: Option<f64>,
        mpl: Option<f64>,
        task_price: Option<f64>,
    ) -> Value {
        let n = self.runs.len();
        let known = self.available && (n == 0 || self.runs.iter().any(|r| r.result.is_some()));
        let count =
            |s: &str| known.then(|| self.runs.iter().filter(|r| r.result == Some(s)).count());
        let landed = count("landed");
        let tasks = if known { self.landed_tasks() } else { None };
        let tokens = |key: &str| -> Option<u64> {
            if n == 0 {
                return None;
            }
            self.runs.iter().try_fold(0u64, |sum, r| {
                let x = r.end?["tokens"][key].as_i64()?;
                sum.checked_add(u64::try_from(x).ok()?)
            })
        };
        let (i, o) = (tokens("in"), tokens("out"));
        let total = i.zip(o).map(|(i, o)| i as f64 + o as f64);
        let median = self
            .runs
            .iter()
            .map(|r| {
                let e = r.end?;
                amount(crate::profile::runs::seconds_field(e)).filter(|v| *v < 2f64.powi(63))
            })
            .collect::<Option<Vec<_>>>()
            .filter(|v| !v.is_empty())
            .map(|mut v| {
                v.sort_by(f64::total_cmp);
                (v[(n - 1) / 2] + v[n / 2]) / 2.
            });
        let per_task = |v| tasks.and_then(|t| ratio(v, t as f64));
        let per_line = |v| self.churn().and_then(|l| ratio(v, l as f64));
        let mut row = json!({
            "agent":  name,
            "runs": self.available.then_some(n),
            "landed": landed,
            "landed_tasks": tasks,
            "failed": self.available.then(||self.runs.iter().filter(|r|r.failed).count()),
            "stalled": self.available.then_some(self.stalled),
            "retried": count("retried"),
            "dead": count("dead"),
            "land_pct": ratio(landed.map(|v|v as f64*100.),n as f64),
            "tokens_in": i,
            "tokens_out": o,
            "median_seconds": median,
            "added": self.lines.map(|l|l.added),
            "removed": self.lines.map(|l|l.removed),
            "tests_added": self.lines.map(|l|l.tests_added),
            "landed_lines": self.churn(),
            "quota": (!self.pools.is_empty()).then_some(&self.pools),
            "quota_points": self.weekly,
            "cost_usd": self.cost,
            "usd_per_landed_task": per_task(self.cost),
            "usd_per_landed_line": per_line(self.cost),
            "tokens_per_landed_task": per_task(total),
            "tokens_per_landed_line": per_line(total),
            "market_standard_usd": standard,
            "market_usd_per_line": mpl,
            "standard_price_per_task":task_price,
            "reasons": {}
        });
        for key in ["runs", "failed", "stalled"] {
            explain(&mut row, key, "no ledger coverage")
        }
        for key in ["landed", "retried", "dead", "land_pct"] {
            explain(&mut row, key, "no classified runs")
        }
        for key in ["added", "removed", "tests_added", "landed_lines"] {
            explain(&mut row, key, "missing Git coverage")
        }
        for key in ["tokens_in", "tokens_out", "median_seconds"] {
            explain(&mut row, key, "no runs or incomplete end fields")
        }
        explain(&mut row, "landed_tasks", "missing outcome or task ID");
        explain(&mut row, "quota", "no probes");
        explain(&mut row, "quota_points", "incomplete weekly probes");
        explain(&mut row, "cost_usd", self.cost_reason);
        for key in ["usd_per_landed_task", "usd_per_landed_line"] {
            explain(
                &mut row,
                key,
                if self.cost.is_none() {
                    self.cost_reason
                } else {
                    "missing or zero denominator"
                },
            );
        }
        for key in ["tokens_per_landed_task", "tokens_per_landed_line"] {
            explain(
                &mut row,
                key,
                "incomplete tokens or missing/zero denominator",
            )
        }
        explain(&mut row, "standard_price_per_task", "basket not fetched");
        explain(&mut row, "market_standard_usd", "missing market rate");
        explain(
            &mut row,
            "market_usd_per_line",
            "missing market rate or tokens per line",
        );
        row
    }
}

#[cfg(test)]
#[path = "brief/tests.rs"]
mod snapshot_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Time {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
            .and_utc()
    }

    #[test]
    fn snapshot_declares_valid_seconds() {
        let ledger = crate::ledger::read(&b""[..]).unwrap();
        let data = Sources {
            ledger: &ledger,
            files: 0,
            git: &BTreeMap::new(),
            rates: &Value::Null,
            market: &Value::Null,
        };
        let date = NaiveDate::from_ymd_opt(2026, 3, 9).unwrap();
        let bytes = data.snapshot(date, utc(2026, 3, 9, 15, 0)).unwrap();
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["valid_seconds"], 6 * 3600);
    }

    #[test]
    fn pacific_winter_before_0800_gives_previous_day() {
        let t = utc(2026, 1, 15, 7, 59);
        assert_eq!(pacific(t), NaiveDate::from_ymd_opt(2026, 1, 14).unwrap());
    }

    #[test]
    fn pacific_winter_at_0800_gives_same_day() {
        let t = utc(2026, 1, 15, 8, 0);
        assert_eq!(pacific(t), NaiveDate::from_ymd_opt(2026, 1, 15).unwrap());
    }

    #[test]
    fn pacific_summer_before_0700_gives_previous_day() {
        let t = utc(2026, 7, 15, 6, 59);
        assert_eq!(pacific(t), NaiveDate::from_ymd_opt(2026, 7, 14).unwrap());
    }

    #[test]
    fn pacific_summer_at_0700_gives_same_day() {
        let t = utc(2026, 7, 15, 7, 0);
        assert_eq!(pacific(t), NaiveDate::from_ymd_opt(2026, 7, 15).unwrap());
    }

    #[test]
    fn midnight_winter_round_trips() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
        assert_eq!(pacific(midnight(d)), d);
    }

    #[test]
    fn midnight_summer_round_trips() {
        let d = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap();
        assert_eq!(pacific(midnight(d)), d);
    }
}
