// SPDX-License-Identifier: BSD-3-Clause
//! The hourly report's committed-dollar value (A1-REPORTS, T601), ported
//! from planning tools/value.py and brief.py `value_facts`: each plan agent's
//! committed $ in the 24 hours (subscriptions price/30 a day used or not,
//! deposits metered + expiring, free 0) and its coded lines, for monitoring.
//! No ranking (owner 2026-12-20): no z, value %, σ or podium; ranking agents
//! against each other lives in the brief (planning tools/brief.py).
//! Market prices come from the market/prices.json cache only; the
//! report never fetches.

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::hourly::{agent_name, parse_time};

type Time = DateTime<Utc>;

/// A plans.md row.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub price: Option<f64>,
    pub period: String,
    pub approx: bool,
    pub shared: bool,
}

/// value.py `_base`: 'Gemini-GPT' -> 'Gemini-AG', 'Grok CLI' -> 'Grok'.
pub fn base(name: &str) -> String {
    let mut n = name.trim_end();
    if n.ends_with(')')
        && let Some(i) = n.find('(')
    {
        n = &n[..i];
    }
    match n.trim() {
        "Gemini-GPT" => "Gemini-AG".to_string(),
        x => agent_name(x),
    }
}

fn table(text: &str) -> &str {
    text.split("\n## ").next().unwrap_or("")
}
fn cells(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|c| c.trim().to_string())
        .collect()
}

/// value.py `read_plans`, in table order.
pub fn read_plans(text: &str) -> Vec<(String, Plan)> {
    let mut out: Vec<(String, Plan)> = Vec::new();
    for line in table(text).lines() {
        let c = cells(line);
        if c.len() < 4
            || !line.trim_start().starts_with('|')
            || c[0] == "Agent"
            || c[0].is_empty()
            || c[0].chars().all(|x| x == '-' || x == ':')
        {
            continue;
        }
        let shared = c[2].starts_with('(');
        let price = dollars(&c[2]);
        let plan = Plan {
            price: if shared { None } else { price.map(|p| p.1) },
            period: c[3].to_lowercase(),
            approx: price.is_some_and(|p| p.0),
            shared,
        };
        let name = base(&c[0]);
        match out.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = plan,
            None => out.push((name, plan)),
        }
    }
    out
}

/// `(~?)\$([0-9]+(?:\.[0-9]+)?)`: (approx, amount) of the first match.
fn dollars(s: &str) -> Option<(bool, f64)> {
    let b = s.as_bytes();
    for (i, _) in s.match_indices('$') {
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j == i + 1 {
            continue;
        }
        if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
            j += 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
        }
        return Some((i > 0 && b[i - 1] == b'~', s[i + 1..j].parse().ok()?));
    }
    None
}

/// brief.py `dropped_agents`: rows whose last cell starts "dropped".
pub fn dropped(text: &str) -> BTreeSet<String> {
    table(text)
        .lines()
        .filter(|l| l.starts_with('|'))
        .map(cells)
        .filter(|c| c.len() > 1 && c.last().unwrap().to_lowercase().starts_with("dropped"))
        .map(|c| agent_name(&c[0]))
        .collect()
}

/// value.py `kind`.
pub fn kind(p: &Plan) -> &'static str {
    if p.shared {
        "shared"
    } else if p.period.starts_with("free") || p.price == Some(0.0) {
        "free"
    } else if p.period.starts_with("prepaid") {
        "deposit"
    } else {
        "subscription"
    }
}

fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}
fn text<'a>(r: &'a Value, k: &str) -> Option<&'a str> {
    r.get(k)?.as_str()
}
fn time(r: &Value, k: &str) -> Option<Time> {
    parse_time(text(r, k)?)
}

/// value.py `committed_usd` for since < ts <= until.
pub fn committed_usd(
    records: &[Value],
    plans: &[(String, Plan)],
    since: Time,
    until: Time,
) -> Vec<(String, Option<f64>)> {
    let days = (until - since).num_microseconds().unwrap_or(0) as f64 / 86_400e6;
    let mut out = Vec::new();
    for (agent, p) in plans {
        let usd = match kind(p) {
            "shared" => continue,
            "free" => Some(0.0),
            "subscription" => p.price.map(|x| x / 30.0 * days),
            _ => {
                let (mut usd, mut expiring) = (0.0, None);
                for r in records {
                    if text(r, "agent").map(base).as_deref() != Some(agent.as_str()) {
                        continue;
                    }
                    let t = time(r, "ts");
                    if let (Some(t), Some(c)) = (t, number(r.get("cost_usd")))
                        && since < t
                        && t <= until
                    {
                        usd += c;
                    }
                    let x = (text(r, "event") == Some("balance"))
                        .then(|| time(r, "expires_at"))
                        .flatten();
                    if let (Some(x), Some(t), Some(left)) = (x, t, number(r.get("usd_remaining")))
                        && since < x
                        && x <= until
                        && t <= x
                    {
                        expiring = Some(left);
                    }
                }
                Some(usd + expiring.unwrap_or(0.0))
            }
        };
        out.push((agent.clone(), usd));
    }
    out
}

/// value.py `daily_budget`: monthly prices / days in the month.
pub fn daily_budget(plans: &[(String, Plan)], day: NaiveDate) -> f64 {
    let next = if day.month() == 12 {
        NaiveDate::from_ymd_opt(day.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(day.year(), day.month() + 1, 1)
    }
    .unwrap();
    let days = (next - day.with_day(1).unwrap()).num_days() as f64;
    plans
        .iter()
        .filter(|(_, p)| p.period == "monthly")
        .filter_map(|(_, p)| p.price.filter(|x| *x != 0.0))
        .sum::<f64>()
        / days
}

/// value.py `tokens_per_line`: (fresh in, out, runs, cached in). Cached
/// reads (`in` - `fresh_in`) are kept apart so they are priced at the
/// cache-read rate, as ledger/cost.rs prices runs (T618).
pub fn tokens_per_line(records: &[Value]) -> (Option<f64>, Option<f64>, u64, f64) {
    let mut lines: BTreeMap<&str, f64> = BTreeMap::new();
    for r in records {
        if text(r, "event") == Some("outcome")
            && text(r, "result") == Some("landed")
            && let Some(id) = text(r, "run_id").filter(|x| !x.is_empty())
        {
            let n = |k| number(r.get(k)).unwrap_or(0.0);
            lines.insert(id, n("landed_added") + n("landed_removed"));
        }
    }
    let (mut tin, mut tout, mut n, mut total, mut cached) = (0.0, 0.0, 0, 0.0, 0.0);
    for r in records {
        let Some(tok) = r.get("tokens").and_then(Value::as_object) else {
            continue;
        };
        let all = number(tok.get("in"));
        let i = match tok.get("fresh_in") {
            Some(v) if !v.is_null() => number(Some(v)),
            _ => all,
        };
        let o = number(tok.get("out"));
        let l = text(r, "run_id").and_then(|id| lines.get(id)).copied();
        if matches!(text(r, "event"), Some("end" | "task-end"))
            && let (Some(l), Some(i), Some(o)) = (l.filter(|x| *x != 0.0), i, o)
        {
            tin += i;
            cached += (all.unwrap_or(i) - i).max(0.0);
            tout += o;
            n += 1;
            total += l;
        }
    }
    if total != 0.0 {
        (Some(tin / total), Some(tout / total), n, cached / total)
    } else {
        (None, None, 0, 0.0)
    }
}

/// value.py `value_ratio`: lines x market $ per line / committed $.
pub fn value_ratio(lines: f64, usd: Option<f64>, mpl: Option<f64>) -> Option<f64> {
    match (usd, mpl) {
        (Some(u), Some(m)) if lines != 0.0 && u > 0.0 && m != 0.0 => Some(lines * m / u),
        _ => None,
    }
}

/// The market cache (market/prices.json), read only.
pub fn market(root: &Path) -> Option<Value> {
    let v: Value = serde_json::from_str(
        &crate::bounded::read_text(
            &crate::store::market_prices(root),
            crate::bounded::STATE_MAX,
        )
        .ok()?,
    )
    .ok()?;
    v.as_object().filter(|o| !o.is_empty())?;
    Some(v)
}

#[derive(Default)]
struct Attempt<'a> {
    start: Option<&'a Value>,
    end: Option<&'a Value>,
    outcome: Option<&'a Value>,
    balance: Option<&'a Value>,
    daily_cap: bool,
    spend_cap: bool,
}

#[derive(Default)]
struct Accepted<'a> {
    tasks: BTreeSet<&'a str>,
    missing_task: bool,
    lines: u128,
    spend: f64,
    unknown: bool,
    daily_cap: bool,
    spend_cap: bool,
}

impl Accepted<'_> {
    fn figures(&self) -> Value {
        use crate::history::ratio;
        let usd = (!self.unknown).then_some(self.spend);
        let tasks = (!self.missing_task).then_some(self.tasks.len());
        json!({
            "usd": usd, "accepted_tasks": tasks, "landed_lines": u64::try_from(self.lines).ok(),
            "usd_per_accepted_task": tasks.and_then(|n| ratio(usd, n as f64)),
            "usd_per_landed_line": ratio(usd, self.lines as f64),
            "daily_cap_reached": self.daily_cap, "spend_cap_reached": self.spend_cap,
        })
    }
}

/// Charge every attempt completed in (since, until], including failed retries.
/// Join by run ID before grouping so starts can precede the window and later
/// outcomes and cap flags cannot leak into historical reports.
fn accepted_cost(records: &[Value], since: Time, until: Time) -> Value {
    let mut runs = BTreeMap::<&str, Attempt>::new();
    let mut standalone = Vec::new();
    for r in records {
        let Some(ts) = time(r, "ts").filter(|t| *t <= until) else {
            continue;
        };
        let Some(id) = text(r, "run_id").filter(|s| !s.is_empty()) else {
            if ts > since && text(r, "event") == Some("task-end") {
                standalone.push(Attempt {
                    end: Some(r),
                    ..Default::default()
                });
            }
            continue;
        };
        let run = runs.entry(id).or_default();
        match text(r, "event") {
            Some("start" | "task-start") => run.start = Some(r),
            Some("end" | "task-end") if ts > since => run.end = Some(r),
            Some("outcome") if ts > since => run.outcome = Some(r),
            Some("balance") if r.get("cost_usd").is_some() => run.balance = Some(r),
            Some("flag") if ts > since => match text(r, "flag") {
                Some("daily_cap") => run.daily_cap = true,
                Some("spend_cap") => run.spend_cap = true,
                _ => {}
            },
            _ => {}
        }
    }
    let mut agents = BTreeMap::<String, (Accepted, BTreeMap<&str, Accepted>)>::new();
    for run in runs.values().chain(&standalone) {
        let Some(end) = run.end else { continue };
        let outcome = run
            .outcome
            .or_else(|| (end["event"] == "task-end").then_some(end));
        let field = |key| {
            [Some(end), run.start, run.outcome]
                .into_iter()
                .flatten()
                .find_map(|r| text(r, key).filter(|s| !s.trim().is_empty()))
        };
        let Some(agent) = field("agent") else {
            continue;
        };
        let (total, models) = agents.entry(base(agent)).or_default();
        let model = models
            .entry(field("model").unwrap_or("unknown"))
            .or_default();
        let cost = end
            .get("usd")
            .or_else(|| end.get("cost_usd"))
            .or_else(|| run.balance?.get("cost_usd"))
            .filter(|_| text(end, "usd_source") != Some("unknown"))
            .and_then(crate::history::amount);
        for row in [total, model] {
            row.daily_cap |= run.daily_cap || end["daily_cap_reached"] == true;
            row.spend_cap |= run.spend_cap || end["spend_cap_reached"] == true;
            match cost {
                Some(c) => row.spend += c,
                None => row.unknown = true,
            }
            if let Some(outcome) = outcome.filter(|o| o["result"] == "landed") {
                if let Some(task) = field("task") {
                    row.tasks.insert(task);
                } else {
                    row.missing_task = true;
                }
                for key in ["landed_added", "landed_removed"] {
                    row.lines += u128::from(outcome[key].as_u64().unwrap_or(0));
                }
            }
        }
    }
    agents
        .into_iter()
        .map(|(agent, (total, models))| {
            let mut row = total.figures();
            row["models"] = models
                .into_iter()
                .map(|(m, v)| (m.to_owned(), v.figures()))
                .collect();
            (agent, row)
        })
        .collect()
}

/// brief.py `value_facts`' value figures. `coded` = the 24 hours' Coded-By
/// lines per agent, `day_coded` = 14 days of them per Pacific day, `landed`
/// = tasks landed in the 24 hours, `ledger` = the ledger figures (shown
/// beside, never used for value).
#[allow(clippy::too_many_arguments)]
pub fn facts(
    root: &Path,
    records: &[Value],
    since: Time,
    until: Time,
    landed: u64,
    coded: &BTreeMap<String, u64>,
    day_coded: &BTreeMap<(NaiveDate, String), u64>,
    ledger: Option<&Value>,
) -> Value {
    let text = crate::bounded::read_text(
        &crate::store::config(root, "plans.md"),
        crate::bounded::STATE_MAX,
    )
    .unwrap_or_default();
    let gone = dropped(&text);
    let plans: Vec<_> = read_plans(&text)
        .into_iter()
        .filter(|(a, _)| !gone.contains(a))
        .collect();
    let kinds: BTreeMap<&str, &str> = plans.iter().map(|(a, p)| (a.as_str(), kind(p))).collect();
    let used: Vec<(String, Option<f64>, bool)> = committed_usd(records, &plans, since, until)
        .into_iter()
        .map(|(a, u)| {
            let exact = kinds[a.as_str()] != "subscription";
            (a, u, exact)
        })
        .collect();
    let known: Vec<f64> = used.iter().filter_map(|x| x.1).collect();
    let total = (!known.is_empty()).then(|| known.iter().sum::<f64>());
    let mkt = market(root);
    // The log's tokens per line (fresh input, value.py), never records.db's:
    // brief.py keeps value on the log figures (T598) and shows the ledger's
    // only as its own line (`ledger_tokens_per_line`, `ledger_market_per_line`).
    let tpl = tokens_per_line(records);
    let mpl = match (&mkt, tpl) {
        (Some(m), (Some(i), Some(o), _, c)) => {
            let rate_in = number(m.get("in")).unwrap_or(f64::NAN);
            Some(crate::ledger::cost::input_cost(
                i,
                c,
                o,
                (rate_in, number(m.get("out")).unwrap_or(f64::NAN)),
                crate::ledger::cost::cache_fraction(rate_in, number(m.get("cache_read"))),
            ))
        }
        _ => None,
    };
    let ledger_tpl = ledger
        .and_then(|l| l.get("tokens_per_line"))
        .cloned()
        .unwrap_or(Value::Null);
    let ledger_mpl = ledger
        .and_then(|l| l.get("market_per_line"))
        .cloned()
        .unwrap_or(Value::Null);
    // Monitoring only (owner 2026-12-20): no z, value %, sigma or podium here;
    // ranking agents against each other lives in the brief (tools/brief.py).
    let _ = day_coded;
    let mut agents = Map::new();
    for (a, usd, exact) in &used {
        let lines = coded.get(a).copied().unwrap_or(0);
        agents.insert(
            a.clone(),
            json!({"usd": usd, "exact": exact, "lines": lines}),
        );
    }
    json!({
        "used": total, "partial": used.iter().any(|x| x.1.is_none()),
        "budget": daily_budget(&plans, crate::brief::pacific(until)),
        "accepted_cost": accepted_cost(records, since, until),
        "per_task": match total { Some(t) if t != 0.0 && landed > 0 => Some(t / landed as f64), _ => None },
        "agents": agents, "market_per_line": mpl,
        "tokens_per_line": {"in": tpl.0, "cached": tpl.3, "out": tpl.1, "runs": tpl.2},
        "ledger_tokens_per_line": ledger_tpl, "ledger_market_per_line": ledger_mpl,
        "market": mkt.map(|m| json!({"in": m.get("in"), "out": m.get("out"),
                                     "date": m.get("date"), "models": m.get("models")})),
    })
}

#[cfg(test)]
#[allow(clippy::useless_vec)]
mod tests {
    use super::*;
    use std::fs;

    fn t(s: &str) -> Time {
        parse_time(s).unwrap()
    }

    fn near(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol, "{a} vs {b}");
    }

    fn plan(price: Option<f64>, period: &str, shared: bool) -> Plan {
        Plan {
            price,
            period: period.to_string(),
            approx: false,
            shared,
        }
    }

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new(tag: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("aeon-value-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn put(&self, rel: &str, body: &str) {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const PLANS: &str = "| Agent | Role | Price | Period |\n|---|---|---|---|\n\
        | Codex | coder | $200 | monthly |\n\
        | Grok CLI | coder | ~$30.50 | Monthly |\n\
        | Qwen | coder | $0 | prepaid |\n\
        | Gemini-GPT | coder | (shared with Codex) | monthly |\n\
        \n## Notes\n| Bogus | a | $1 | monthly |\n";

    #[test]
    fn base_strips_parens_and_aliases() {
        assert_eq!(base("Gemini-GPT"), "Gemini-AG");
        assert_eq!(base("Grok CLI"), "Grok");
        assert_eq!(base("Codex (ChatGPT)  "), "Codex");
        assert_eq!(base("codex"), "Codex");
        assert_eq!(base("Unknown Thing"), "Unknown Thing");
        assert_eq!(base(""), "");
        assert_eq!(base("(x)"), "");
    }

    #[test]
    fn read_plans_parses_rows() {
        let p = read_plans(PLANS);
        let names: Vec<&str> = p.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, ["Codex", "Grok", "Qwen-OR", "Gemini-AG"]);
        assert_eq!(p[0].1, plan(Some(200.0), "monthly", false));
        assert_eq!(p[1].1.price, Some(30.5));
        assert!(p[1].1.approx);
        assert_eq!(p[1].1.period, "monthly");
        assert_eq!(p[2].1.price, Some(0.0));
        assert!(p[3].1.shared);
        assert_eq!(p[3].1.price, None);
    }

    #[test]
    fn read_plans_skips_alignment_rows_and_junk() {
        let text = "| Agent | Role | Price | Period |\n|:---|---:|:---:|---|\n\
                    | | x | $1 | monthly |\n| Only | three | cells |\nnot a row | a | b | c\n\
                    | Codex | coder | $10 | monthly |\n";
        let p = read_plans(text);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].0, "Codex");
        assert!(read_plans("").is_empty());
    }

    #[test]
    fn read_plans_later_row_replaces_in_place() {
        let text =
            "| A | r | $1 | monthly |\n| Codex | r | $5 | monthly |\n| Codex | r | $7 | weekly |\n";
        let p = read_plans(text);
        assert_eq!(p.len(), 2);
        assert_eq!(p[1].0, "Codex");
        assert_eq!(p[1].1.price, Some(7.0));
        assert_eq!(p[1].1.period, "weekly");
    }

    #[test]
    fn dollars_finds_first_amount() {
        assert_eq!(dollars("$5"), Some((false, 5.0)));
        assert_eq!(dollars("~$12.25 a month"), Some((true, 12.25)));
        assert_eq!(dollars("free, then $.5 or $7"), Some((false, 7.0)));
        assert_eq!(dollars("$5."), Some((false, 5.0)));
        assert_eq!(dollars("$"), None);
        assert_eq!(dollars("no price"), None);
        assert_eq!(dollars("$abc"), None);
        assert_eq!(dollars(""), None);
        assert_eq!(dollars("é$3"), Some((false, 3.0)));
    }

    #[test]
    fn dropped_reads_last_cell() {
        let text = "| Agent | Role | Price | Status |\n|---|---|---|---|\n\
                    | Nemotron | x | $1 | Dropped 2026-12-16 |\n\
                    | Codex | x | $1 | active |\n| grok cli | x | $1 | dropped |\n\
                    ## Later\n| Qwen | x | $1 | dropped |\n";
        let d = dropped(text);
        assert_eq!(
            d.into_iter().collect::<Vec<_>>(),
            ["Grok".to_string(), "Nemotron-OR".to_string()]
        );
        assert!(dropped("").is_empty());
    }

    #[test]
    fn kind_classifies() {
        assert_eq!(kind(&plan(Some(20.0), "monthly", true)), "shared");
        assert_eq!(kind(&plan(Some(20.0), "free tier", false)), "free");
        assert_eq!(kind(&plan(Some(0.0), "monthly", false)), "free");
        assert_eq!(kind(&plan(Some(5.0), "prepaid", false)), "deposit");
        assert_eq!(kind(&plan(Some(20.0), "monthly", false)), "subscription");
        assert_eq!(kind(&plan(None, "monthly", false)), "subscription");
    }

    #[test]
    fn committed_usd_by_kind() {
        let since = t("2026-12-01T00:00:00Z");
        let until = t("2026-12-01T12:00:00Z");
        let plans = vec![
            ("Codex".to_string(), plan(Some(60.0), "monthly", false)),
            ("Grok".to_string(), plan(None, "monthly", false)),
            ("Gemini-AG".to_string(), plan(None, "monthly", true)),
            ("GLM-OR".to_string(), plan(Some(0.0), "free", false)),
            ("Qwen-OR".to_string(), plan(Some(10.0), "prepaid", false)),
        ];
        let recs = vec![
            json!({"agent": "Qwen", "ts": "2026-12-01T00:00:00Z", "cost_usd": 0.5}),
            json!({"agent": "Qwen", "ts": "2026-12-01T03:00:00Z", "cost_usd": 1.25}),
            json!({"agent": "qwen", "ts": "2026-12-01T12:00:00Z", "cost_usd": 2.0}),
            json!({"agent": "Qwen", "ts": "2026-12-01T12:00:01Z", "cost_usd": 9.0}),
            json!({"agent": "Qwen", "ts": "2026-12-01T05:00:00Z", "cost_usd": "7"}),
            json!({"agent": "Codex", "ts": "2026-12-01T05:00:00Z", "cost_usd": 100.0}),
            json!({"agent": "Qwen", "event": "balance", "ts": "2026-12-01T06:00:00Z",
                   "expires_at": "2026-12-01T10:00:00Z", "usd_remaining": 4.0}),
            json!({"agent": "Qwen", "event": "balance", "ts": "2026-12-01T06:00:00Z",
                   "expires_at": "2026-12-05T10:00:00Z", "usd_remaining": 50.0}),
        ];
        let got = committed_usd(&recs, &plans, since, until);
        let names: Vec<&str> = got.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, ["Codex", "Grok", "GLM-OR", "Qwen-OR"]);
        near(got[0].1.unwrap(), 1.0, 1e-9);
        assert_eq!(got[1].1, None);
        assert_eq!(got[2].1, Some(0.0));
        near(got[3].1.unwrap(), 1.25 + 2.0 + 4.0, 1e-9);
        // a different window length scales the subscription share
        let day = committed_usd(&[], &plans, since, since + chrono::Duration::hours(24));
        near(day[0].1.unwrap(), 2.0, 1e-9);
        let none = committed_usd(&[], &plans, since, since);
        near(none[0].1.unwrap(), 0.0, 1e-12);
    }

    #[test]
    fn committed_usd_expiry_must_follow_balance_time() {
        let since = t("2026-12-01T00:00:00Z");
        let until = t("2026-12-02T00:00:00Z");
        let plans = vec![("Qwen-OR".to_string(), plan(Some(10.0), "prepaid", false))];
        let recs = vec![json!({"agent": "Qwen", "event": "balance",
            "ts": "2026-12-01T20:00:00Z", "expires_at": "2026-12-01T10:00:00Z",
            "usd_remaining": 3.0})];
        let got = committed_usd(&recs, &plans, since, until);
        assert_eq!(got[0].1, Some(0.0));
    }

    #[test]
    fn daily_budget_divides_by_month_length() {
        let plans = vec![
            ("A".to_string(), plan(Some(28.0), "monthly", false)),
            ("B".to_string(), plan(Some(56.0), "monthly", false)),
            ("C".to_string(), plan(Some(900.0), "weekly", false)),
            ("D".to_string(), plan(None, "monthly", false)),
        ];
        let d = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd).unwrap();
        near(daily_budget(&plans, d(2027, 2, 14)), 3.0, 1e-12);
        near(daily_budget(&plans, d(2028, 2, 29)), 84.0 / 29.0, 1e-12);
        near(daily_budget(&plans, d(2026, 12, 31)), 84.0 / 31.0, 1e-12);
        near(daily_budget(&plans, d(2026, 4, 1)), 84.0 / 30.0, 1e-12);
        assert_eq!(daily_budget(&[], d(2026, 12, 1)), 0.0);
    }

    #[test]
    fn tokens_per_line_prices_fresh_and_cached() {
        let recs = vec![
            json!({"event": "outcome", "result": "landed", "run_id": "a",
                   "landed_added": 30, "landed_removed": 10}),
            json!({"event": "end", "run_id": "a",
                   "tokens": {"in": 1000, "fresh_in": 400, "out": 200}}),
            json!({"event": "outcome", "result": "landed", "run_id": "c", "landed_added": 20}),
            json!({"event": "task-end", "run_id": "c", "tokens": {"in": 100, "out": 50}}),
            json!({"event": "outcome", "result": "failed", "run_id": "b", "landed_added": 99}),
            json!({"event": "end", "run_id": "b", "tokens": {"in": 5000, "out": 5000}}),
            json!({"event": "start", "run_id": "a", "tokens": {"in": 7000, "out": 7000}}),
            json!({"event": "end", "run_id": "zzz", "tokens": {"in": 7000, "out": 7000}}),
        ];
        let (i, o, n, c) = tokens_per_line(&recs);
        near(i.unwrap(), 500.0 / 60.0, 1e-9);
        near(o.unwrap(), 250.0 / 60.0, 1e-9);
        assert_eq!(n, 2);
        near(c, 600.0 / 60.0, 1e-9);
    }

    #[test]
    fn tokens_per_line_empty_and_unusable() {
        assert_eq!(tokens_per_line(&[]), (None, None, 0, 0.0));
        let zero = vec![
            json!({"event": "outcome", "result": "landed", "run_id": "a"}),
            json!({"event": "end", "run_id": "a", "tokens": {"in": 10, "out": 10}}),
        ];
        assert_eq!(tokens_per_line(&zero), (None, None, 0, 0.0));
        let no_out = vec![
            json!({"event": "outcome", "result": "landed", "run_id": "a", "landed_added": 5}),
            json!({"event": "end", "run_id": "a", "tokens": {"in": 10}}),
        ];
        assert_eq!(tokens_per_line(&no_out), (None, None, 0, 0.0));
        let empty_id = vec![
            json!({"event": "outcome", "result": "landed", "run_id": "", "landed_added": 5}),
            json!({"event": "end", "run_id": "", "tokens": {"in": 10, "out": 10}}),
        ];
        assert_eq!(tokens_per_line(&empty_id), (None, None, 0, 0.0));
        let null_fresh = vec![
            json!({"event": "outcome", "result": "landed", "run_id": "a", "landed_removed": 4}),
            json!({"event": "end", "run_id": "a",
                   "tokens": {"in": 8, "fresh_in": null, "out": 2}}),
        ];
        assert_eq!(tokens_per_line(&null_fresh), (Some(2.0), Some(0.5), 1, 0.0));
        // fresh above total never yields negative cached
        let odd = vec![
            json!({"event": "outcome", "result": "landed", "run_id": "a", "landed_added": 2}),
            json!({"event": "end", "run_id": "a",
                   "tokens": {"in": 4, "fresh_in": 10, "out": 2}}),
        ];
        assert_eq!(tokens_per_line(&odd), (Some(5.0), Some(1.0), 1, 0.0));
    }

    #[test]
    fn value_ratio_guards() {
        near(value_ratio(10.0, Some(5.0), Some(2.0)).unwrap(), 4.0, 1e-12);
        near(value_ratio(3.0, Some(0.5), Some(7.0)).unwrap(), 42.0, 1e-12);
        assert_eq!(value_ratio(0.0, Some(5.0), Some(2.0)), None);
        assert_eq!(value_ratio(10.0, Some(0.0), Some(2.0)), None);
        assert_eq!(value_ratio(10.0, Some(-1.0), Some(2.0)), None);
        assert_eq!(value_ratio(10.0, Some(5.0), Some(0.0)), None);
        assert_eq!(value_ratio(10.0, None, Some(2.0)), None);
        assert_eq!(value_ratio(10.0, Some(5.0), None), None);
    }

    #[test]
    fn market_reads_only_non_empty_objects() {
        let none = Dir::new("market-none");
        assert!(market(&none.0).is_none());
        for (tag, body) in [
            ("empty", "{}"),
            ("array", "[1]"),
            ("bad", "{not json"),
            ("blank", ""),
        ] {
            let d = Dir::new(&format!("market-{tag}"));
            d.put("market/prices.json", body);
            assert!(market(&d.0).is_none(), "{tag}");
        }
        let d = Dir::new("market-ok");
        d.put("market/prices.json", r#"{"in": 3e-6, "out": 1.5e-5}"#);
        let m = market(&d.0).unwrap();
        assert_eq!(m["out"], json!(1.5e-5));
    }

    #[test]
    fn accepted_cost_joins_runs_and_charges_retries() {
        let recs = vec![
            json!({"event": "start", "run_id": "r1", "ts": "2026-12-01T06:00:00Z",
                   "agent": "Codex", "model": "m1", "task": "T1"}),
            json!({"event": "end", "run_id": "r1", "ts": "2026-12-01T08:00:00Z", "usd": 2.0}),
            json!({"event": "outcome", "run_id": "r1", "ts": "2026-12-01T08:00:00Z",
                   "result": "landed", "landed_added": 30, "landed_removed": 10}),
            json!({"event": "start", "run_id": "r2", "ts": "2026-12-01T08:30:00Z",
                   "agent": "Codex", "model": "m1", "task": "T1"}),
            json!({"event": "end", "run_id": "r2", "ts": "2026-12-01T09:00:00Z", "usd": 1.0}),
            json!({"event": "outcome", "run_id": "r2", "ts": "2026-12-01T09:00:00Z",
                   "result": "failed", "landed_added": 500}),
            // ended before the window: not charged
            json!({"event": "start", "run_id": "r3", "ts": "2026-12-01T05:00:00Z",
                   "agent": "Codex", "task": "T0"}),
            json!({"event": "end", "run_id": "r3", "ts": "2026-12-01T06:30:00Z", "usd": 50.0}),
            // ended after the window: not charged
            json!({"event": "end", "run_id": "r4", "ts": "2026-12-01T13:00:00Z",
                   "agent": "Codex", "usd": 70.0}),
            // flag before the window does not leak in
            json!({"event": "start", "run_id": "r5", "ts": "2026-12-01T06:00:00Z",
                   "agent": "Grok", "task": "T5"}),
            json!({"event": "flag", "run_id": "r5", "ts": "2026-12-01T06:30:00Z",
                   "flag": "daily_cap"}),
            json!({"event": "end", "run_id": "r5", "ts": "2026-12-01T08:00:00Z", "usd": 1.0}),
            json!({"event": "start", "run_id": "r6", "ts": "2026-12-01T08:00:00Z",
                   "agent": "Claude", "task": "T6"}),
            json!({"event": "flag", "run_id": "r6", "ts": "2026-12-01T09:00:00Z",
                   "flag": "spend_cap"}),
            json!({"event": "end", "run_id": "r6", "ts": "2026-12-01T10:00:00Z", "usd": 0.25}),
            // standalone task-end
            json!({"event": "task-end", "ts": "2026-12-01T10:00:00Z", "agent": "Grok Bot",
                   "task": "T9", "result": "landed", "landed_added": 5, "usd": 0.5}),
        ];
        let got = accepted_cost(&recs, t("2026-12-01T07:00:00Z"), t("2026-12-01T12:00:00Z"));
        let c = &got["Codex"];
        near(c["usd"].as_f64().unwrap(), 3.0, 1e-12);
        assert_eq!(c["accepted_tasks"], json!(1));
        assert_eq!(c["landed_lines"], json!(40));
        near(c["usd_per_accepted_task"].as_f64().unwrap(), 3.0, 1e-12);
        near(c["usd_per_landed_line"].as_f64().unwrap(), 0.075, 1e-12);
        assert_eq!(c["daily_cap_reached"], json!(false));
        near(c["models"]["m1"]["usd"].as_f64().unwrap(), 3.0, 1e-12);
        assert_eq!(got["Grok"]["daily_cap_reached"], json!(false));
        assert_eq!(got["Grok"]["accepted_tasks"], json!(0));
        assert_eq!(got["Grok"]["usd_per_accepted_task"], Value::Null);
        assert_eq!(got["Claude"]["spend_cap_reached"], json!(true));
        assert_eq!(got["Claude"]["daily_cap_reached"], json!(false));
        assert_eq!(got["Claude"]["models"]["unknown"]["usd"], json!(0.25));
        let cur = &got["Cursor"];
        assert_eq!(cur["usd"], json!(0.5));
        assert_eq!(cur["accepted_tasks"], json!(1));
        assert_eq!(cur["landed_lines"], json!(5));
        assert_eq!(got.as_object().unwrap().len(), 4);
    }

    #[test]
    fn accepted_cost_unknown_cost_and_missing_task() {
        let since = t("2026-12-01T00:00:00Z");
        let until = t("2026-12-02T00:00:00Z");
        let recs = vec![
            json!({"event": "end", "run_id": "a", "ts": "2026-12-01T01:00:00Z",
                   "agent": "Codex", "usd": 1.0}),
            json!({"event": "outcome", "run_id": "a", "ts": "2026-12-01T01:00:00Z",
                   "result": "landed", "landed_added": 4}),
            json!({"event": "end", "run_id": "b", "ts": "2026-12-01T02:00:00Z",
                   "agent": "Codex", "usd": 9.0, "usd_source": "unknown", "task": "T2"}),
            json!({"event": "end", "run_id": "c", "ts": "2026-12-01T03:00:00Z",
                   "usd": 1.0}),
        ];
        let got = accepted_cost(&recs, since, until);
        let c = &got["Codex"];
        assert_eq!(c["usd"], Value::Null);
        assert_eq!(c["accepted_tasks"], Value::Null);
        assert_eq!(c["landed_lines"], json!(4));
        assert_eq!(c["usd_per_landed_line"], Value::Null);
        assert_eq!(got.as_object().unwrap().len(), 1);
        assert_eq!(accepted_cost(&[], since, until), json!({}));
        let bad = vec![json!({"event": "end", "run_id": "a", "ts": "nonsense", "agent": "X"})];
        assert_eq!(accepted_cost(&bad, since, until), json!({}));
    }

    #[test]
    fn facts_without_files_is_empty_but_well_formed() {
        let root = Path::new("no-such-dir-aeon-value-facts");
        let f = facts(
            root,
            &[],
            t("2026-12-01T00:00:00Z"),
            t("2026-12-02T00:00:00Z"),
            3,
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
        );
        assert_eq!(f["used"], Value::Null);
        assert_eq!(f["partial"], json!(false));
        assert_eq!(f["per_task"], Value::Null);
        assert_eq!(f["agents"], json!({}));
        assert!(f.get("podium").is_none() && f.get("sigma").is_none() && f.get("z").is_none());
        assert_eq!(f["market"], Value::Null);
        assert_eq!(f["market_per_line"], Value::Null);
        assert_eq!(f["tokens_per_line"]["runs"], json!(0));
    }

    #[test]
    fn facts_commits_subscription_and_skips_dropped() {
        let d = Dir::new("facts-plans");
        d.put(
            "config/plans.md",
            "| Agent | Role | Price | Period |\n|---|---|---|---|\n\
             | Codex | coder | $300 | monthly |\n\
             | Old | coder | $10 | dropped |\n",
        );
        let f = facts(
            &d.0,
            &[],
            t("2026-12-02T00:00:00Z"),
            t("2026-12-03T00:00:00Z"),
            4,
            &BTreeMap::new(),
            &BTreeMap::new(),
            Some(&json!({"tokens_per_line": 12, "market_per_line": 0.5})),
        );
        near(f["used"].as_f64().unwrap(), 10.0, 1e-9);
        near(f["per_task"].as_f64().unwrap(), 2.5, 1e-9);
        assert_eq!(f["partial"], json!(false));
        let a = f["agents"].as_object().unwrap();
        assert_eq!(a.len(), 1);
        near(a["Codex"]["usd"].as_f64().unwrap(), 10.0, 1e-9);
        assert_eq!(a["Codex"]["exact"], json!(false));
        assert_eq!(a["Codex"]["ratio"], Value::Null);
        near(f["budget"].as_f64().unwrap(), 300.0 / 31.0, 1e-9);
        assert_eq!(f["ledger_tokens_per_line"], json!(12));
        assert_eq!(f["ledger_market_per_line"], json!(0.5));
    }
}
