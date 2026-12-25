// SPDX-License-Identifier: BSD-3-Clause
//! The L/10¢ report. Reads ROOT/records.db (after `ledger build`
//! and `ledger survival`); it never rebuilds, so survival rows are used as stored.
//!
//! - lines of a landing at day d = code alive + 0.5 × test alive (survival
//!   row with `days` = d: 0 = at landing, 7, 30, 90).
//! - usd of a landing = its task's true cost (task_cost.true_usd) split
//!   equally over the task's landings; agent and model are the landing run's.
//!   A task with a failed run of unknown cost (task_cost.failed_unknown) has
//!   unknown usd: its landings count in `cost_unknown` and its group's usd and
//!   L/10¢ are null, never the failed run counted as $0.
//! - **L/10¢** = Σ lines / (Σ usd × 10) over the landings checked at day d.
//! - tokens per line = Σ run fresh input tokens (out) / Σ landed lines added +
//!   removed, over landed runs with tokens. Fresh input is `tokens.fresh_in`
//!   (cached reads excluded), else `tokens.in`; cached reads per
//!   line (`in` - `fresh_in`) are counted beside it.
//! - market $ per line = tpl_in × market in + tpl_cached × market in × cache
//!   fraction + tpl_out × market out: the same split cost.rs prices runs by,
//!   so value compares like with like.
//! - market L/10¢ = 0.10 / market $ per line; **value** = L/10¢ / market L/10¢.

use super::survival::CHECKS;
use crate::names::agent_name;
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

type LandingRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<f64>,
    i64,
    Option<i64>,
);

pub const TEST_WEIGHT: f64 = 0.5;

/// Weighted lines: code + 0.5 × test.
pub fn lines(test: i64, code: i64) -> f64 {
    code as f64 + TEST_WEIGHT * test as f64
}

/// Lines per 10 cents; None when nothing was spent.
pub fn per_10c(lines: f64, usd: f64) -> Option<f64> {
    (usd > 0.0).then(|| lines / (usd * 10.0))
}

/// Each landing run's weighted lines (code + 0.5 × test) alive at its newest
/// survival check: the lines L/10¢ counts, shared with the prompt loop's
/// lines-per-dime measure. A database without survival columns
/// gives an error; callers fall back to the outcome's lines.
pub fn alive_by_run(conn: &Connection) -> Result<BTreeMap<String, f64>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut st = conn
        .prepare(
            "SELECT l.run_id, COALESCE(s.test_alive,0), COALESCE(s.code_alive,0)
             FROM survival s JOIN landing l ON l.commit_id = s.commit_id
             WHERE s.days IS NOT NULL ORDER BY l.run_id, s.days",
        )
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, lines(r.get(1)?, r.get(2)?)))
        })
        .map_err(e)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (run, n) = row.map_err(e)?;
        out.insert(run, n);
    }
    Ok(out)
}

/// Market lines per 10 cents from market $ per line.
pub fn market_per_10c(market_per_line: f64) -> Option<f64> {
    (market_per_line > 0.0).then(|| 0.10 / market_per_line)
}

/// Market $ per line: (fresh in, cached in, out) tokens per line × market $
/// per token, cached reads at the market's cache-read rate (cost.rs).
pub fn market_per_line(tpl: (f64, f64, f64), market: &super::cost::Market) -> f64 {
    super::cost::input_cost(
        tpl.0,
        tpl.1,
        tpl.2,
        (market.input, market.output),
        market.cache_fraction(),
    )
}

pub fn value(l: Option<f64>, market: Option<f64>) -> Option<f64> {
    match (l, market) {
        (Some(l), Some(m)) if m > 0.0 => Some(l / m),
        _ => None,
    }
}

struct Landing {
    task: String,
    /// The run's agent from its start (dispatch) row; None when the run has
    /// no start: such landings stay in `tasks` and `unattributed`, never in
    /// `agents` or `models`.
    agent: Option<String>,
    model: String,
    /// None when the task's cost is unknown (a failed run without cost).
    usd: Option<f64>,
    /// days -> weighted lines alive
    alive: BTreeMap<i64, f64>,
}

#[derive(Default)]
struct Acc {
    landings: usize,
    usd: f64,
    unknown: usize,
    at: BTreeMap<i64, (f64, f64, usize)>,
}

fn r6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

fn group<L: std::borrow::Borrow<Landing>>(
    landings: &[L],
    key: impl Fn(&Landing) -> String,
    name: &str,
    mkt: Option<f64>,
) -> Vec<Value> {
    let mut g: BTreeMap<String, Acc> = BTreeMap::new();
    for l in landings {
        let l = l.borrow();
        let a = g.entry(key(l)).or_default();
        a.landings += 1;
        a.usd += l.usd.unwrap_or(0.0);
        a.unknown += usize::from(l.usd.is_none());
        for (d, n) in &l.alive {
            let e = a.at.entry(*d).or_default();
            e.0 += n;
            e.1 += l.usd.unwrap_or(0.0);
            e.2 += usize::from(l.usd.is_none());
        }
    }
    g.into_iter()
        .map(|(k, a)| {
            let mut days = Map::new();
            for d in CHECKS {
                days.insert(
                    d.to_string(),
                    match a.at.get(&d) {
                        Some((n, u, unk)) => {
                            let u = (*unk == 0).then_some(*u);
                            let l = u.and_then(|u| per_10c(*n, u));
                            json!({"lines": r6(*n), "usd": u.map(r6), "l_per_10c": l.map(r6),
                                   "value": value(l, mkt).map(r6)})
                        }
                        None => Value::Null,
                    },
                );
            }
            let usd = (a.unknown == 0).then(|| r6(a.usd));
            json!({name: k, "landings": a.landings, "usd": usd, "cost_unknown": a.unknown, "days": days})
        })
        .collect()
}

pub fn report(root: &Path) -> Result<Value, String> {
    let db = crate::store::ledger_db(root);
    if !db.is_file() {
        return Err(format!(
            "{}: missing; run aeon ledger build first",
            db.display()
        ));
    }
    let conn = Connection::open(&db).map_err(|e| format!("{}: {e}", db.display()))?;
    let strikes = crate::strike::Strikes::load(root)?;
    compute(&conn, super::cost::market(root).as_ref(), &strikes)
        .map_err(|e| format!("{}: {e}", db.display()))
}

/// The report over the runs in `conn`'s tables that `strikes` leaves in.
pub fn compute(
    conn: &Connection,
    market: Option<&super::cost::Market>,
    strikes: &crate::strike::Strikes,
) -> Result<Value, String> {
    let e = |e: rusqlite::Error| e.to_string();
    strikes.table(conn).map_err(e)?;
    super::survival::ensure_columns(conn).map_err(e)?;
    super::cost::ensure_schema(conn).map_err(e)?;
    // Tokens per landed line.
    let (tin, tcached, tout, total, n): (f64, f64, f64, f64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(COALESCE(r.tokens_fresh_in, r.tokens_in)),0),
             COALESCE(SUM(MAX(COALESCE(r.tokens_in, 0) - COALESCE(r.tokens_fresh_in, r.tokens_in, 0), 0)),0),
             COALESCE(SUM(r.tokens_out),0),
             COALESCE(SUM(COALESCE(l.lines_added,0) + COALESCE(l.lines_removed,0)),0), COUNT(*)
             FROM landing l JOIN run r USING (run_id)
             WHERE COALESCE(r.tokens_fresh_in, r.tokens_in) IS NOT NULL AND r.tokens_out IS NOT NULL
             AND COALESCE(l.lines_added,0) + COALESCE(l.lines_removed,0) > 0
             AND l.run_id NOT IN (SELECT run_id FROM temp.struck_run)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(e)?;
    let tpl = (total > 0.0).then(|| (tin / total, tcached / total, tout / total));
    let mpl = tpl.zip(market).map(|(t, m)| market_per_line(t, m));
    let mkt = mpl.and_then(market_per_10c);

    let rows: Vec<LandingRow> = conn
        .prepare(
            "SELECT l.run_id, COALESCE(d.task, '(none)'), d.agent, d.model, t.true_usd,
             (SELECT COUNT(*) FROM landing l2 LEFT JOIN dispatch d2 USING (run_id)
              WHERE COALESCE(d2.task, '(none)') = COALESCE(d.task, '(none)')
              AND l2.run_id NOT IN (SELECT run_id FROM temp.struck_run)),
             t.failed_unknown
             FROM landing l LEFT JOIN dispatch d USING (run_id)
             LEFT JOIN task_cost t ON t.task = COALESCE(d.task, '(none)')
             WHERE l.run_id NOT IN (SELECT run_id FROM temp.struck_run)
             ORDER BY l.run_id",
        )
        .map_err(e)?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    let mut landings = Vec::new();
    let mut st = conn
        .prepare(
            "SELECT s.days, COALESCE(s.test_alive,0), COALESCE(s.code_alive,0) FROM survival s
             JOIN landing l ON l.commit_id = s.commit_id WHERE l.run_id = ?1 AND s.days IS NOT NULL",
        )
        .map_err(e)?;
    for (run, task, agent, model, usd, count, failed_unknown) in rows {
        let alive = st
            .query_map([&run], |r| {
                Ok((r.get::<_, i64>(0)?, lines(r.get(1)?, r.get(2)?)))
            })
            .map_err(e)?
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map_err(e)?;
        landings.push(Landing {
            task,
            agent: agent.filter(|a| !a.is_empty()).map(|a| agent_name(&a)),
            model: model.unwrap_or_else(|| "(unknown)".into()),
            usd: (failed_unknown.unwrap_or(0) == 0)
                .then(|| usd.unwrap_or(0.0) / count.max(1) as f64),
            alive,
        });
    }
    let known: Vec<&Landing> = landings.iter().filter(|l| l.agent.is_some()).collect();
    let orphans = landings.len() - known.len();
    let orphan_usd: Option<f64> = landings
        .iter()
        .filter(|l| l.agent.is_none())
        .try_fold(0.0, |s, l| l.usd.map(|u| s + u));
    let mut left = crate::strike::Left::default();
    let mut st = conn
        .prepare("SELECT run_id, agent FROM dispatch WHERE run_id IN (SELECT run_id FROM temp.struck_run)")
        .map_err(e)?;
    let mut struck = st.query([]).map_err(e)?;
    while let Some(r) = struck.next().map_err(e)? {
        let agent: Option<String> = r.get(1).map_err(e)?;
        let agent = agent.map(|a| agent_name(&a));
        let run: String = r.get(0).map_err(e)?;
        let why = strikes.why(&run).unwrap_or_default();
        left.add(&agent.unwrap_or_default(), &why, &strikes.who(&run));
    }
    let mut doc = json!({
        "market": {
            "date": market.map(|m| m.date.clone()),
            "tokens_per_line": tpl.map(|t| json!({"in": r6(t.0), "cached": r6(t.1), "out": r6(t.2), "runs": n})),
            "market_per_line": mpl.map(r6),
            "l_per_10c": mkt.map(r6),
        },
        "tasks": group(&landings, |l| l.task.clone(), "task", mkt),
        "agents": group(&known, |l| l.agent.clone().unwrap_or_default(), "agent", mkt),
        "models": group(&known, |l| l.model.clone(), "model", mkt),
        "unattributed": {"landings": orphans, "usd": orphan_usd.map(r6)},
    });
    left.note(&mut doc);
    Ok(doc)
}

/// Plain text: one line per agent, L/10¢ (value) at 0/7/30/90 days.
pub fn text(v: &Value) -> String {
    let f = |x: &Value| x.as_f64().map_or("-".to_string(), |x| format!("{x:.1}"));
    let mut out = format!("market L/10c: {}\n", f(&v["market"]["l_per_10c"]));
    for (section, key) in [("agents", "agent"), ("models", "model"), ("tasks", "task")] {
        out.push_str(&format!("{section}: L/10c (value) at 0/7/30/90 days\n"));
        for row in v[section].as_array().into_iter().flatten() {
            let cells: Vec<String> = CHECKS
                .iter()
                .map(|d| {
                    let c = &row["days"][d.to_string()];
                    format!("{} ({})", f(&c["l_per_10c"]), f(&c["value"]))
                })
                .collect();
            let usd = row["usd"]
                .as_f64()
                .map_or("unknown".to_string(), |u| format!("{u:.2}"));
            out.push_str(&format!(
                "  {:<16} ${:<8} {}\n",
                row[key].as_str().unwrap_or(""),
                usd,
                cells.join("  ")
            ));
        }
    }
    if let Some(n) = v["unattributed"]["landings"].as_u64().filter(|n| *n > 0) {
        let usd = v["unattributed"]["usd"]
            .as_f64()
            .map_or("unknown".to_string(), |u| format!("{u:.2}"));
        out.push_str(&format!(
            "unattributed: {n} landings (${usd}) whose run has no start record\n"
        ));
    }
    if let Some(line) = crate::strike::line(&v["left_out"]) {
        out.push_str(&format!("{line}\n"));
    }
    out
}
