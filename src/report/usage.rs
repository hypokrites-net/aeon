// SPDX-License-Identifier: BSD-3-Clause
//! Who used an account at a provider. One account often serves several people
//! and orchestrators, and it is used elsewhere too: on a phone, on the web,
//! on another computer. The readings say when its share grew. What it grew by
//! while one run worked, between two readings, that run used; what a run says
//! it used is taken as it says. Where several worked, or nobody read when a
//! run began and ended, it is split by their minutes and called an estimate.
//! What it grew by while no run worked is nobody's here: `outside Aeon`.

use super::Report;
use super::records::{Time, charges, filled, parse_time, when};
use crate::agents::{metered, usage};
use crate::history::amount;
use crate::ledger::{Ledger, Replay};
use crate::names::agent_name;
use crate::tools::{ACCOUNT, Called, OS};
use chrono::{Duration, NaiveDate};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub struct UsageReport;

/// Two readings of one window can round its reset differently.
const ROUNDED: Duration = Duration::minutes(1);
/// A provider's clock may run ahead of this one.
const SLACK: Duration = Duration::minutes(10);
/// A run without an end for so long has none that anybody will write down.
const LONGEST: Duration = Duration::days(1);
/// So late what was used may show in the account.
const LATE: Duration = Duration::hours(1);
const ROUTER: &str = "OpenRouter";
const WEEK: Duration = Duration::weeks(1);

impl Report for UsageReport {
    fn name(&self) -> &'static str {
        "usage"
    }

    fn about(&self) -> &'static str {
        "how much of each provider account each person and orchestrator used, and what was used outside Aeon"
    }

    fn data(&self, root: &Path, day: Option<NaiveDate>) -> Result<Value, String> {
        if crate::host::only().is_some() {
            return Err("an account is used from several hosts: this report has no --host".into());
        }
        let now = crate::clock::now();
        let now = day.map_or(now, |day| crate::clock::end_of_day(day).min(now));
        let records = super::records::read_records(root)?.unwrap_or_default();
        let book = crate::strike::Strikes::load(root)?.book.clone();
        let origin = |run: &str| {
            let (orchestrator, person) = book.origin(run)?;
            Some((orchestrator.to_owned(), person.to_owned()))
        };
        let called = Called::read(root, &records);
        Ok(document(&records, &called, &origin, now))
    }

    fn text(&self, data: &Value) -> Option<String> {
        Some(text(data))
    }
}

/// The orchestrator and the person of a run, where somebody signed for them.
type Origin<'a> = &'a dyn Fn(&str) -> Option<(String, String)>;

/// A run, as far as it used an account.
#[derive(Clone, Debug, Default)]
struct Run {
    id: String,
    agent: String,
    account: Option<String>,
    os_account: Option<String>,
    work: Work,
}

/// When a run worked, and how much it says that it used.
#[derive(Clone, Debug, PartialEq)]
struct Work {
    from: Time,
    to: Time,
    said: Option<f64>,
    /// The part of that time in which it did work: one that was started again
    /// did not between its attempts.
    part: f64,
    open: bool,
}

impl Default for Work {
    fn default() -> Self {
        Self {
            from: Time::default(),
            to: Time::default(),
            said: None,
            part: 1.,
            open: false,
        }
    }
}

/// What an account had lost at a time: a percentage of the week, or dollars.
type Knot = (Time, f64);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Share {
    used: f64,
    estimate: bool,
}

/// Split what the account lost from the first knot to the last among those
/// who worked meanwhile. The second is what it lost while nobody did.
fn split(knots: &[Knot], work: &[Work]) -> (Vec<Share>, f64) {
    let mut knots = knots.to_vec();
    // Of two at one time the higher is the later one. Nothing comes back
    // within a window: a later, lower figure corrects.
    knots.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    knots.dedup_by_key(|knot| knot.0);
    for at in (1..knots.len()).rev() {
        knots[at - 1].1 = knots[at - 1].1.min(knots[at].1);
    }
    let mut parts: Vec<_> = knots
        .windows(2)
        .map(|two| (two[0].0, two[1].0, two[1].1 - two[0].1))
        .collect();
    let mut shares = vec![Share::default(); work.len()];
    let mut said: Vec<_> = work.iter().zip(&mut shares).collect();
    said.sort_by_key(|(w, _)| w.from);
    for (w, share) in said {
        let Some(used) = w.said else { continue };
        let there = |part: &&mut (Time, Time, f64)| part.1 > w.from && part.0 < w.to + LATE;
        for part in parts.iter_mut().filter(there) {
            let take = part.2.min(used - share.used);
            part.2 -= take;
            share.used += take;
        }
    }
    let mut outside = 0.;
    for (from, to, lost) in parts.into_iter().filter(|part| part.2 > 0.) {
        let within = |w: &Work| (w.to.min(to) - w.from.max(from)).num_milliseconds().max(0);
        // One that says what it used has that already.
        let minutes = |w: &Work| match w.said {
            Some(_) => 0.,
            None => within(w) as f64 * w.part,
        };
        let several = work.iter().filter(|w| within(w) > 0).count() > 1;
        let minutes: Vec<_> = work.iter().map(minutes).collect();
        let all: f64 = minutes.iter().sum();
        if all == 0. {
            outside += lost;
            continue;
        }
        let whole = (to - from).num_milliseconds() as f64;
        for ((share, mine), w) in shares.iter_mut().zip(&minutes).zip(work) {
            if *mine > 0. {
                share.used += lost * mine / all;
                // Alone from one reading to the next, it was this run.
                let sparse = whole - mine > ROUNDED.num_milliseconds() as f64;
                share.estimate |= several || sparse || w.open;
            }
        }
    }
    (shares, outside)
}

fn at(event: &Value) -> Option<Time> {
    let time = |key: &str| parse_time(event[key].as_str()?);
    time("observed_at").or_else(|| time("ts"))
}

fn text_of(value: &Value) -> Option<String> {
    let text = value.as_str().map(str::trim).filter(|s| !s.is_empty());
    text.map(str::to_owned)
}

/// The runs of the ledger, with how long each worked by `now`.
fn runs(ledger: &Ledger, called: &Called, now: Time) -> Vec<Run> {
    let mut out = Vec::new();
    for (id, stages) in &ledger.runs {
        let [start, end] = ["start", "end"].map(|s| stages.get(s).unwrap_or(&Value::Null));
        let field = |key: &str| text_of(&end[key]).or_else(|| text_of(&start[key]));
        let Some(agent) = field("agent").map(|a| agent_name(&a)) else {
            continue;
        };
        let decided = ["verdict", "outcome"].iter().find_map(|s| stages.get(*s));
        let ended = when(end).or_else(|| when(decided?));
        // When a lost run ended is not known, only when that was noticed.
        let old = |start: Time| ended.is_none() && now - start > LONGEST;
        let lost = end["reason"] == crate::ledger::own::LOST || when(start).is_some_and(old);
        let ended = if lost { when(start) } else { ended };
        let to = ended.unwrap_or(now).min(now);
        let long = crate::profile::runs::seconds(end).filter(|s| s.is_finite());
        let long = long.and_then(|s| Duration::try_milliseconds((s * 1000.) as i64));
        let Some(from) = when(start)
            .or_else(|| ended?.checked_sub_signed(long?))
            .or(ended)
        else {
            continue;
        };
        let span = to - from.min(to);
        let part = match long.filter(|long| span - *long > ROUNDED) {
            Some(long) => long.num_milliseconds().max(0) as f64 / span.num_milliseconds() as f64,
            None => 1.,
        };
        let said = || amount(&end["quota_pct"]).or_else(|| amount(&end["points"]));
        let weekly = end["window"].as_str().is_none_or(|w| w == "weekly");
        out.push(Run {
            id: id.clone(),
            account: called.account(&agent, [&end[ACCOUNT], &start[ACCOUNT]]),
            os_account: called.system([&end[OS], &start[OS]]),
            work: Work {
                from: from.min(to),
                to,
                said: weekly.then(said).flatten().filter(|_| !metered(&agent)),
                part,
                open: ended.is_none(),
            },
            agent,
        });
    }
    out
}

/// A reading of the week of a plan.
#[derive(Clone, Debug)]
struct Reading {
    agent: String,
    account: Option<String>,
    at: Time,
    used: f64,
    reset: Time,
    /// It is from records.db, where no account stands beside it.
    stored: bool,
}

/// The readings of plans: those by themselves, and those that a run took
/// when it began and ended.
fn readings(records: &[Value], ledger: &Ledger, called: &Called, now: Time) -> Vec<Reading> {
    let mut probes: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "probe")
        .cloned()
        .collect();
    for e in records
        .iter()
        .filter(|r| r["event"] == crate::ledger::quota::EVENT)
    {
        for w in e["windows"].as_array().into_iter().flatten() {
            if w["used_pct"].is_number() {
                // The figure that was known then may be from long before.
                probes.push(
                    json!({"event": "probe", "agent": e["agent"], "window": w["window"],
                    "used_pct": w["used_pct"], "resets_at": w["resets_at"], "ts": e["ts"],
                    "observed_at": w["observed_at"],
                    ACCOUNT: e[ACCOUNT]}),
                );
            }
        }
    }
    crate::ledger::newest::name_windows(&mut probes.iter_mut().collect::<Vec<_>>());
    let good = |e: &Value| {
        let (at, reset) = (at(e)?, parse_time(e["resets_at"].as_str()?)?);
        let inside = at <= now && at < reset && reset - at <= WEEK + SLACK;
        let used = amount(&e["used_pct"]).filter(|used| *used <= 100. && inside)?;
        (e["window"] == "weekly").then_some(Reading {
            agent: agent_name(e["agent"].as_str()?),
            account: called.account(e["agent"].as_str()?, [&e[ACCOUNT]]),
            at,
            used,
            reset,
            stored: e["reading_id"].is_string(),
        })
    };
    let mut out: Vec<_> = probes.iter().filter_map(good).collect();
    // Orchestrators may write them into the records of a run.
    for (agent, account, stages) in ledger.runs.values().filter_map(|stages| {
        let of = |s: &str| stages.get(s).unwrap_or(&Value::Null);
        let agent = text_of(&of("end")["agent"]).or_else(|| text_of(&of("start")["agent"]))?;
        let account = called.account(&agent, [&of("end")[ACCOUNT], &of("start")[ACCOUNT]]);
        Some((agent_name(&agent), account, stages))
    }) {
        for (stage, key) in [
            ("start", "quota_before_pct"),
            ("end", "quota_before_pct"),
            ("end", "quota_after_pct"),
        ] {
            let of = stages.get(stage).unwrap_or(&Value::Null);
            let used = amount(&of[key]).filter(|used| *used <= 100.);
            let weekly = of["window"].as_str().is_none_or(|w| w == "weekly");
            let begun = || stages.get("start").and_then(when);
            let at = match (stage, key) {
                ("end", "quota_before_pct") => begun(),
                _ => when(of),
            };
            let (Some(used), Some(at), true) = (used, at.filter(|at| *at <= now), weekly) else {
                continue;
            };
            // Of the week that a reading around it is of.
            let near = |r: &&Reading| r.agent == agent && r.reset > at && r.reset - at <= WEEK;
            let Some(reset) = out.iter().filter(near).map(|r| r.reset).min() else {
                continue;
            };
            out.push(Reading {
                agent: agent.clone(),
                account: account.clone(),
                at,
                used,
                reset,
                stored: false,
            });
        }
    }
    out
}

/// What a group of runs used of an account.
#[derive(Default)]
struct Group {
    used: f64,
    estimate: bool,
    runs: u64,
    minutes: f64,
}

/// One account, and the runs that may have used it.
struct Account<'a> {
    agent: &'a str,
    name: Option<String>,
    money: bool,
    from: Time,
    until: Option<Time>,
    /// When it was read last.
    read: Time,
    knots: Vec<Knot>,
    runs: Vec<Run>,
}

impl Account<'_> {
    fn json(mut self, origin: Origin) -> Value {
        let paid = |r: &Run| self.money && r.work.said.is_some();
        self.runs.retain(|r| r.work.to > self.from);
        // What they used after the reading is not known yet.
        let newer = self
            .runs
            .iter()
            .filter(|r| r.work.to > self.read && !paid(r));
        let newer = newer.count();
        self.runs.retain(|r| r.work.from < self.read || paid(r));
        for work in self.runs.iter_mut().map(|r| &mut r.work) {
            if work.from < self.from {
                work.from = self.from;
                // It says so of the week before as well.
                work.said = work.said.filter(|_| self.money);
            }
        }
        let work: Vec<_> = self.runs.iter().map(|r| r.work.clone()).collect();
        let (mut shares, outside) = split(&self.knots, &work);
        if self.money {
            // Dollars that a run paid are gone, also before the balance says so.
            for (share, w) in shares.iter_mut().zip(&work) {
                share.used = w.said.unwrap_or(share.used);
            }
        }
        let group = |name: &dyn Fn(&Run) -> Option<String>| {
            let mut groups = BTreeMap::<Option<String>, Group>::new();
            for (run, share) in self.runs.iter().zip(&shares) {
                let group = groups.entry(name(run)).or_default();
                group.used += share.used;
                group.estimate |= share.estimate;
                group.runs += 1;
                let span = (run.work.to - run.work.from).num_seconds() as f64 / 60.;
                group.minutes += span * run.work.part;
            }
            let mut rows: Vec<_> = groups.into_iter().collect();
            rows.sort_by(|a, b| b.1.used.total_cmp(&a.1.used));
            let row = |(at, (name, g)): (usize, (Option<String>, Group))| {
                // Some people sign by an address: it stays where they signed.
                let address = |name: &String| name.contains('@');
                let name = match name {
                    Some(name) if address(&name) => {
                        Some(format!("named by an address ({})", at + 1))
                    }
                    name => name,
                };
                json!({"name": name, "used": g.used, "estimate": g.estimate, "runs": g.runs,
                    "minutes": g.minutes.round()})
            };
            Value::Array(rows.into_iter().enumerate().map(row).collect())
        };
        let used = shares.iter().map(|s| s.used).sum::<f64>() + outside;
        json!({"agent": self.agent, "account": self.name,
            "unit": if self.money { "usd" } else { "percent" },
            "since": crate::clock::seconds(self.from),
            "until": self.until.map(crate::clock::seconds),
            "read_at": crate::clock::seconds(self.read),
            "used": used, "outside_aeon": outside,
            "estimate": shares.iter().any(|s| s.estimate),
            "newer": newer,
            "people": group(&|r| Some(origin(&r.id)?.1)),
            "orchestrators": group(&|r| Some(origin(&r.id)?.0)),
            "os_accounts": group(&|r| r.os_account.clone())})
    }
}

/// The accounts that `named` things of one agent speak of. One name stands
/// for all of them, also for those from before accounts had names.
fn accounts<'a>(named: impl Iterator<Item = Option<&'a str>>) -> Vec<Option<&'a str>> {
    let all: BTreeSet<_> = named.collect();
    match all.iter().flatten().count() {
        0 | 1 => vec![all.into_iter().flatten().next()],
        _ => all.into_iter().collect(),
    }
}

fn document(records: &[Value], called: &Called, origin: Origin, now: Time) -> Value {
    let mut replay = Replay::default();
    let past = |r: &&Value| when(r).is_none_or(|t| t < now);
    let records: Vec<_> = records.iter().filter(past).cloned().collect();
    for (i, record) in records.iter().enumerate() {
        let Value::Object(mut fields) = record.clone() else {
            continue;
        };
        // An end of no run was one all the same.
        if record["event"] == "task-end" && record["run_id"].is_null() {
            fields.insert("run_id".into(), json!(format!("#{i}")));
        }
        replay.accept(fields);
    }
    let ledger = replay.finish();
    let runs = runs(&ledger, called, now);
    let readings = readings(&records, &ledger, called, now);
    let agents: BTreeSet<_> = readings.iter().map(|r| r.agent.as_str()).collect();
    let mut out = Vec::new();
    for agent in agents.into_iter().filter(|a| !metered(a)) {
        // An account that nobody reads or uses any more is not of this week.
        let mine = readings.iter().filter(|r| r.agent == agent);
        let mine: Vec<_> = mine.filter(|r| r.reset + WEEK > now).collect();
        let worked = runs.iter().filter(|r| r.agent == agent);
        let worked = worked.filter(|r| r.work.to + WEEK * 2 > now);
        let named = mine
            .iter()
            .filter(|r| !r.stored)
            .map(|r| r.account.as_deref());
        let accounts = accounts(named.chain(worked.clone().map(|r| r.account.as_deref())));
        for name in &accounts {
            let one = accounts.len() == 1;
            let of = |account: &Option<String>| one || account.as_deref() == *name;
            let mine = || {
                let mine = mine.iter().filter(|r| of(&r.account));
                mine.filter(|r| one || !r.stored)
            };
            let Some(last) = mine().max_by_key(|r| r.at) else {
                continue;
            };
            let from = last.reset - WEEK;
            let near = |r: &&&Reading| (r.reset - last.reset).abs() <= ROUNDED && r.at >= from;
            let mut knots: Vec<_> = mine().filter(near).map(|r| (r.at, r.used)).collect();
            knots.push((from, 0.));
            let account = Account {
                agent,
                name: name.map(str::to_owned),
                money: false,
                from,
                until: Some(last.reset),
                read: last.at,
                knots,
                runs: worked.clone().filter(|r| of(&r.account)).cloned().collect(),
            };
            out.push(account.json(origin));
        }
    }
    out.extend(router(&records, &runs, called).map(|a| a.json(origin)));
    json!({"schema_version": 1, "report": "usage", "generated_for": crate::clock::seconds(now),
        "accounts": out})
}

/// The account that pays for all agents on OpenRouter, since money was paid
/// in last.
fn router(records: &[Value], runs: &[Run], called: &Called) -> Option<Account<'static>> {
    let of_it = |r: &Value| filled(r, "agent").is_none_or(|a| metered(&agent_name(a)));
    let balances = || {
        records
            .iter()
            .filter(|r| r["event"] == "balance" && of_it(r))
    };
    let left = |r: &Value| Some((when(r)?, amount(&r["usd_remaining"])?));
    let paid = balances().filter(|r| usage::paid_in(r)).filter_map(left);
    let (from, paid) = paid.max_by_key(|(at, _)| *at)?;
    let after = balances().filter_map(left).filter(|(at, _)| *at >= from);
    let mut knots: Vec<_> = after.map(|(at, usd)| (at, (paid - usd).max(0.))).collect();
    let read = knots.iter().map(|(at, _)| *at).max()?;
    knots.push((from, 0.));
    let mine = runs.iter().filter(|r| metered(&r.agent));
    let mut mine: BTreeMap<_, _> = mine.map(|r| (r.id.as_str(), r.clone())).collect();
    let mut alone = Vec::new();
    for c in charges(records) {
        let run = c.run.and_then(|id| mine.get_mut(id));
        if let Some(run) = run {
            run.work.said = Some(c.usd);
        } else if c.at >= from && c.agent.is_some_and(|a| metered(&agent_name(a))) {
            let (from, to) = (c.at, c.at + Duration::milliseconds(1));
            let said = Some(c.usd);
            alone.push(Run {
                work: Work {
                    from,
                    to,
                    said,
                    ..Work::default()
                },
                ..Run::default()
            });
        }
    }
    let named = |r: &Value| Some((when(r)?, called.account(ROUTER, [&r[ACCOUNT]])?));
    let name = balances().filter_map(named).max_by_key(|(at, _)| *at);
    Some(Account {
        agent: ROUTER,
        name: name.map(|(_, name)| name),
        money: true,
        from,
        until: None,
        read,
        knots,
        runs: mine.into_values().chain(alone).collect(),
    })
}

fn text(data: &Value) -> String {
    let accounts = data["accounts"].as_array().map_or(&[][..], Vec::as_slice);
    if accounts.is_empty() {
        return "no reading of an account in the last week: aeon quota reads them\n".into();
    }
    let word = |v: &Value| v.as_str().unwrap_or("?").replace(char::is_control, " ");
    let time = |v: &Value| {
        let time = word(v).replace('T', " ");
        format!("{} UTC", time.get(..16).unwrap_or(&time))
    };
    let mut out = Vec::new();
    for account in accounts {
        let money = account["unit"] == "usd";
        let used = |v: &Value| match (v.as_f64().unwrap_or(0.), money) {
            (usd, true) => format!("${usd:.2}"),
            (percent, false) => format!("{percent:.1}%"),
        };
        let name = match account["account"].as_str() {
            Some(_) => word(&account["account"]),
            None => "account without a nickname".into(),
        };
        out.push(format!(
            "{} ({name}): {} used since {}, read {}",
            word(&account["agent"]),
            used(&account["used"]),
            time(&account["since"]),
            time(&account["read_at"]),
        ));
        let mut table = vec![["", "", "USED", "RUNS", "MINUTES", ""].map(str::to_owned)];
        for (key, kind) in [
            ("people", "person"),
            ("orchestrators", "orchestrator"),
            ("os_accounts", "system account"),
        ] {
            for row in account[key].as_array().into_iter().flatten() {
                let name = match row["name"].is_null() {
                    true => "not said".into(),
                    false => word(&row["name"]),
                };
                let note = if row["estimate"] == true {
                    "estimate"
                } else {
                    ""
                };
                let number = |key: &str| format!("{:.0}", row[key].as_f64().unwrap_or(0.));
                table.push([
                    kind.into(),
                    name,
                    used(&row["used"]),
                    number("runs"),
                    number("minutes"),
                    note.into(),
                ]);
            }
        }
        let outside = used(&account["outside_aeon"]);
        let [none, last, dash] = ["", "", "-"].map(str::to_owned);
        let row = [
            "outside Aeon".into(),
            none,
            outside,
            dash.clone(),
            dash,
            last,
        ];
        table.push(row);
        let count = |cell: &String| cell.chars().count();
        let wide = |at: usize| table.iter().map(|r| count(&r[at])).max().unwrap_or(0);
        let widths: Vec<_> = (0..table[0].len()).map(wide).collect();
        for row in &table {
            let cell = |(at, cell): (usize, &String)| match at {
                2..=4 => format!("{cell:>0$}", widths[at]),
                _ => format!("{cell:<0$}", widths[at]),
            };
            let cells: Vec<_> = row.iter().enumerate().map(cell).collect();
            out.push(format!("  {}", cells.join("  ").trim_end()));
        }
        let newer = account["newer"].as_u64().unwrap_or(0);
        if newer > 0 {
            let runs = if newer == 1 { "run" } else { "runs" };
            out.push(format!(
                "  {newer} {runs} worked after that reading: what was used since is not in it"
            ));
        }
        out.push(String::new());
    }
    if accounts.iter().any(|a| a["estimate"] == true) {
        out.push(
            "estimate: nobody read the account when each of these runs began and ended, or several \
             ran at once; what it used is split by their minutes"
                .into(),
        );
    }
    out.join("\n").trim_end().to_owned() + "\n"
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
