// SPDX-License-Identifier: BSD-3-Clause
//! The hourly report's weekly pace chart data (A1-REPORTS, T601), ported
//! from planning tools/pacing.py (`current_week`, `deposit_series`,
//! `models`, `line`) as brief.py `pace_facts` uses them: per quota pool the
//! week's (day, % used, time) points since its latest reset, the OpenRouter
//! deposit week, the reset times, each pool's model and one status line per
//! agent. The SVG itself is the renderer's; the document carries its data.

use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

use super::hourly::parse_time;

type Time = DateTime<Utc>;

/// pacing.py COLOURS, in order.
pub const POOLS: &[&str] = &[
    "Claude",
    "Codex",
    "Grok",
    "Gemini-AG",
    "Gemini-GPT",
    "OpenRouter",
];
const CLOSEOUT_T: f64 = 6.5;
const LAST_T: f64 = 7.0 - 3.0 / 24.0;

fn week() -> Duration {
    Duration::days(7)
}

/// pacing.py `label`.
pub fn label(a: &str) -> &str {
    match a {
        "Grok" => "Grok CLI",
        "OpenRouter" => "OpenRouter (deposit $)",
        x => x,
    }
}

/// pacing.py `_key`: the pool an agent name belongs to.
pub fn key(agent: Option<&Value>) -> Option<&'static str> {
    let a = agent?.as_str()?;
    let a = if a == "Gemini-AG (Claude/GPT)" {
        "Gemini-GPT"
    } else {
        a
    };
    let low = a.to_lowercase();
    POOLS
        .iter()
        .rev()
        .find(|k| low.starts_with(&k.to_lowercase()))
        .copied()
}

fn ts(v: Option<&Value>) -> Option<Time> {
    parse_time(v?.as_str()?)
}
fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}
fn percent(v: Option<&Value>) -> Option<f64> {
    number(v).filter(|x| (0.0..=100.0).contains(x))
}
fn s<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    r.get(k)?.as_str()
}

/// pacing.py `all_readings`: probes, task ends, balances and model lines.
pub fn readings(records: &[Value]) -> Vec<Value> {
    records
        .iter()
        .filter(|r| {
            matches!(s(r, "event"), Some("probe" | "task-end" | "balance"))
                || r.get("model").is_some_and(super::hourly::truthy)
        })
        .cloned()
        .collect()
}

/// pacing.py `days_since_reset`.
pub fn days_since(reset: Time, now: Time) -> f64 {
    let us = (now - reset).num_microseconds().unwrap_or(0);
    us.rem_euclid(7 * 86_400_000_000) as f64 / 86_400e6
}

/// (agent, seen, reset, used, value of used) of weekly probes.
pub(crate) fn probes(lines: &[Value]) -> Vec<(&'static str, Time, Time, Value)> {
    let mut raw = Vec::new();
    for r in lines {
        if s(r, "event") != Some("probe") || s(r, "window") != Some("weekly") {
            continue;
        }
        let seen = match r.get("observed_at").filter(|v| super::hourly::truthy(v)) {
            Some(v) => ts(Some(v)),
            None => ts(r.get("ts")),
        };
        if let (Some(a), Some(_), Some(seen)) =
            (key(r.get("agent")), percent(r.get("used_pct")), seen)
        {
            raw.push((a, seen, ts(r.get("resets_at")), r["used_pct"].clone()));
        }
    }
    let mut known: BTreeMap<&str, BTreeSet<Time>> = BTreeMap::new();
    for (a, _, reset, _) in &raw {
        if let Some(x) = reset {
            known.entry(a).or_default().insert(*x);
        }
    }
    let inside = |reset: Time, seen: Time| reset > seen && reset - seen <= week();
    raw.into_iter()
        .filter_map(|(a, seen, reset, used)| {
            let reset = reset.or_else(|| {
                known
                    .get(a)?
                    .iter()
                    .copied()
                    .filter(|k| inside(*k, seen))
                    .min()
            })?;
            inside(reset, seen).then_some((a, seen, reset, used))
        })
        .collect()
}

type Point = (f64, Value, Time);

/// pacing.py `deposit_series`.
fn deposit_series(lines: &[Value], now: Time) -> Option<(Time, Vec<Point>)> {
    let mut ops: Vec<(Time, f64)> = lines
        .iter()
        .filter(|r| s(r, "event") == Some("balance") && opening(r))
        .filter_map(|r| Some((ts(r.get("ts"))?, number(r.get("usd_remaining"))?)))
        .filter(|(t, _)| *t <= now)
        .collect();
    ops.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let (t0, bal) = *ops.last()?;
    if bal <= 0.0 {
        return None;
    }
    let weeks = (now - t0).num_microseconds()? / week().num_microseconds()?;
    let start = t0 + week() * weeks as i32;
    let mut spend: Vec<(Time, f64)> = lines
        .iter()
        .filter(|r| s(r, "agent").is_some_and(|a| a.ends_with("-OR")))
        .filter_map(|r| Some((ts(r.get("ts"))?, number(r.get("cost_usd"))?)))
        .filter(|(t, _)| start <= *t && *t <= now)
        .collect();
    spend.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut points = vec![(0.0, json!(0.0), start)];
    let mut total = 0.0;
    for (t, c) in spend {
        total += c;
        let d = if t > start { days_since(start, t) } else { 0.0 };
        points.push((d, json!((100.0 * total / bal * 1000.0).round() / 1000.0), t));
    }
    Some((start, points))
}

fn opening(r: &Value) -> bool {
    let note = match r.get("note") {
        Some(Value::String(x)) => x.to_lowercase(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string().to_lowercase(),
    };
    note.starts_with("opening") && number(r.get("usd_remaining")).is_some()
}

/// pacing.py `current_week` (no usage override): series and starts per pool.
pub fn current_week(
    lines: &[Value],
    now: Time,
) -> (
    BTreeMap<&'static str, Vec<Point>>,
    BTreeMap<&'static str, Time>,
) {
    let mut samples: Vec<_> = probes(lines)
        .into_iter()
        .filter(|(_, seen, reset, _)| *seen <= now && now < *reset)
        .collect();
    let mut starts: BTreeMap<&str, Time> = BTreeMap::new();
    let mut by_seen = samples.clone();
    by_seen.sort_by_key(|p| p.1);
    for (a, _, end, _) in &by_seen {
        starts.insert(a, *end - week());
    }
    let mut series: BTreeMap<&str, Vec<Point>> = POOLS.iter().map(|a| (*a, Vec::new())).collect();
    for (a, seen, _, used) in samples.drain(..) {
        if seen >= starts[a] {
            series
                .get_mut(a)
                .unwrap()
                .push((days_since(starts[a], seen), used, seen));
        }
    }
    let paired: BTreeSet<&str> = lines
        .iter()
        .filter(|r| s(r, "event") == Some("probe"))
        .filter_map(|r| s(r, "run_id").filter(|x| !x.is_empty()))
        .collect();
    for r in lines {
        let Some(a) = key(r.get("agent")) else {
            continue;
        };
        let Some(start) = starts.get(a).copied() else {
            continue;
        };
        let pc = r.get("pacing").filter(|p| p.is_object());
        if s(r, "event") != Some("task-end")
            || s(r, "run_id").is_some_and(|id| paired.contains(id))
            || pc.is_none_or(|p| percent(p.get("pct")).is_none())
        {
            continue;
        }
        if let Some(seen) = ts(r.get("ts")).filter(|t| start <= *t && *t <= now) {
            series.get_mut(a).unwrap().push((
                days_since(start, seen),
                pc.unwrap()["pct"].clone(),
                seen,
            ));
        }
    }
    if let Some((start, points)) = deposit_series(lines, now) {
        starts.insert("OpenRouter", start);
        series.insert("OpenRouter", points);
    }
    for points in series.values_mut() {
        points.sort_by_key(|p| p.2);
    }
    (series, starts)
}

/// pacing.py `pretty_model`.
pub fn pretty_model(m: &str) -> String {
    let m = m.rsplit('/').next().unwrap_or(m);
    if let Some(rest) = m.strip_prefix("claude-") {
        let p: Vec<&str> = rest.splitn(4, '-').collect();
        if p.len() >= 3
            && ["opus", "sonnet", "haiku", "fable"].contains(&p[0])
            && p[1].bytes().all(|b| b.is_ascii_digit())
            && p[2].bytes().all(|b| b.is_ascii_digit())
            && !p[1].is_empty()
            && !p[2].is_empty()
        {
            let mut name = p[0].to_string();
            name[..1].make_ascii_uppercase();
            return format!("{name} {}.{}", p[1], p[2]);
        }
    }
    m.to_string()
}

fn stamp(t: Time) -> String {
    t.format("%m-%d %H:%M").to_string()
}

/// pacing.py `models`.
pub fn models(lines: &[Value], starts: &BTreeMap<&str, Time>) -> Map<String, Value> {
    let mut out = Map::new();
    for a in ["Gemini-AG", "Gemini-GPT"] {
        let tail = starts.get(a).map_or(String::new(), |t| {
            format!(", resets {} UTC", stamp(*t + week()))
        });
        out.insert(a.into(), json!(format!("Antigravity pool{tail}")));
    }
    let mut latest: BTreeMap<String, (Time, String)> = BTreeMap::new();
    for r in lines {
        let (Some(a), Some(t)) = (s(r, "agent"), ts(r.get("ts"))) else {
            continue;
        };
        let model = r.get("model").filter(|m| super::hourly::truthy(m));
        let k = key(r.get("agent"));
        if let Some(m) = model
            && matches!(k, Some("Claude" | "Codex" | "Grok"))
            && Some(a) == k
            && latest.get(a).is_none_or(|x| t >= x.0)
        {
            let m = m.as_str().map_or_else(|| m.to_string(), str::to_string);
            latest.insert(a.into(), (t, pretty_model(&m)));
        }
    }
    for (a, (_, m)) in latest {
        out.insert(a, json!(m));
    }
    if let Some(start) = starts.get("OpenRouter").copied() {
        let or = |r: &&Value| s(r, "agent").is_some_and(|a| a.ends_with("-OR"));
        let spent: BTreeSet<&str> = lines
            .iter()
            .filter(or)
            .filter(|r| number(r.get("cost_usd")).is_some_and(|c| c > 0.0))
            .filter(|r| ts(r.get("ts")).is_some_and(|t| t >= start))
            .filter_map(|r| s(r, "agent"))
            .collect();
        let bal = lines
            .iter()
            .filter(|r| s(r, "event") == Some("balance") && opening(r))
            .filter_map(|r| Some((ts(r.get("ts"))?, number(r.get("usd_remaining"))?)))
            .max_by_key(|x| x.0)
            .map(|x| x.1);
        let cost: f64 = lines
            .iter()
            .filter(or)
            .filter(|r| ts(r.get("ts")).is_some_and(|t| t >= start))
            .filter_map(|r| number(r.get("cost_usd")))
            .sum();
        let money = match bal {
            Some(b) if b != 0.0 => format!(" \u{b7} ${cost:.2} of ${b:.2}"),
            _ => String::new(),
        };
        let who = if spent.is_empty() {
            "no deposit spend yet".to_string()
        } else {
            spent.into_iter().collect::<Vec<_>>().join(", ")
        };
        out.insert("OpenRouter".into(), json!(who + &money));
    }
    out
}

/// Python `round(x, 1)` closely enough for display.
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Python `format(x, 'g')`.
pub fn g(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let exp = x.abs().log10().floor() as i32;
    if !(-4..6).contains(&exp) {
        let t = format!("{:.5e}", x);
        let (m, e) = t.split_once('e').unwrap();
        let m = m.trim_end_matches('0').trim_end_matches('.');
        let e: i32 = e.parse().unwrap();
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let prec = (5 - exp).max(0) as usize;
    let t = format!("{x:.prec$}");
    if t.contains('.') {
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        t
    }
}

/// Python `str()` of a JSON number as Python would hold it.
fn py_num(v: f64, int: bool) -> String {
    if int {
        format!("{}", v as i64)
    } else if v.fract() == 0.0 && v.abs() < 1e16 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

fn band(a: &str) -> f64 {
    if key(Some(&json!(a))) == Some("Grok") {
        8.0
    } else {
        5.0
    }
}
fn target(t: f64) -> f64 {
    100.0 * t.clamp(0.0, 7.0) / 7.0
}
fn status(a: &str, gap: f64) -> &'static str {
    let b = band(a);
    if gap < -b {
        "behind"
    } else if gap > b {
        "ahead"
    } else {
        "inside band"
    }
}

/// pacing.py `action`.
pub fn action(a: &str, pct: &Value, t: f64, orch: Option<f64>) -> String {
    let p = pct.as_f64().unwrap_or(0.0);
    let k = key(Some(&json!(a)));
    let gap = round1(p - target(t));
    if t >= LAST_T && p < 100.0 {
        return "T-3h: smallest queued task".into();
    }
    if t >= CLOSEOUT_T && 100.0 - p > 5.0 {
        let left = py_num(round1(95.0 - p), pct.is_i64() || pct.is_u64());
        return format!("T-12h close-out: {left} points into queued coding, 5 kept for landings");
    }
    let b = band(a);
    if gap < -b {
        return match k {
            Some("Claude") => "behind: pull briefs forward, then Claude codes",
            Some("Grok") => "behind: small jobs queued",
            _ => "behind: pull briefs forward",
        }
        .into();
    }
    if gap > b {
        return if gap > 15.0 && k == Some("Claude") {
            "well ahead: orchestration only, lean"
        } else if k == Some("Claude") {
            "ahead: throttle, one run at a time"
        } else {
            "ahead: builds only"
        }
        .into();
    }
    if k == Some("Claude") && orch.is_some_and(|o| o > 25.0) && t >= 5.0 {
        return "orchestration over 25%: cut status chatter".into();
    }
    "carry on".into()
}

/// pacing.py `line`.
pub fn line(a: &str, pct: &Value, t: f64, orch: Option<f64>) -> String {
    let p = pct.as_f64().unwrap_or(0.0);
    let u = round1(target(t));
    let gap = round1(p - target(t));
    let sign = if gap >= 0.0 && !gap.is_sign_negative() {
        "+"
    } else {
        ""
    };
    let mut parts = vec![
        format!("{} {}% used", label(a), g(p)),
        format!("target {} (t={t:.1})", g(u)),
        format!("{sign}{} {}", g(gap), status(a, gap)),
    ];
    if let Some(o) = orch {
        parts.push(format!("orch {o:.0}%"));
    }
    parts.push(format!("next: {}", action(a, pct, t, orch)));
    parts.join(" \u{b7} ")
}

/// pacing.py `orchestration_share` over task ends of Claude.
pub fn orchestration_share(records: &[&Value]) -> Option<f64> {
    let (mut orch, mut total) = (0.0, 0.0);
    for r in records {
        if s(r, "event") != Some("task-end") || key(r.get("agent")) != Some("Claude") {
            continue;
        }
        let p = match r.get("points") {
            Some(Value::Bool(b)) => *b as u8 as f64,
            v => match number(v) {
                Some(x) => x,
                None => continue,
            },
        };
        if p < 0.0 {
            continue;
        }
        total += p;
        if !matches!(s(r, "role"), Some("code" | "review")) {
            orch += p;
        }
    }
    (total != 0.0).then(|| round1(100.0 * orch / total))
}

/// brief.py `pace_facts` without the SVG: lines, resets, series, starts, models.
pub fn chart(records: &[Value], now: Time) -> Value {
    let lines = readings(records);
    let (mut series, mut starts) = current_week(&lines, now);
    // Deposits have no weekly reset. The hourly agent rows carry their forecast.
    series.remove("OpenRouter");
    starts.remove("OpenRouter");
    let mut rows = Vec::new();
    for a in POOLS {
        if *a == "OpenRouter" {
            continue;
        }
        let points = &series[a];
        let Some((day, pct, _)) = points.last() else {
            rows.push(format!("{} n/r since its reset", label(a)));
            continue;
        };
        let orch = if *a == "Claude" {
            let start = starts[a];
            let week: Vec<&Value> = lines
                .iter()
                .filter(|r| ts(r.get("ts")).is_some_and(|t| start <= t && t <= now))
                .collect();
            orchestration_share(&week)
        } else {
            None
        };
        rows.push(line(a, pct, *day, orch));
    }
    let resets: Vec<String> = POOLS
        .iter()
        .filter_map(|a| {
            let t = starts.get(a)?;
            Some(format!(
                "{} {}",
                label(a).replace(" (deposit $)", ""),
                stamp(*t + week())
            ))
        })
        .collect();
    let iso = |t: &Time| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    json!({
        "lines": rows,
        "resets": if resets.is_empty() { String::new() } else { format!("Resets (UTC): {}.", resets.join(" \u{b7} ")) },
        "series": series.iter().map(|(a, pts)| (a.to_string(),
            json!(pts.iter().map(|(d, p, t)| json!([d, p, iso(t)])).collect::<Vec<_>>()))).collect::<Map<_, _>>(),
        "starts": starts.iter().map(|(a, t)| (a.to_string(), json!(iso(t)))).collect::<Map<_, _>>(),
        "models": models(&lines, &starts),
    })
}
