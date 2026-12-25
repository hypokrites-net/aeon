// SPDX-License-Identifier: BSD-3-Clause
//! What each run cost, and how orchestration is shared over the tasks.
//!
//! After `db::build`, `apply` prices every run and orchestration row and
//! writes the `price` and `task_cost` tables:
//! - run usd: exact when the run's `end` record carries `usd` (or
//!   `cost_usd`); else tokens × the agent's per-token price from
//!   config/plans.md (`estimated:plan`); else tokens × the daily market
//!   average from market/prices.json (`estimated:market`); else NULL
//!   (`unknown`). Input is priced in two parts: fresh input
//!   (`tokens.fresh_in`) at the full input rate and cached reads
//!   (`tokens.in` - `fresh_in`) at the cache-read rate: the market's
//!   `cache_read` $ per token when market/prices.json gives one, else
//!   [`CACHE_READ_FRACTION`] × the input rate. With no `fresh_in` all input
//!   counts as fresh. The L/10¢ report and the hourly value use the same split.
//! - orchestration usd (Claude, a subscription): tokens × market average.
//!   Each row is split equally over the tasks in `serves`, or charged to
//!   its own task when it serves none.
//! - task true cost = its runs + its failed attempts + its orchestration
//!   share. A run failed when its outcome is not `landed`, or, with no
//!   outcome, when it exited non-zero. Task costs sum to the ledger total.

use crate::bounded::{JSONL_MAX, STATE_MAX, read_text};
use crate::names::agent_name;
use crate::strike::{Left, Strikes};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS task_cost (task TEXT PRIMARY KEY, runs INTEGER, run_usd REAL,
  failed INTEGER, failed_usd REAL, fix_rounds INTEGER, orchestration_usd REAL,
  unknown_runs INTEGER, true_usd REAL, failed_unknown INTEGER);
";

type RunRow = (
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<i64>,
    Option<f64>,
    Option<String>,
);
struct OrchRow {
    run: String,
    task: Option<String>,
    tokens: Tokens,
    serves: Option<String>,
    cached: i64,
    total: Option<i64>,
    duration: Option<f64>,
    // Legacy task-start/end pairs have no estimate flag.
    est: Option<bool>,
}

impl OrchRow {
    /// `monthly` is what the plan costs, None when no plan is recorded.
    fn price(
        &self,
        market: Option<&Market>,
        monthly: Option<f64>,
    ) -> (Option<f64>, &'static str, bool) {
        let Some(est) = self.est else {
            let (usd, src) = price_tokens(self.tokens, None, market);
            return (usd, src, false);
        };
        if let Some(m) = market {
            if let Some(total) = self.total {
                return (
                    Some(total as f64 * m.input * m.cache_fraction()),
                    "estimated:market-total",
                    true,
                );
            }
            let input = self.tokens.input.unwrap_or_default();
            let output = self.tokens.output.unwrap_or_default();
            if input > 0 || output > 0 {
                let usd = input_cost(
                    input as f64 - self.cached as f64,
                    self.cached as f64,
                    output as f64,
                    (m.input, m.output),
                    m.cache_fraction(),
                );
                return (Some(usd), "estimated:market", est);
            }
        }
        match (self.duration, monthly) {
            (Some(seconds), Some(monthly)) if seconds > 0.0 => (
                Some(seconds / 3600.0 * monthly / 730.0),
                "estimated:plan-hour",
                true,
            ),
            _ => (None, "unknown", true),
        }
    }
}

/// One config/plans.md row: monthly plan price and per-token prices ($ per 1M).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub agent: String,
    pub date: Option<String>,
    pub plan_usd: Option<f64>,
    pub in_per_m: Option<f64>,
    pub out_per_m: Option<f64>,
    /// "$Z per 1M in + 1M out": split by the market's in:out ratio.
    pub combined_per_m: Option<f64>,
}

/// Cached input reads cost this fraction of the input rate when the market
/// gives no cache-read price (Anthropic, OpenAI and DeepSeek list cache hits
/// at about a tenth of fresh input).
pub const CACHE_READ_FRACTION: f64 = 0.1;

/// Daily market average, $ per token.
#[derive(Debug, Clone, PartialEq)]
pub struct Market {
    pub date: String,
    pub input: f64,
    pub output: f64,
    /// Cache-read $ per token, when the market file gives one.
    pub cache_read: Option<f64>,
}

impl Market {
    /// Cache-read rate as a fraction of the input rate.
    pub fn cache_fraction(&self) -> f64 {
        cache_fraction(self.input, self.cache_read)
    }
}

/// `cache_read / input` when both are known and positive, else [`CACHE_READ_FRACTION`].
pub fn cache_fraction(input: f64, cache_read: Option<f64>) -> f64 {
    match cache_read {
        Some(c) if input > 0.0 && c >= 0.0 => c / input,
        _ => CACHE_READ_FRACTION,
    }
}

/// Run tokens: total input, output, and fresh (uncached) input when known.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tokens {
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub fresh: Option<i64>,
}

impl Tokens {
    /// (fresh, cached) input; all input is fresh when `fresh` is unknown.
    pub fn split(&self) -> Option<(f64, f64)> {
        let i = self.input?;
        let f = self.fresh.map_or(i, |f| f.clamp(0, i.max(0)));
        Some((f as f64, (i - f).max(0) as f64))
    }
}

/// $ for (fresh in, cached in, out) at an input/output rate and cache fraction.
pub fn input_cost(fresh: f64, cached: f64, out: f64, (pi, po): (f64, f64), frac: f64) -> f64 {
    fresh * pi + cached * pi * frac + out * po
}

fn num_after_dollar(s: &str) -> Option<f64> {
    let t = s.trim_start().trim_start_matches('~');
    let t = t.strip_prefix('$')?;
    let end = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    t[..end].parse().ok()
}

/// The last "$N" before `at` in `s`.
fn dollar_before(s: &str, at: usize) -> Option<f64> {
    let head = &s[..at];
    num_after_dollar(&head[head.rfind('$')?..])
}

fn date_in(s: &str) -> Option<String> {
    (0..s.len().saturating_sub(9)).find_map(|i| {
        let w = s.get(i..i + 10)?;
        let ok = w.bytes().enumerate().all(|(j, c)| {
            if j == 4 || j == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        });
        ok.then(|| w.to_string())
    })
}

/// Parse the price table of config/plans.md (columns Agent | Plan | Price | Period | ... | Source, date).
pub fn plans(text: &str) -> Vec<Plan> {
    let mut out = Vec::new();
    for line in text.lines() {
        let cells: Vec<&str> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if !line.trim_start().starts_with('|') || cells.len() < 4 {
            continue;
        }
        if cells[0] == "Agent" || cells[0].starts_with("---") {
            continue;
        }
        let (price, period) = (cells[2], cells[3].to_ascii_lowercase());
        let mut p = Plan {
            agent: cells[0].to_string(),
            date: cells.last().and_then(|c| date_in(c)),
            ..Default::default()
        };
        if let Some(at) = price.find(" per 1M in + 1M out") {
            p.combined_per_m = dollar_before(price, at);
        }
        if let (Some(i), Some(o)) = (price.find(" in / "), price.find(" out per 1M")) {
            p.in_per_m = dollar_before(price, i);
            p.out_per_m = dollar_before(price, o);
        }
        let lead = num_after_dollar(price);
        if period.starts_with("free") || lead == Some(0.0) {
            p.in_per_m = Some(0.0);
            p.out_per_m = Some(0.0);
        } else if period.starts_with("monthly") {
            p.plan_usd = lead;
        }
        out.push(p);
    }
    out
}

/// The plan of a ledger agent: same canonical name ([`agent_name`]:
/// "Grok CLI" = "Grok", "DeepSeek" = "DeepSeek-OR", case ignored), or the plan's first word.
pub fn plan_for<'a>(plans: &'a [Plan], agent: &str) -> Option<&'a Plan> {
    let canon = agent_name(agent);
    let a = agent.to_ascii_lowercase();
    plans
        .iter()
        .find(|p| agent_name(&p.agent) == canon)
        .or_else(|| {
            plans.iter().find(|p| {
                p.agent
                    .split_whitespace()
                    .next()
                    .is_some_and(|w| w.to_ascii_lowercase() == a)
            })
        })
}

/// $ per token (in, out) from a plan, or None when it has no per-token price.
pub fn token_price(plan: &Plan, market: Option<&Market>) -> Option<(f64, f64)> {
    if let (Some(i), Some(o)) = (plan.in_per_m, plan.out_per_m) {
        return Some((i / 1e6, o / 1e6));
    }
    let z = plan.combined_per_m? / 1e6;
    let share_in = market
        .filter(|m| m.input + m.output > 0.0)
        .map_or(0.5, |m| m.input / (m.input + m.output));
    Some((z * share_in, z * (1.0 - share_in)))
}

pub fn market(root: &Path) -> Option<Market> {
    let v: Value =
        serde_json::from_str(&read_text(&crate::store::market_prices(root), STATE_MAX).ok()?)
            .ok()?;
    Some(Market {
        date: v.get("date")?.as_str()?.to_string(),
        input: v.get("in")?.as_f64()?,
        output: v.get("out")?.as_f64()?,
        cache_read: v.get("cache_read").and_then(Value::as_f64),
    })
}

/// Create task_cost, and add `failed_unknown` to a table made before it.
pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)?;
    let has: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('task_cost') WHERE name = 'failed_unknown'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE task_cost ADD COLUMN failed_unknown INTEGER")?;
    }
    Ok(())
}

/// usd and its source for one run's tokens.
pub fn price_tokens(
    tokens: Tokens,
    plan: Option<&Plan>,
    market: Option<&Market>,
) -> (Option<f64>, &'static str) {
    let (Some((fresh, cached)), Some(tout)) = (tokens.split(), tokens.output) else {
        return (None, "unknown");
    };
    let frac = market.map_or(CACHE_READ_FRACTION, Market::cache_fraction);
    let cost = |p: (f64, f64)| input_cost(fresh, cached, tout as f64, p, frac);
    if let Some(p) = plan.and_then(|p| token_price(p, market)) {
        return (Some(cost(p)), "estimated:plan");
    }
    match market {
        Some(m) => (Some(cost((m.input, m.output))), "estimated:market"),
        None => (None, "unknown"),
    }
}

#[derive(Default)]
struct Seen {
    agent: Option<String>,
    task: Option<String>,
    usd: Option<f64>,
    /// The end record's `usd_source` (e.g. `openrouter:generation`).
    src: Option<String>,
}

/// Agent, task and exact usd per run from the `end` records. A record whose
/// `usd_source` is `unknown` carries no exact cost, whatever its `usd`.
fn scan(dir: &Path) -> Result<BTreeMap<String, Seen>, super::archive::Unread> {
    let mut out: BTreeMap<String, Seen> = BTreeMap::new();
    for (_, text) in super::archive::records(dir)? {
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if v.get("event").and_then(Value::as_str) != Some("end") {
                continue;
            }
            let Some(run) = v.get("run_id").and_then(Value::as_str) else {
                continue;
            };
            let e = out.entry(run.to_string()).or_default();
            let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
            e.agent = e.agent.take().or_else(|| s("agent"));
            e.task = e.task.take().or_else(|| s("task"));
            if e.usd.is_none() && s("usd_source").as_deref() != Some("unknown") {
                e.usd = v
                    .get("usd")
                    .or_else(|| v.get("cost_usd"))
                    .and_then(Value::as_f64);
                e.src = e.usd.and(s("usd_source"));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct TaskCost {
    pub task: String,
    pub runs: i64,
    pub run_usd: f64,
    pub failed: i64,
    pub failed_usd: f64,
    pub fix_rounds: i64,
    pub orchestration_usd: f64,
    pub unknown_runs: i64,
    /// Failed runs whose cost is unknown: the task's true cost is then
    /// unknown too, never these runs counted as $0.
    pub failed_unknown: i64,
}

impl TaskCost {
    pub fn true_usd(&self) -> f64 {
        self.run_usd + self.failed_usd + self.orchestration_usd
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Costs {
    pub runs_usd: f64,
    pub orchestration_usd: f64,
    pub tasks: Vec<TaskCost>,
    /// Runs in no sum because they do not count.
    pub left_out: Left,
}

impl Costs {
    pub fn total_usd(&self) -> f64 {
        self.runs_usd + self.orchestration_usd
    }
    pub fn to_json(&self) -> Value {
        let r = |x: f64| (x * 1e6).round() / 1e6;
        let mut doc = json!({
            "total_usd": r(self.total_usd()),
            "runs_usd": r(self.runs_usd),
            "orchestration_usd": r(self.orchestration_usd),
            "tasks": self.tasks.iter().map(|t| json!({
                "task": t.task,
                "runs": t.runs,
                "run_usd": r(t.run_usd),
                "failed": t.failed,
                "failed_usd": r(t.failed_usd),
                "fix_rounds": t.fix_rounds,
                "orchestration_usd": r(t.orchestration_usd),
                "unknown_runs": t.unknown_runs,
                "failed_unknown": t.failed_unknown,
                "true_usd": r(t.true_usd()),
            })).collect::<Vec<_>>(),
        });
        self.left_out.note(&mut doc);
        doc
    }
}

/// Price runs and orchestration in `conn` (a built records.db) and fill `price` and `task_cost`.
pub fn apply(conn: &mut Connection, root: &Path) -> Result<Costs, String> {
    let strikes = Strikes::load(root)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let costs = apply_in(&tx, root, &strikes)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(costs)
}

/// Add up the tasks of `touched` again after a strike or its undo. Nothing
/// to do before the first build.
pub(crate) fn reprice(root: &Path, touched: &BTreeSet<String>) -> Result<(), String> {
    if !crate::store::ledger_db(root).is_file() {
        return Ok(());
    }
    let wait = std::time::Duration::from_secs(10);
    let _held = super::own::lock(root, wait)
        .map_err(|e| e.to_string())?
        .ok_or("another Aeon is writing it")?;
    let strikes = Strikes::load(root)?;
    let mut conn = Connection::open(crate::store::ledger_db(root)).map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    super::own::migrate(&tx)?;
    refresh(&tx, root, touched, &strikes)?;
    tx.commit().map_err(|e| e.to_string())
}

fn plans_of(root: &Path) -> Vec<Plan> {
    read_text(&crate::store::config(root, "plans.md"), STATE_MAX)
        .map(|t| plans(&t))
        .unwrap_or_default()
}

/// A run failed when its outcome is not `landed`, or, with no outcome, when
/// it exited non-zero.
fn failed(status: Option<&str>, exit: Option<i64>) -> bool {
    match status {
        Some("landed") => false,
        Some(st) if !st.starts_with("exit=") => true,
        _ => exit.is_some_and(|x| x != 0),
    }
}

impl TaskCost {
    fn add_run(&mut self, usd: Option<f64>, fix: Option<i64>, failed: bool) {
        self.runs += 1;
        self.fix_rounds += fix.unwrap_or(0);
        let u = usd.unwrap_or(0.0);
        if usd.is_none() {
            self.unknown_runs += 1;
        }
        if failed {
            self.failed += 1;
            if usd.is_none() {
                self.failed_unknown += 1;
            }
            self.failed_usd += u;
        } else {
            self.run_usd += u;
        }
    }

    fn save(&self, tx: &Transaction) -> rusqlite::Result<usize> {
        tx.execute(
            "INSERT OR REPLACE INTO task_cost VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                self.task,
                self.runs,
                self.run_usd,
                self.failed,
                self.failed_usd,
                self.fix_rounds,
                self.orchestration_usd,
                self.unknown_runs,
                self.true_usd(),
                self.failed_unknown
            ],
        )
    }
}

/// What a run cost and where that is from: its `end` record, else its own
/// events, else what is stored already, else its tokens at the prices of the
/// plan of `agent` or of the market.
fn price_run(
    recorded: Option<&Seen>,
    own: Option<&super::own::Run>,
    stored: Option<(f64, String)>,
    (tokens, agent): (Tokens, Option<&str>),
    (plans, market): (&[Plan], Option<&Market>),
) -> (Option<f64>, String) {
    if let Some((usd, seen)) = recorded.and_then(|s| Some((s.usd?, s))) {
        return (Some(usd), seen.src.clone().unwrap_or("exact".into()));
    }
    if let Some((usd, source)) = own.and_then(|run| run.usd()).or(stored) {
        return (Some(usd), source);
    }
    let plan = agent.and_then(|a| plan_for(plans, a));
    let (usd, source) = price_tokens(tokens, plan, market);
    (usd, source.into())
}

/// A stored cost that was not worked out from tokens. It is not worked out
/// again, also when the record that gave it is gone.
fn given(usd: Option<f64>, source: Option<String>) -> Option<(f64, String)> {
    usd.zip(source)
        .filter(|(_, source)| source != "unknown" && !source.starts_with("estimated:"))
}

/// Price the runs in `touched` and add up their tasks again, leaving every
/// other row alone: what [`apply`] would give, without reading the records.
/// The first time, when no [`apply`] left its notes, it is the whole of it.
pub(super) fn refresh(
    tx: &Transaction,
    root: &Path,
    touched: &BTreeSet<String>,
    strikes: &Strikes,
) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    if !tx.table_exists(None, "run_task").map_err(e)? {
        return apply_in(tx, root, strikes).map(|_| ());
    }
    if touched.is_empty() {
        return Ok(());
    }
    let (plans, market) = (plans_of(root), market(root));
    let mut tasks = BTreeSet::new();
    for id in touched {
        type Row = (
            Option<String>,
            Tokens,
            Option<f64>,
            Option<String>,
            Option<String>,
        );
        let row: Option<Row> = tx
            .prepare_cached(
                "SELECT d.agent, run.tokens_in, run.tokens_out, run.tokens_fresh_in, run.usd,
                 run.usd_source, COALESCE(d.task, t.task) FROM run LEFT JOIN dispatch d USING (run_id)
                 LEFT JOIN run_task t USING (run_id) WHERE run_id = ?1",
            )
            .and_then(|mut st| {
                st.query_row([id], |r| {
                    let tokens = Tokens {
                        input: r.get(1)?,
                        output: r.get(2)?,
                        fresh: r.get(3)?,
                    };
                    Ok((r.get(0)?, tokens, r.get(4)?, r.get(5)?, r.get(6)?))
                })
                .optional()
            })
            .map_err(e)?;
        let Some((agent, tokens, was, was_source, task)) = row else {
            continue;
        };
        let own = super::own::load(tx, id).map_err(e)?;
        let (usd, source) = price_run(
            None,
            own.as_ref(),
            given(was, was_source),
            (tokens, agent.as_deref()),
            (&plans, market.as_ref()),
        );
        tx.prepare_cached("UPDATE run SET usd = ?2, usd_source = ?3 WHERE run_id = ?1")
            .and_then(|mut st| st.execute(params![id, usd, source]))
            .map_err(e)?;
        tasks.insert(task.unwrap_or_else(|| "(none)".into()));
    }
    for task in tasks {
        let orchestration: Option<f64> = tx
            .prepare_cached("SELECT orchestration_usd FROM task_cost WHERE task = ?1")
            .and_then(|mut st| st.query_row([&task], |r| r.get(0)).optional())
            .map_err(e)?;
        let mut t = TaskCost {
            task,
            orchestration_usd: orchestration.unwrap_or_default(),
            ..Default::default()
        };
        let mut st = tx
            .prepare_cached(
                "SELECT run.usd, run.fix_round, run.exit, o.status, run.run_id FROM run
                 LEFT JOIN dispatch d USING (run_id) LEFT JOIN run_task t USING (run_id)
                 LEFT JOIN output o USING (run_id)
                 WHERE COALESCE(d.task, t.task, '(none)') = ?1 ORDER BY run.run_id",
            )
            .map_err(e)?;
        let mut rows = st.query([&t.task]).map_err(e)?;
        let mut runs = Vec::new();
        while let Some(r) = rows.next().map_err(e)? {
            if strikes.has(&r.get::<_, String>(4).map_err(e)?) {
                continue;
            }
            let status: Option<String> = r.get(3).map_err(e)?;
            let exit = r.get(2).map_err(e)?;
            runs.push((
                r.get(0).map_err(e)?,
                r.get(1).map_err(e)?,
                failed(status.as_deref(), exit),
            ));
        }
        for (usd, fix, failed) in runs {
            t.add_run(usd, fix, failed);
        }
        t.save(tx).map_err(e)?;
    }
    Ok(())
}

pub(crate) fn apply_in(tx: &Transaction, root: &Path, strikes: &Strikes) -> Result<Costs, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let plans = plans_of(root);
    let market = market(root);
    let seen = scan(&crate::store::ledger_dir(root))?;
    let own = super::own::stored(tx).map_err(e)?;
    ensure_schema(tx).map_err(e)?;
    tx.execute("DELETE FROM task_cost", []).map_err(e)?;
    // The task of a run only its `end` record names, for `refresh`.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_task (run_id TEXT PRIMARY KEY, task TEXT NOT NULL);
         DELETE FROM run_task;",
    )
    .map_err(e)?;

    // Price table: each plan, then the daily market average ($ per 1M in + 1M out).
    for p in &plans {
        let date = p
            .date
            .clone()
            .or_else(|| market.as_ref().map(|m| m.date.clone()));
        tx.execute(
            "INSERT OR REPLACE INTO price VALUES (?1, ?2, ?3, NULL)",
            params![
                p.agent,
                date.unwrap_or_else(|| "unknown".into()),
                p.plan_usd
            ],
        )
        .map_err(e)?;
    }
    if let Ok(text) = read_text(&crate::store::market_history(root), JSONL_MAX) {
        for v in text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        {
            if let (Some(d), Some(r)) = (
                v.get("date").and_then(Value::as_str),
                v.get("std_rate").and_then(Value::as_f64),
            ) {
                tx.execute(
                    "INSERT OR REPLACE INTO price VALUES ('market', ?1, NULL, ?2)",
                    params![d, r],
                )
                .map_err(e)?;
            }
        }
    }
    if let Some(m) = &market {
        tx.execute(
            "INSERT OR REPLACE INTO price VALUES ('market', ?1, NULL, ?2)",
            params![m.date, (m.input + m.output) * 1e6],
        )
        .map_err(e)?;
    }

    let mut tasks: BTreeMap<String, TaskCost> = BTreeMap::new();
    let mut costs = Costs::default();

    // Runs.
    let rows: Vec<RunRow> = {
        let mut st = tx
            .prepare(
                "SELECT run.run_id, d.agent, d.task, run.tokens_in, run.tokens_out, run.exit,
                 run.fix_round, o.status, run.tokens_fresh_in, run.usd, run.usd_source
                 FROM run LEFT JOIN dispatch d USING (run_id)
                 LEFT JOIN output o USING (run_id) ORDER BY run.run_id",
            )
            .map_err(e)?;
        st.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
            ))
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?
    };
    for (run, agent, task, tin, tout, exit, fix, status, fresh, was, was_source) in rows {
        let s = seen.get(&run);
        let agent = agent.or_else(|| s.and_then(|s| s.agent.clone()));
        let named = s.and_then(|s| s.task.clone()).filter(|_| task.is_none());
        if let Some(task) = &named {
            tx.execute("INSERT INTO run_task VALUES (?1, ?2)", params![run, task])
                .map_err(e)?;
        }
        let task = task.or(named).unwrap_or_else(|| "(none)".into());
        let tokens = Tokens {
            input: tin,
            output: tout,
            fresh,
        };
        let (usd, src) = price_run(
            s,
            own.get(&run),
            given(was, was_source),
            (tokens, agent.as_deref()),
            (&plans, market.as_ref()),
        );
        tx.execute(
            "UPDATE run SET usd = ?2, usd_source = ?3 WHERE run_id = ?1",
            params![run, usd, src],
        )
        .map_err(e)?;
        if let Some(why) = strikes.why(&run) {
            let agent = agent.as_deref().map(agent_name);
            costs
                .left_out
                .add(&agent.unwrap_or_default(), &why, &strikes.who(&run));
            continue;
        }
        let t = tasks.entry(task.clone()).or_insert_with(|| TaskCost {
            task,
            ..Default::default()
        });
        t.add_run(usd, fix, failed(status.as_deref(), exit));
        costs.runs_usd += usd.unwrap_or(0.0);
    }

    // Which shares are in `task_cost` already, in the same transaction, so
    // that a program that adds its own to the tables does not add these twice.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS orch_applied (run_id TEXT PRIMARY KEY);
        DELETE FROM orch_applied;",
    )
    .map_err(e)?;
    let monthly = plan_for(&plans, "Claude").and_then(|p| p.plan_usd);
    let orch: Vec<OrchRow> = {
        let mut st = tx
            .prepare("SELECT run_id, task, tokens_in, tokens_out, serves, cache_in, total_tokens, duration_s, est
                      FROM orchestration ORDER BY run_id")
            .map_err(e)?;
        st.query_map([], |r| {
            Ok(OrchRow {
                run: r.get(0)?,
                task: r.get(1)?,
                tokens: Tokens {
                    input: r.get(2)?,
                    output: r.get(3)?,
                    fresh: None,
                },
                serves: r.get(4)?,
                cached: r.get::<_, Option<i64>>(5)?.unwrap_or_default(),
                total: r.get(6)?,
                duration: r.get(7)?,
                est: r.get(8)?,
            })
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?
    };
    for row in orch {
        let (usd, src, est) = row.price(market.as_ref(), monthly);
        let OrchRow {
            run, task, serves, ..
        } = row;
        if row.est.is_some() {
            tx.execute("INSERT INTO orch_applied VALUES (?1)", params![run])
                .map_err(e)?;
        }
        tx.execute(
            "UPDATE orchestration SET usd = ?2, usd_source = ?3, est = ?4 WHERE run_id = ?1",
            params![run, usd, src, row.est.map(|_| est)],
        )
        .map_err(e)?;
        let Some(u) = usd else { continue };
        costs.orchestration_usd += u;
        let mut served: Vec<String> = serves
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        served.sort();
        served.dedup();
        if served.is_empty() {
            served.push(task.unwrap_or_else(|| "(none)".into()));
        }
        let share = u / served.len() as f64;
        for t in served {
            tasks
                .entry(t.clone())
                .or_insert_with(|| TaskCost {
                    task: t,
                    ..Default::default()
                })
                .orchestration_usd += share;
        }
    }

    for t in tasks.values() {
        t.save(tx).map_err(e)?;
    }
    costs.tasks = tasks.into_values().collect();
    Ok(costs)
}

/// `ledger build` with costs: rebuild ROOT/records.db, then price it.
pub fn build(root: &Path) -> Result<(super::db::Summary, Costs), String> {
    let summary = super::db::build(root)?;
    let mut conn = Connection::open(crate::store::ledger_db(root)).map_err(|e| e.to_string())?;
    let costs = apply(&mut conn, root)?;
    Ok((summary, costs))
}

/// `ledger cost --json`: rebuild and print per-task true costs.
pub fn report(root: &Path) -> Result<Value, String> {
    let mut doc = build(root).map(|(_, c)| c.to_json())?;
    crate::chain::note(root, &mut doc);
    Ok(doc)
}

#[cfg(test)]
#[path = "cost_tests.rs"]
mod tests;
