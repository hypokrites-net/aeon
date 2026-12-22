// SPDX-License-Identifier: BSD-3-Clause
//! Daily coding market. Only the explicit refresh command can fetch.
mod basket;
mod litellm;
mod openrouter;
mod pages;
mod storage;
use chrono::NaiveDate;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
};
pub use storage::execute;

const LIMIT: u64 = 16 * 1024 * 1024;
fn bounded(reader: impl Read) -> io::Result<String> {
    let mut s = String::new();
    reader.take(LIMIT + 1).read_to_string(&mut s)?;
    if s.len() as u64 > LIMIT {
        return Err(io::Error::other("market input too large"));
    }
    Ok(s)
}
pub(crate) fn supported_source(value: &Value) -> bool {
    value == "aeon"
}

fn download(url: &str) -> io::Result<String> {
    let mut child = Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--max-time",
            "25",
            "--max-filesize",
            &LIMIT.to_string(),
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let body = bounded(child.stdout.take().unwrap());
    if !child.wait()?.success() {
        return Err(io::Error::other("download failed"));
    }
    body
}

// Explicit comparable set. Aliases are feed-specific, never fuzzy matches.
#[derive(Debug)]
struct Model {
    id: &'static str,
    lite: &'static str,
    weight: u32,
}
const MODELS: &[Model] = &[
    Model {
        id: "anthropic/claude-sonnet-4.6",
        lite: "claude-sonnet-4-6",
        weight: 1,
    },
    Model {
        id: "anthropic/claude-sonnet-5.5",
        lite: "claude-sonnet-5-5",
        weight: 1,
    },
    Model {
        id: "openai/gpt-5.4",
        lite: "gpt-5.4",
        weight: 1,
    },
    Model {
        id: "openai/gpt-6.2-sol",
        lite: "gpt-6.2-sol",
        weight: 1,
    },
    Model {
        id: "google/gemini-3.1-pro-preview",
        lite: "gemini/gemini-3.1-pro-preview",
        weight: 2,
    },
    Model {
        id: "x-ai/grok-4.7",
        lite: "xai/grok-4.7",
        weight: 2,
    },
    Model {
        id: "deepseek/deepseek-v4-pro",
        lite: "deepseek/deepseek-v4-pro",
        weight: 2,
    },
    Model {
        id: "mistralai/mistral-large",
        lite: "mistral/mistral-large-latest",
        weight: 2,
    },
];
#[derive(Debug)]
struct Price {
    model: &'static Model,
    input: f64,
    output: f64,
}
impl Price {
    fn standard(&self) -> f64 {
        self.input + self.output
    }
}
#[derive(Default)]
struct Batch {
    prices: Vec<Price>,
    plans: Vec<Value>,
    flags: Vec<String>,
}
impl Batch {
    fn add(&mut self, model: &'static Model, pair: Option<(f64, f64)>) {
        if let Some((input, output)) = pair {
            self.prices.push(Price {
                model,
                input,
                output,
            })
        } else {
            self.flags.push(format!("{}: changed layout", model.id))
        }
    }
}
trait Source {
    fn name(&self) -> &'static str;
    fn url(&self) -> &'static str;
    fn terms(&self) -> &'static str;
    fn automatic(&self) -> bool {
        false
    }
    fn fetch(&self, saved: Option<&Path>) -> io::Result<String> {
        match saved {
            Some(path) => bounded(File::open(path)?),
            None if self.automatic() => download(self.url()),
            None => Err(io::Error::other("manual import required")),
        }
    }
    fn parse(&self, text: &str) -> Option<Batch>;
    fn check(&self, b: &mut Batch) {
        let mut counts = BTreeMap::new();
        for p in &b.prices {
            *counts.entry(p.model.id).or_insert(0) += 1;
        }
        b.prices.retain(|p| {
            let reason = if counts[p.model.id] > 1 {
                "duplicate"
            } else if ![p.input, p.output]
                .iter()
                .all(|v| (0.001..=500.).contains(v))
            {
                "out of range"
            } else {
                return true;
            };
            b.flags.push(format!("{}: {reason}", p.model.id));
            false
        });
    }
}
fn sources() -> Vec<&'static dyn Source> {
    vec![
        &litellm::Table,
        &openrouter::List,
        &pages::anthropic::Page,
        &pages::openai::Page,
        &pages::google::Page,
        &pages::xai::Page,
        &pages::deepseek::Page,
        &pages::mistral::Page,
        &pages::subscriptions::Page,
    ]
}
#[derive(Default)]
struct Market {
    prices: BTreeMap<&'static str, (&'static str, Price)>,
    plans: Vec<Value>,
    reports: Vec<Value>,
}
impl Market {
    fn ingest(&mut self, s: &dyn Source, body: io::Result<String>) {
        let mut b = match body {
            Ok(text) => s.parse(&text).unwrap_or_else(|| Batch {
                flags: vec!["changed layout or no comparable models".into()],
                ..Batch::default()
            }),
            Err(_) => Batch {
                flags: vec!["fetch or file read failed".into()],
                ..Batch::default()
            },
        };
        s.check(&mut b);
        for flag in &b.flags {
            eprintln!("{}: {flag}", s.name())
        }
        self.reports.push(json!({
            "source": s.name(), "url": s.url(), "terms": s.terms(),
            "accepted": b.prices.len() + b.plans.len(), "flags": b.flags
        }));
        self.plans.extend(b.plans);
        for p in b.prices {
            self.prices.insert(p.model.id, (s.name(), p));
        }
    }
    fn snapshot(&self, date: &str) -> Option<Value> {
        if self.prices.is_empty() {
            return None;
        }
        let (mut input, mut output, mut total, mut low, mut high) =
            (0., 0., 0., f64::INFINITY, 0_f64);
        let mut rows = vec![];
        for (source, p) in self.prices.values() {
            let w = f64::from(p.model.weight);
            input += p.input * w;
            output += p.output * w;
            total += w;
            low = low.min(p.standard());
            high = high.max(p.standard());
            rows.push(json!({
                "model": p.model.id, "source": source, "weight": p.model.weight,
                "input_ppm": p.input, "output_ppm": p.output, "standard": p.standard()
            }));
        }
        input /= total;
        output /= total;
        Some(json!({
            "schema": 1, "source": "aeon", "date": date, "tier": "coding-standard",
            "in": input / 1e6, "out": output / 1e6, "models": self.prices.keys().collect::<Vec<_>>(),
            "input_ppm": input, "output_ppm": output, "standard": input + output,
            "range": [low, high], "prices": rows, "plans": self.plans, "sources": self.reports
        }))
    }
}

#[derive(Debug, PartialEq)]
pub struct BenchmarkScore {
    pub model: String,
    pub date: NaiveDate,
    /// Fraction for Verified and Terminal-Bench, USD per solved task for
    /// polyglot, or 50% horizon in human minutes for METR.
    pub value: f64,
}

#[derive(Default, Debug)]
pub struct BenchmarkLookup {
    /// None means n/a, including an unmapped model.
    pub score: Option<BenchmarkScore>,
    pub flags: Vec<String>,
}

const LAYOUT: &str = "changed layout";
const RANGE: &str = "out of range";
type Parsed = Result<Option<(NaiveDate, f64)>, &'static str>;

// Read only dated copies, newest first. A bad refresh never replaces a good score.
fn saved_benchmark(
    root: &Path,
    day: NaiveDate,
    source: &str,
    model: &str,
    parse: impl Fn(&str, &str, NaiveDate) -> Parsed,
) -> BenchmarkLookup {
    let (score, flags) = saved_copy(&crate::store::benchmarks(root), day, source, parse);
    BenchmarkLookup {
        score: score.map(|(date, value)| BenchmarkScore {
            model: model.into(),
            date,
            value,
        }),
        flags,
    }
}

fn saved_copy<T: Default>(
    dir: &Path,
    day: NaiveDate,
    source: &str,
    parse: impl Fn(&str, &str, NaiveDate) -> Result<T, &'static str>,
) -> (T, Vec<String>) {
    let mut flags = Vec::new();
    let dir = dir.join(source);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                flags.push(format!("{source}: read failed"));
            }
            return (T::default(), flags);
        }
    };
    let mut dates = std::collections::BTreeSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(date) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|s| s.parse::<NaiveDate>().ok())
            .filter(|d| *d <= day)
        {
            dates.insert(date);
            if dates.len() > 32 {
                dates.pop_first();
            }
        }
    }
    for date in dates.into_iter().rev() {
        let read = || -> Result<T, &'static str> {
            let path = dir.join(format!("{date}.json"));
            let text = File::open(path)
                .and_then(bounded)
                .map_err(|_| "read failed")?;
            let v: Value = serde_json::from_str(&text).map_err(|_| LAYOUT)?;
            if v["source"] != source
                || chrono::DateTime::parse_from_rfc3339(v["fetched_at"].as_str().ok_or(LAYOUT)?)
                    .is_err()
            {
                return Err(LAYOUT);
            }
            parse(
                v["url"].as_str().ok_or(LAYOUT)?,
                v["body"].as_str().ok_or(LAYOUT)?,
                date,
            )
        };
        match read() {
            Ok(score) => return (score, flags),
            Err(reason) => flags.push(format!("{source}/{date}: {reason}")),
        }
    }
    (T::default(), flags)
}

pub mod swebench {
    use super::*;
    pub(super) const VERIFIED: &str =
        "https://raw.githubusercontent.com/SWE-bench/experiments/main/evaluation/verified";

    pub(super) fn resolve(body: &str) -> Result<f64, &'static str> {
        let v: Value = serde_json::from_str(body).map_err(|_| LAYOUT)?;
        let count = match &v["resolved"] {
            Value::Array(ids) => ids.len() as u64,
            n => n.as_u64().ok_or(LAYOUT)?,
        };
        if count > 500 {
            return Err(RANGE);
        }
        Ok(count as f64 / 500.)
    }

    /// Look up an exact coding.json model and its pinned Verified submission.
    pub fn lookup(root: &Path, day: NaiveDate, map: &Value, model: &str) -> BenchmarkLookup {
        let Some(sub) = map[model]["submission"].as_str() else {
            return BenchmarkLookup::default();
        };
        let url = format!("{VERIFIED}/{sub}/results/results.json");
        saved_benchmark(root, day, "swebench", model, |actual, body, _| {
            if !actual.starts_with(VERIFIED) || !actual.ends_with("/results/results.json") {
                return Err(LAYOUT);
            }
            if actual != url {
                return Ok(None);
            }
            let (stamp, _) = sub.split_once('_').ok_or(LAYOUT)?;
            let date = NaiveDate::parse_from_str(stamp, "%Y%m%d").map_err(|_| LAYOUT)?;
            Ok(Some((date, resolve(body)?)))
        })
    }
}

pub mod aider {
    use super::*;
    pub(super) const AIDER: &str = "https://raw.githubusercontent.com/Aider-AI/aider/main/aider/website/_data/polyglot_leaderboard.yml";

    /// Look up an exact coding.json model and its pinned leaderboard name.
    pub fn lookup(root: &Path, day: NaiveDate, map: &Value, model: &str) -> BenchmarkLookup {
        let Some(key) = map[model]["aider"].as_str().filter(|k| !k.is_empty()) else {
            return BenchmarkLookup::default();
        };
        saved_benchmark(root, day, "aider", model, |url, body, _| {
            if url != AIDER {
                return Err(LAYOUT);
            }
            polyglot(body, key)
        })
    }

    // Flat YAML sequence of leaderboard records. Ignore unrelated fields.
    pub(super) fn polyglot(body: &str, key: &str) -> Parsed {
        let mut newest = None;
        let mut rows = 0;
        for block in body.split("\n- ") {
            if block.trim().is_empty() || block.lines().all(|l| l.trim_start().starts_with('#')) {
                continue;
            }
            let field = |name: &str| {
                block.lines().find_map(|line| {
                    let (k, v) = line
                        .strip_prefix("  ")
                        .or_else(|| line.strip_prefix("- "))
                        .unwrap_or(line)
                        .split_once(':')?;
                    (k == name).then(|| v.trim().trim_matches(['\'', '"']))
                })
            };
            let name = field("model").ok_or(LAYOUT)?;
            rows += 1;
            if name != key {
                continue;
            }
            let date = field("date")
                .ok_or(LAYOUT)?
                .parse::<NaiveDate>()
                .map_err(|_| LAYOUT)?;
            let rate = field("pass_rate_2")
                .ok_or(LAYOUT)?
                .parse::<f64>()
                .map_err(|_| LAYOUT)?
                / 100.;
            let cases = field("test_cases")
                .ok_or(LAYOUT)?
                .parse::<u32>()
                .map_err(|_| LAYOUT)?;
            if !(0.0..=1.).contains(&rate) || cases == 0 {
                return Err(RANGE);
            }
            let cost = field("total_cost")
                .ok_or(LAYOUT)?
                .parse::<f64>()
                .map_err(|_| LAYOUT)?;
            let value = cost / (rate * f64::from(cases));
            if cost < 0. || !cost.is_finite() || (rate > 0. && !value.is_finite()) {
                return Err(RANGE);
            }
            if newest.is_none_or(|(old, _)| date >= old) {
                newest = Some((date, (rate > 0.).then_some(value)));
            }
        }
        if rows == 0 {
            return Err(LAYOUT);
        }
        Ok(newest.and_then(|(date, value)| value.map(|v| (date, v))))
    }
}

/// Market snapshots only include coding.json when the basket is refreshed.
/// `dir` is the state dir's benchmarks; the fetched pages sit beside it.
pub(crate) fn coding_map(dir: &Path) -> Option<Value> {
    let market = crate::store::market_data(dir.parent()?);
    let path = std::fs::read_dir(market)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let date = entry.file_name().to_str()?.parse::<NaiveDate>().ok()?;
            let path = entry.path().join("coding.json");
            path.is_file().then_some((date, path))
        })
        .max()?
        .1;
    serde_json::from_str(&bounded(File::open(path).ok()?).ok()?).ok()
}

pub(crate) struct BenchmarkRow {
    pub date: NaiveDate,
    pub value: f64,
    pub category: Option<String>,
    pub n: Option<u32>,
}
type Rows = (Vec<BenchmarkRow>, Vec<String>);

pub(crate) fn overall(rows: &[BenchmarkRow]) -> Option<&BenchmarkRow> {
    rows.iter()
        .filter(|r| r.category.is_none())
        .max_by(|a, b| a.value.total_cmp(&b.value))
}

fn lookup_score(model: &str, (rows, flags): Rows) -> BenchmarkLookup {
    let score = overall(&rows).map(|r| BenchmarkScore {
        model: model.into(),
        date: r.date,
        value: r.value,
    });
    BenchmarkLookup { score, flags }
}

fn matches_model(name: &str, key: &str) -> bool {
    name == key || name.strip_suffix("_unknown") == Some(key)
}

fn count(raw: Option<&str>) -> Result<Option<u32>, &'static str> {
    raw.map(|s| s.parse().ok().filter(|n| *n > 0).ok_or(LAYOUT))
        .transpose()
}

// Epoch includes unrelated columns and quoted, multiline notes. Require
// exactly one column per requested field and validate the whole record shape.
fn epoch_rows(
    body: &str,
    fields: [&[&str]; 3],
    mut visit: impl FnMut(&str, &str, &str, Option<&str>, Option<&str>) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut csv = csv::Reader::from_reader(body.as_bytes());
    let header = csv.headers().map_err(|_| LAYOUT)?;
    let column = |names: &[&str]| {
        let mut indices = header
            .iter()
            .enumerate()
            .filter(|(_, h)| names.iter().any(|n| h.eq_ignore_ascii_case(n)));
        let index = indices.next().map(|(i, _)| i);
        if indices.next().is_some() {
            return Err(LAYOUT);
        }
        Ok(index)
    };
    let [a, b, c] = fields.map(column);
    let (a, b, c) = (a?.ok_or(LAYOUT)?, b?.ok_or(LAYOUT)?, c?.ok_or(LAYOUT)?);
    let category = column(&["Task category", "Category"])?;
    let n = column(&["n", "Sample size", "Num tasks"])?;
    let mut seen = false;
    for row in csv.records() {
        let row = row.map_err(|_| LAYOUT)?;
        visit(
            &row[a],
            &row[b],
            &row[c],
            category.and_then(|i| row.get(i)),
            n.and_then(|i| row.get(i)),
        )?;
        seen = true;
    }
    seen.then_some(()).ok_or(LAYOUT)
}

pub mod terminal_bench {
    use super::*;
    const EPOCH: &str = "https://epoch.ai/data/benchmark_data.zip#terminalbench_external.csv";
    const REPO: &str = "https://raw.githubusercontent.com/laude-institute/terminal-bench/";

    /// Pin both the harness and the model. The score date is the copy day.
    pub fn lookup(root: &Path, day: NaiveDate, map: &Value, model: &str) -> BenchmarkLookup {
        lookup_score(
            model,
            rows(&crate::store::benchmarks(root), day, &map[model]),
        )
    }

    pub(crate) fn rows(dir: &Path, day: NaiveDate, pins: &Value) -> Rows {
        let pin = &pins["terminal_bench"];
        let (Some(key), Some(agent)) = (pin["model"].as_str(), pin["agent"].as_str()) else {
            return Rows::default();
        };
        if key.trim().is_empty() || agent.trim().is_empty() {
            return Rows::default();
        }
        saved_copy(dir, day, "terminal_bench", |url, body, date| {
            let mut rows = Vec::new();
            let mut record =
                |name: &str, runner: &str, rate: f64, category: Option<&str>, n: Option<u32>| {
                    if !(0.0..=1.0).contains(&rate) {
                        return Err(RANGE);
                    }
                    if matches_model(name, key) && runner == agent {
                        rows.push(BenchmarkRow {
                            date,
                            value: rate,
                            category: category
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                            n,
                        });
                    }
                    Ok(())
                };
            if url == EPOCH {
                epoch_rows(
                    body,
                    [&["Model version"], &["Agent"], &["Accuracy mean"]],
                    |name, runner, rate, category, n| {
                        record(
                            name,
                            runner,
                            rate.parse().map_err(|_| LAYOUT)?,
                            category,
                            count(n)?,
                        )
                    },
                )?;
            } else if url.starts_with(REPO) && url.ends_with(".json") {
                let rows: Vec<Value> = serde_json::from_str(body).map_err(|_| LAYOUT)?;
                if rows.is_empty() {
                    return Err(LAYOUT);
                }
                for row in rows {
                    let n = row
                        .get("n")
                        .map(|v| {
                            match v.as_str() {
                                Some(s) => s.parse::<u32>().ok(),
                                None => v.as_u64().and_then(|x| u32::try_from(x).ok()),
                            }
                            .filter(|n| *n > 0)
                            .ok_or(LAYOUT)
                        })
                        .transpose()?;
                    record(
                        row["model"].as_str().ok_or(LAYOUT)?,
                        row["agent"].as_str().ok_or(LAYOUT)?,
                        row["accuracy"].as_f64().ok_or(LAYOUT)? / 100.,
                        row.get("category")
                            .or_else(|| row.get("task_category"))
                            .map(|v| v.as_str().ok_or(LAYOUT))
                            .transpose()?,
                        n,
                    )?;
                }
            } else {
                return Err(LAYOUT);
            }
            Ok(rows)
        })
    }
}

pub mod metr {
    use super::*;
    const CSV: &str = "https://epoch.ai/data/metr_time_horizons.csv";
    const EPOCH: &str = "https://epoch.ai/data/benchmark_data.zip#metr_time_horizons_external.csv";

    /// METR via Epoch AI (CC-BY). Keep the release date, not the import date.
    pub fn lookup(root: &Path, day: NaiveDate, map: &Value, model: &str) -> BenchmarkLookup {
        lookup_score(
            model,
            rows(&crate::store::benchmarks(root), day, &map[model]),
        )
    }

    pub(crate) fn rows(dir: &Path, day: NaiveDate, pins: &Value) -> Rows {
        let Some(key) = pins["metr"].as_str().filter(|s| !s.trim().is_empty()) else {
            return Rows::default();
        };
        saved_copy(dir, day, "metr", |url, body, _| {
            if !matches!(url, CSV | EPOCH) {
                return Err(LAYOUT);
            }
            let mut score = None;
            epoch_rows(
                body,
                [
                    &["Model version", "Model"],
                    &[
                        "Time horizon",
                        "50% horizon minutes",
                        "50% horizon (minutes)",
                    ],
                    &["Release date"],
                ],
                |name, horizon, release, _, n| {
                    if matches_model(name, key) {
                        let minutes: f64 = horizon.parse().map_err(|_| LAYOUT)?;
                        if !minutes.is_finite() || minutes <= 0. {
                            return Err(RANGE);
                        }
                        let date = release.parse().map_err(|_| LAYOUT)?;
                        if score
                            .replace(BenchmarkRow {
                                date,
                                value: minutes,
                                category: None,
                                n: count(n)?,
                            })
                            .is_some()
                        {
                            return Err(LAYOUT);
                        }
                    }
                    Ok(())
                },
            )?;
            Ok(score.into_iter().collect())
        })
    }
}

#[cfg(test)]
mod tests;
