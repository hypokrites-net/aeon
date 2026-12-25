// SPDX-License-Identifier: BSD-3-Clause
//! The `hourly` report, the Productivity Monitor: one JSON document with the
//! sections cover, weekly, by_agent (24 h), by_agent_7d, value, pacing, git,
//! ledger and needs_you. Each has `stale_since`, null when its source was read
//! and else the time of the report, with `missing` naming the source.

use super::Report;
use super::figures::{agent_rows, summary, usage_rows};
pub use super::figures::{ledger_figures, pacing, unreviewed, window};
use super::gitlines::{self, Scope};
use super::records::{Time, s};
pub use super::records::{parse_time, read_records, truthy, when};
use crate::agents::metered;
use crate::clock::end_of_day;
use crate::ledger::archive::Unread;
use crate::names::agent_name;
use crate::strike::{Left, Strikes};
use chrono::{Duration, NaiveDate, Timelike};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

mod page;

pub const SCHEMA_VERSION: u64 = 1;
pub const WEEK_HOURS: i64 = 24 * 7;

pub struct Hourly;

impl Report for Hourly {
    fn name(&self) -> &'static str {
        "hourly"
    }
    fn about(&self) -> &'static str {
        "the Productivity Monitor: cover, weekly, by agent, value, pacing, ledger, needs you"
    }
    fn data(&self, root: &Path, day: Option<NaiveDate>) -> Result<Value, String> {
        let (day, until) = match day {
            Some(day) => (day, end_of_day(day)),
            None => {
                let now = crate::clock::now();
                let hour = now.with_nanosecond(0).and_then(|t| t.with_second(0));
                let hour = hour.and_then(|t| t.with_minute(0)).unwrap_or(now);
                (now.date_naive(), hour)
            }
        };
        Ok(document(root, day, until)?)
    }

    fn html(&self, data: &Value) -> Option<String> {
        page::html(data)
    }
}

/// Whether `name` (any alias, any case) is one of the `retired` agents.
pub fn is_retired(name: &str, retired: &[&str]) -> bool {
    let a = agent_name(name);
    retired.iter().any(|r| agent_name(r) == a)
}

/// The headline of notes.md and the items below each of its headings.
pub fn parse_notes(text: &str) -> (String, BTreeMap<String, Vec<String>>) {
    let (mut title, mut headline) = (false, String::new());
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.starts_with("# ") && !title {
            title = !line[2..].trim().is_empty();
        } else if line.to_lowercase().starts_with("headline:") {
            headline = line.split_once(':').map_or("", |x| x.1).trim().to_string();
        } else if let Some(h) = line.strip_prefix("## ") {
            let h = h.trim().to_string();
            sections.insert(h.clone(), Vec::new());
            cur = Some(h);
        } else if let Some(c) = &cur {
            let items = sections.get_mut(c).unwrap();
            if let Some(item) = list_item(line) {
                items.push(item.trim().to_string());
            } else if !line.trim().is_empty()
                && let Some(last) = items.last_mut()
            {
                last.push(' ');
                last.push_str(line.trim());
            }
        }
    }
    (headline, sections)
}

/// The text of a list item: `- text`, `* text`, `1. text` or `1) text`.
fn list_item(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = if let Some(r) = t.strip_prefix(['-', '*']) {
        r
    } else {
        let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 {
            return None;
        }
        t[digits..].strip_prefix(['.', ')'])?
    };
    let body = rest.trim_start();
    (body.len() < rest.len()).then_some(body)
}

/// The `code | repo | item` of each item, empty where it has fewer parts.
pub fn needs_you(items: &[String]) -> Vec<[String; 3]> {
    items
        .iter()
        .map(|x| {
            let mut c = x.splitn(3, '|').map(|p| p.trim().to_string());
            [
                c.next().unwrap_or_default(),
                c.next().unwrap_or_default(),
                c.next().unwrap_or_default(),
            ]
        })
        .collect()
}

fn stale(v: &mut Value, fresh: bool, until: Time, missing: &str) {
    v["stale_since"] = if fresh {
        Value::Null
    } else {
        json!(crate::clock::seconds(until))
    };
    if !fresh {
        v["missing"] = json!(missing);
    }
}

/// The supervision flags of the records and the run logs first seen from
/// `since` to `until`, by time, each of a run once.
fn flags(root: &Path, records: &[Value], since: Time, until: Time) -> Vec<Value> {
    let mut flags = records.to_vec();
    for (_, text) in crate::run::policy::flag_sources(root).unwrap_or_default() {
        flags.extend(text.lines().filter_map(|l| serde_json::from_str(l).ok()));
    }
    flags.retain(|r| {
        r["event"] == "flag"
            && r["flag"].is_string()
            && r["run_id"].is_string()
            && when(r).is_some_and(|t| since <= t && t < until)
    });
    flags.sort_by_cached_key(when);
    let mut seen = HashSet::new();
    flags.retain(|r| seen.insert((r["run_id"].clone(), r["flag"].clone())));
    flags
}

/// What is left of the money and how fast it goes, on the rows of the agents
/// that are paid from it. The account itself is no agent.
fn add_rates(section: &mut Value, usage: &Map<String, Value>) {
    let Some(rows) = section["rows"].as_array_mut() else {
        return;
    };
    rows.retain(|row| row["agent"] != "OpenRouter");
    for row in rows {
        let Some(stats) = s(row, "agent")
            .filter(|a| metered(a))
            .and_then(|a| usage.get(a))
        else {
            continue;
        };
        for key in ["balance_usd", "usd_per_day", "eta", "pace"] {
            row[key] = stats[key].clone();
        }
        if let Some(at) = stats.get("probe_failed_at") {
            row["probe_failed_at"] = at.clone();
        }
    }
}

const RECORDS: &str = "records/*.jsonl";

/// The hourly document of `day` up to `until`, git read from
/// [`gitlines::line_repos`].
pub fn document(root: &Path, day: NaiveDate, until: Time) -> Result<Value, Unread> {
    document_with(root, day, until, &gitlines::line_repos(root))
}

/// [`document`] over the given git repos (none: the git figures are stale).
pub fn document_with(
    root: &Path,
    day: NaiveDate,
    until: Time,
    repos: &[std::path::PathBuf],
) -> Result<Value, Unread> {
    let records = read_records(root)?;
    let have = records.is_some();
    let all = records.unwrap_or_default();
    // Runs that do not count leave every figure but the use of the plans.
    let records = Strikes::load(root)?.keep(all.clone());
    let day_since = until - Duration::hours(24);
    let week_since = until - Duration::hours(WEEK_HOURS);
    let ledger = crate::ledger::report::report(root).ok();
    let figures = ledger.as_ref().and_then(ledger_figures);
    let fig_agents = figures.as_ref().and_then(|f| f["agents"].as_object());
    let usage = usage_rows(&all, week_since, until, &crate::agents::retired());
    let have_git = !repos.is_empty();
    let authors = crate::git::authors(&gitlines::config(root));
    let commits = gitlines::commits(repos, Scope::Everywhere, &authors, week_since, until);

    // The summary, the rows per agent and the git figures from `since` on.
    let span = |since: Time, name: &str| {
        let w = window(&records, since, until);
        let git = gitlines::window(&commits, since, until);
        let mut sum = summary(&w, since, until);
        for (key, of) in [
            ("commits", "commits"),
            ("lines_added", "added"),
            ("lines_removed", "removed"),
        ] {
            sum[key] = if have_git {
                git[of].clone()
            } else {
                Value::Null
            };
        }
        let at = |e: &Value| e["at"].as_str().and_then(parse_time);
        Left::when(&records, |e| at(e).is_some_and(|t| since <= t && t < until)).note(&mut sum);
        stale(&mut sum, have, until, RECORDS);
        let mut rows = agent_rows(&records, &w, &git, have_git, fig_agents, since, until);
        rows["window"] = json!(name);
        add_rates(&mut rows, &usage);
        stale(&mut rows, have, until, RECORDS);
        (sum, rows, git)
    };
    let (mut cover, by_agent, git_day) = span(day_since, "24h");
    let (weekly, by_agent_7d, git_week) = span(week_since, "7d");

    let notes = crate::bounded::read_text(
        &crate::store::reports(root).join("notes.md"),
        crate::bounded::STATE_MAX,
    )
    .ok()
    .map(|t| parse_notes(&t));
    cover["flags"] = Value::Array(flags(root, &all, day_since, until));
    cover["unreviewed"] = Value::Array(unreviewed(&records, until));
    cover["date"] = json!(day.to_string());
    cover["hour"] = json!(crate::clock::seconds(until));
    cover["headline"] = notes.as_ref().map_or(Value::Null, |n| json!(n.0));

    let figure = |key: &str| figures.as_ref().map_or(Value::Null, |f| f[key].clone());
    let coded = git_day["coded_lines"].as_object().into_iter().flatten();
    let coded: BTreeMap<String, u64> = coded
        .map(|(agent, lines)| (agent.clone(), lines.as_u64().unwrap_or(0)))
        .collect();
    let mut value = json!({
        "market_l_per_10c": figure("market_l_per_10c"),
        "market_per_line": figure("market_per_line"),
        "tokens_per_line": figure("tokens_per_line"),
        "committed": super::value::facts(
            root,
            &records,
            day,
            (day_since, until),
            cover["tasks_landed"].as_u64().unwrap_or(0),
            &coded,
            figures.as_ref(),
        ),
    });
    let plans = crate::store::config(root, "plans.md").is_file();
    let prices = crate::store::market_prices(root).is_file();
    let missing: Vec<&str> = [
        (figures.is_some(), "records.db"),
        (have_git, "git repos"),
        (plans, "config/plans.md"),
        (prices, "market/prices.json"),
    ]
    .into_iter()
    .filter_map(|(there, what)| (!there).then_some(what))
    .collect();
    stale(&mut value, missing.is_empty(), until, &missing.join(", "));

    let mut pace = json!({"since": crate::clock::seconds(week_since), "until": crate::clock::seconds(until),
                          "agents": usage,
                          "chart": super::pace::chart(&all, until)});
    stale(&mut pace, have, until, RECORDS);

    let mut ledger_sec = json!({"figures": figures, "report": ledger});
    stale(&mut ledger_sec, ledger.is_some(), until, "records.db");

    let day_coded = gitlines::landed_by_day(repos, day, 14);
    let day_coded: Vec<_> = day_coded
        .iter()
        .map(|((day, agent), lines)| json!([day.to_string(), agent, lines]))
        .collect();
    let mut git = json!({"last_24h": git_day, "last_7d": git_week, "source_paths_only": true,
        "day_coded": day_coded,
        "repos": repos.iter().map(|r| r.display().to_string()).collect::<Vec<_>>()});
    stale(&mut git, have_git, until, "git repos");

    let items: Vec<Value> = notes
        .as_ref()
        .and_then(|n| n.1.get("Needs you"))
        .map(|v| needs_you(v))
        .unwrap_or_default()
        .into_iter()
        .map(|[code, repo, item]| json!({"code": code, "repo": repo, "item": item}))
        .collect();
    let mut needs = json!({"items": items});
    stale(&mut needs, notes.is_some(), until, "reports/notes.md");

    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "report": "hourly",
        "generated_for": crate::clock::seconds(until),
        "cover": cover,
        "weekly": weekly,
        "by_agent": by_agent,
        "by_agent_7d": by_agent_7d,
        "value": value,
        "pacing": pace,
        "git": git,
        "ledger": ledger_sec,
        "needs_you": needs,
        "prompt_levels": crate::prompt::pid::levels(root),
        // Empty for good: readers of schema 1 check that it is.
        "not_ported": [],
    }))
}
