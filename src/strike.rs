// SPDX-License-Identifier: BSD-3-Clause
//! Runs that say nothing about a model, and the one filter that leaves them
//! out of every figure.
//!
//! `aeon strike` (`invalidate`) adds a record; nothing is rewritten or
//! deleted, and an undo (`validate`) is another record. Only a decision of
//! someone who may make it counts, and [`crate::identity`] says who that is.
//! A run is also left out from the start when its cause is one of
//! [`crate::cause::NOT_THE_MODEL`] and it did not land: that is Aeon's own
//! finding, and a decision stands over it.

use crate::cause;
use crate::identity::{Book, By, Marks, Rank, Verdict};
use crate::ledger::archive::Unread;
use crate::names::agent_name;
use crate::store::kept::Kept;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

mod feedback;
pub(crate) use feedback::{NO_AGENT, checked, program, screen};
pub use feedback::{dispute, execute, flag, validate};

/// Whose fault a struck run is.
pub const FAULTS: [&str; 3] = ["setup", "provider", "record"];

/// The event kinds of a strike and of its undo.
pub const STRIKE: &str = "strike";
pub const UNDO: &str = "unstrike";
/// What the filter leaves in the place of a struck run's events: who ran
/// what, and why it does not count.
pub const LEFT: &str = "struck";

/// Why a run is left out.
#[derive(Clone, Debug, PartialEq)]
pub struct Strike {
    /// `strike`, `correction`, `cause`, `unsigned` or `host`.
    pub from: &'static str,
    pub fault: String,
    pub reason: String,
    pub by: Option<String>,
    pub ts: Option<String>,
    /// Who decided it: a name and what they are here, or Aeon.
    pub decided_by: String,
    /// The fingerprint of the key that signed it.
    pub key: Option<String>,
}

/// Who leaves out a run whose cause Aeon read from the CLI's own message.
const AEON: &str = "Aeon";

impl Strike {
    fn why(&self) -> String {
        format!("{}: {}", self.fault, self.reason)
    }

    fn json(&self, id: &str) -> Value {
        json!({"run_id": id, "from": self.from, "fault": self.fault, "reason": self.reason,
               "by": self.by, "ts": self.ts, "decided_by": self.decided_by,
               "decided_key": self.key})
    }
}

/// The end of one run, for [`Strikes::problems`].
#[derive(Clone, Debug)]
struct End {
    agent: String,
    ts: String,
    cause: String,
    line: String,
}

/// Every run and benchmark attempt that is left out under one state dir.
#[derive(Clone, Debug, Default)]
pub struct Strikes {
    left: BTreeMap<String, Strike>,
    /// Counted again on request, whatever their cause.
    restored: BTreeSet<String>,
    ends: Vec<End>,
    pub(crate) feedback: feedback::Index,
    /// Who may decide, and which decisions were refused.
    pub(crate) book: Arc<Book>,
    /// The host of each run.
    hosts: HashMap<String, Option<crate::host::Of>>,
    /// Only results of this host are looked at.
    only: Option<crate::host::Only>,
}

/// The decisions of one state dir as they were last read.
type Read = Kept<Result<Arc<Strikes>, Unread>>;

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// What a cause that is not the model's leaves out by itself.
fn told_by(cause: &str, ts: Option<&str>) -> Strike {
    Strike {
        from: "cause",
        fault: cause::fault(cause).into(),
        reason: format!("cause {cause}"),
        by: None,
        ts: ts.map(str::to_owned),
        decided_by: AEON.into(),
        key: None,
    }
}

/// The fault a correction's `failure_kind` names, when it is not the model's.
pub(crate) fn corrected(kind: &str) -> Option<&'static str> {
    let kind = kind.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    match kind.as_str() {
        "permission-stop" | "files-not-in-chat" | "stale-base" => Some("setup"),
        "rate-limit" | "provider-error" => Some("provider"),
        k if k.starts_with("harness-") || k.starts_with("harness:") => Some("setup"),
        _ => None,
    }
}

impl Strikes {
    /// Read the decisions in `events`, in any order.
    pub fn from_events(events: &[Value]) -> Self {
        Self::of(events, Marks::default(), &[])
    }

    /// The same with what `marks` add, and with decisions that are not
    /// written yet, each taken for one of who stands beside it.
    fn of(events: &[Value], marks: Marks, new: &[(Value, By)]) -> Self {
        let (mut book, mut verdicts) = Book::read(events, marks);
        let lacking = book.lacking(events);
        verdicts.extend(new.iter().map(|(_, by)| {
            let rank = Rank {
                tier: crate::identity::Tier::Settled,
                after: u64::MAX,
                number: u64::MAX,
            };
            Some(Verdict::Counts(by.clone(), rank))
        }));
        // By run: the rank, time and order of the newest decision, and that.
        let mut out = Self::default();
        type Newest = ((Rank, i64, usize), Option<Strike>);
        let mut newest: HashMap<&str, Newest> = HashMap::new();
        let mut landed = BTreeSet::new();
        let mut agents: HashMap<&str, &str> = HashMap::new();
        let mut ends: BTreeMap<&str, &Value> = BTreeMap::new();
        // By run: how much the record that names its host is worth, and that.
        type Hosted = ((bool, bool, bool), Option<crate::host::Of>);
        let mut hosts: HashMap<&str, Hosted> = HashMap::new();
        let all = events.iter().chain(new.iter().map(|(e, _)| e));
        for (at, (e, verdict)) in all.zip(&verdicts).enumerate() {
            let refused = matches!(verdict, Some(Verdict::Refused(_)));
            let Some(event) = text(e, "event") else {
                continue;
            };
            let id = match event {
                "correction" | "correct" => text(e, "replaces").or_else(|| text(e, "run_id")),
                _ => text(e, "run_id"),
            };
            let Some(id) = id else { continue };
            // A run is of the host that started or ended it: who judges it
            // may sit elsewhere.
            let of = book.hosts.of(e);
            let ran = matches!(event, "start" | "end");
            let place = (ran, of.as_ref().is_some_and(|of| !of.later), of.is_some());
            if hosts.get(id).is_none_or(|(known, _)| *known < place) {
                hosts.insert(id, (place, of));
            }
            if !refused {
                out.feedback.observe(id, e);
            }
            if let Some(agent) = text(e, "agent") {
                agents.insert(id, agent);
            }
            if refused {
                continue;
            }
            let (by, rank) = match verdict {
                Some(Verdict::Counts(by, rank)) => (by.say(), *rank),
                _ => (AEON.into(), Rank::default()),
            };
            // What an unsigned record says about a key is nobody's word.
            let signed = matches!(verdict, Some(Verdict::Counts(by, _)) if by.role != "unsigned");
            let strike = |from, fault: &str, reason: &str| Strike {
                from,
                fault: fault.into(),
                reason: reason.into(),
                by: text(e, "by").map(str::to_owned),
                ts: text(e, "ts").map(str::to_owned),
                decided_by: by.clone(),
                key: text(e, "signer").filter(|_| signed).map(str::to_owned),
            };
            let decision = match event {
                STRIKE => Some(strike(
                    "strike",
                    text(e, "fault").unwrap_or("record"),
                    text(e, "reason").unwrap_or("no reason was given"),
                )),
                UNDO => None,
                "correction" | "correct" => match text(e, "failure_kind") {
                    // Another kind takes an earlier one back.
                    Some(kind) => corrected(kind).map(|fault| strike("correction", fault, kind)),
                    None => continue,
                },
                "outcome" => {
                    if e["result"] == "landed" {
                        landed.insert(id);
                    }
                    continue;
                }
                "end" => {
                    // Aeon's own record of a run may stand beside another.
                    if text(e, "cause").is_some() || !ends.contains_key(id) {
                        ends.insert(id, e);
                    }
                    continue;
                }
                _ => continue,
            };
            let when = text(e, "ts")
                .and_then(crate::report::hourly::parse_time)
                .map_or(i64::MIN, |t| t.timestamp_millis());
            let place = (rank, when, at);
            let known = newest.get(id).is_some_and(|(newer, was)| {
                // A correction of another kind is no word on a strike.
                *newer > place
                    || decision.is_none()
                        && event != UNDO
                        && was.as_ref().is_none_or(|w| w.from == "strike")
            });
            if !known {
                newest.insert(id, (place, decision));
            }
        }
        out.feedback.finish();
        for (id, (_, decision)) in newest {
            match decision {
                Some(strike) => drop(out.left.insert(id.to_owned(), strike)),
                None => drop(out.restored.insert(id.to_owned())),
            }
        }
        for (id, e) in ends {
            let cause = text(e, "cause").unwrap_or("unknown");
            let line = text(e, "cause_line").unwrap_or_default();
            if cause::is_not_the_model(cause)
                && !landed.contains(id)
                && !out.restored.contains(id)
                && !out.left.contains_key(id)
            {
                let strike = told_by(cause, text(e, "ts"));
                out.left.insert(id.to_owned(), strike);
            }
            if let Some(agent) = text(e, "agent").or_else(|| agents.get(id).copied()) {
                out.ends.push(End {
                    agent: agent_name(agent),
                    ts: text(e, "ts").unwrap_or_default().to_owned(),
                    cause: cause.to_owned(),
                    line: line.to_owned(),
                });
            }
        }
        for (id, why) in lacking {
            if !out.restored.contains(&id) && !out.left.contains_key(&id) {
                let strike = Strike {
                    from: "unsigned",
                    fault: "record".into(),
                    reason: why,
                    by: None,
                    ts: None,
                    decided_by: AEON.into(),
                    key: None,
                };
                out.left.insert(id, strike);
            }
        }
        out.hosts = hosts
            .into_iter()
            .map(|(id, (_, of))| (id.to_owned(), of))
            .collect();
        out.book = Arc::new(book);
        out.ends
            .sort_by(|a, b| (&a.agent, &a.ts).cmp(&(&b.agent, &b.ts)));
        out
    }

    /// The decisions of the state dir `root`: its records, live and archived,
    /// and the runs in Aeon's own event log. Read again only after a change.
    /// While a report looks at one host, the runs of others are left out too
    /// ([`crate::host::with`]). An error when a file cannot be read: without
    /// all of the records nobody can say which runs count.
    pub fn load(root: &Path) -> Result<Arc<Self>, Unread> {
        let all = Self::load_all(root)?;
        Ok(match crate::host::only() {
            Some(only) => Arc::new(all.of_host(only)),
            None => all,
        })
    }

    fn of_host(&self, only: crate::host::Only) -> Self {
        let mut out = self.clone();
        for (id, of) in &self.hosts {
            if let Some(why) = only.not(of.as_ref()) {
                let strike = || Self::elsewhere(why);
                out.left.entry(id.clone()).or_insert_with(strike);
            }
        }
        out.only = Some(only);
        out
    }

    fn elsewhere(why: String) -> Strike {
        Strike {
            from: "host",
            fault: "host".into(),
            reason: why,
            by: None,
            ts: None,
            decided_by: AEON.into(),
            key: None,
        }
    }

    /// Why the result `doc` is not looked at, for the host it names.
    pub(crate) fn not_here(&self, doc: &Value) -> Option<String> {
        let why = self.only.as_ref()?.not(self.book.hosts.of(doc).as_ref())?;
        Some(Self::elsewhere(why).why())
    }

    /// The host of every run.
    pub(crate) fn hosts(&self) -> impl Iterator<Item = Option<&crate::host::Of>> {
        self.hosts.values().map(Option::as_ref)
    }

    /// The host of the run `id`; None when nothing is known of it.
    pub(crate) fn host(&self, id: &str) -> Option<Option<&crate::host::Of>> {
        self.hosts.get(id).map(Option::as_ref)
    }

    fn load_all(root: &Path) -> Result<Arc<Self>, Unread> {
        static KEPT: Mutex<BTreeMap<PathBuf, Read>> = Mutex::new(BTreeMap::new());
        let mut all = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        // The tests of one process use many folders, a user one or two.
        if all.len() >= 8 && !all.contains_key(root) {
            all.clear();
        }
        let strikes = Self::kept(all.entry(root.to_owned()).or_default(), root);
        if strikes.is_err() {
            // Perhaps only for a moment: look again next time.
            all.remove(root);
        }
        strikes
    }

    /// What `kept` holds, read again after a change of the records or the
    /// log. records.db is no reason: it only repeats what the log said, a
    /// moment after each event.
    fn kept(kept: &mut Read, root: &Path) -> Result<Arc<Self>, Unread> {
        let mut files = crate::store::kept::records(root);
        files.push(crate::ledger::own::log(root));
        let read = || Ok(Arc::new(Self::now(root)?.0));
        kept.get(files, String::new(), read).clone()
    }

    /// Read now, with the records it was read from.
    fn now(root: &Path) -> Result<(Self, Vec<Value>), Unread> {
        let rows = rows(root)?;
        // Without an identity no signature is looked at.
        let is = |key: &str, value: &str| {
            let mut found = rows
                .iter()
                .filter(|e| e["event"] == crate::identity::IDENTITY);
            found.any(|e| e[key] == value)
        };
        let marks = match is("kind", "person") {
            true => Marks::read(root, is("op", "require"))?,
            false => Marks::default(),
        };
        Ok((Self::of(&rows, marks, &[]), rows))
    }

    pub fn get(&self, id: &str) -> Option<&Strike> {
        self.left.get(id)
    }

    /// Who left a run out.
    pub fn who(&self, id: &str) -> String {
        self.get(id).map_or(AEON.into(), |s| s.decided_by.clone())
    }

    /// Why a run is left out, in one line.
    pub fn why(&self, id: &str) -> Option<String> {
        self.get(id).map(Strike::why)
    }

    pub fn has(&self, id: &str) -> bool {
        self.left.contains_key(id)
    }

    /// How many runs have records of which none names an agent.
    pub fn nameless(&self) -> usize {
        self.feedback.nameless().count()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.left.keys().map(String::as_str)
    }

    /// `events` without those of the runs left out; one [`LEFT`] event stands
    /// for each such run. Readings of a plan or an account stay: they are
    /// about the account, whatever the run was.
    pub fn keep(&self, events: Vec<Value>) -> Vec<Value> {
        let mut out = Vec::with_capacity(events.len());
        let mut left: BTreeMap<String, Value> = BTreeMap::new();
        for mut e in events {
            if e["event"] == STRIKE
                || e["event"] == UNDO
                || e["event"] == crate::identity::IDENTITY
                || e["event"] == crate::identity::CREATED
                || e["event"] == crate::identity::DISPUTE
                || e["event"] == crate::host::EVENT
                || e["event"] == crate::tools::EVENT
                || e["event"] == crate::identity::keyring::EVENT
                || (e["event"] == "flag" && e["flag_id"].is_string())
            {
                continue;
            }
            let id = text(&e, "run_id").map(str::to_owned);
            let Some((id, strike)) = id
                .and_then(|id| Some((self.get(&id)?, id)))
                .map(|(s, id)| (id, s))
            else {
                out.push(e);
                continue;
            };
            match text(&e, "event") {
                Some("probe") => out.push(e),
                // The end of a task may carry a reading of the plan.
                Some("task-end") if e["pacing"].is_object() => out.push(json!({
                    "event": "task-end", "agent": e["agent"], "ts": e["ts"], "pacing": e["pacing"]
                })),
                Some("balance") => {
                    if let Some(reading) = reading(&mut e) {
                        out.push(reading);
                    }
                }
                _ => {
                    let row = left.entry(id.clone()).or_insert_with(|| {
                        json!({"event": LEFT, "run_id": id, "why": strike.why(),
                               "fault": strike.fault, "reason": strike.reason,
                               "decided_by": strike.decided_by})
                    });
                    for key in ["agent", "model", "role", "effort", "task"] {
                        if row[key].is_null() && !e[key].is_null() {
                            row[key] = e[key].take();
                        }
                    }
                    if (row["at"].is_null()
                        || matches!(text(&e, "event"), Some("end" | "task-end")))
                        && !e["ts"].is_null()
                    {
                        row["at"] = e["ts"].take();
                    }
                }
            }
        }
        out.extend(left.into_values());
        out
    }

    /// The same for a replayed ledger: the runs left out move to
    /// [`crate::ledger::Ledger::struck`].
    pub fn apply(&self, ledger: &mut crate::ledger::Ledger) {
        for (id, strike) in &self.left {
            if let Some(stages) = ledger.runs.remove(id) {
                let row = json!({"stages": stages, "why": strike.why(), "strike": strike.json(id)});
                ledger.struck.insert(id.clone(), row);
            }
        }
        for events in ledger.balances.values_mut() {
            let all = std::mem::take(events);
            events.extend(all.into_iter().filter_map(|mut e| {
                match text(&e, "run_id").is_some_and(|id| self.has(id)) {
                    true => reading(&mut e),
                    false => Some(e),
                }
            }));
        }
    }

    /// Mark what does not count in the result of a benchmark pass in `dir`:
    /// the pass itself (`void`), or attempts of it (`void` and `harness`).
    /// An attempt whose CLI was refused a tool, or refused its command line,
    /// is void too, also in a result from before Aeon kept causes.
    pub fn mark(&self, dir: &Path, doc: &mut Value) -> Left {
        let mut left = Left::default();
        let agent = text(doc, "agent").map(agent_name).unwrap_or_default();
        let id = dir.file_name().unwrap_or_default().to_string_lossy();
        let pass = self.get(&id).map(|s| (s.why(), s.decided_by.clone()));
        let pass = pass.or_else(|| Some((self.not_here(doc)?, AEON.into())));
        if let Some((why, _)) = &pass
            && doc.is_object()
        {
            doc["void"] = json!(why);
        }
        let known = doc["agent"].clone();
        for a in doc
            .get_mut("attempts")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if !a.is_object() {
                continue;
            }
            let id = text(a, "run_id").unwrap_or_default().to_owned();
            let why = pass
                .clone()
                .or_else(|| self.get(&id).map(|s| (s.why(), s.decided_by.clone())))
                .or_else(|| {
                    let refused = !self.restored.contains(&id) && known.is_string();
                    let cause = refused.then(|| spoiled(dir, &id, a)).flatten()?;
                    Some((told_by(cause, None).why(), AEON.into()))
                });
            if let Some((why, by)) = why {
                if a["harness"].is_null() {
                    a["harness"] = json!(LEFT);
                }
                a["void"] = json!(true);
                left.add(&agent, &why, &by);
            }
        }
        if let Some((why, by)) = pass.filter(|_| left.n == 0) {
            left.add(&agent, &why, &by);
        }
        left
    }

    /// Keep the ids left out in a temporary table `struck_run` of `conn`, for
    /// queries over the tables of records.db.
    pub fn table(&self, conn: &rusqlite::Connection) -> rusqlite::Result<()> {
        empty_table(conn)?;
        let mut st = conn.prepare("INSERT OR IGNORE INTO temp.struck_run VALUES (?1)")?;
        for id in self.ids() {
            st.execute([id])?;
        }
        if self.only.is_none() {
            return Ok(());
        }
        // Runs that only the database holds.
        let sql = "SELECT run_id, sent FROM dispatch UNION ALL SELECT run_id, NULL FROM landing
                   WHERE run_id NOT IN (SELECT run_id FROM dispatch)";
        let mut runs = conn.prepare(sql)?;
        let mut runs = runs.query([])?;
        while let Some(row) = runs.next()? {
            let (id, sent): (String, Option<String>) = (row.get(0)?, row.get(1)?);
            if self.host(&id).is_none() && self.not_here(&json!({"ts": sent})).is_some() {
                st.execute([id])?;
            }
        }
        Ok(())
    }

    /// Each time [`cause::IN_A_ROW`] or more runs of one agent in a row ended
    /// by a cause that is not the model's: one problem of the setup, told once.
    pub fn problems(&self) -> Vec<Value> {
        self.ends
            .chunk_by(|a, b| {
                a.agent == b.agent
                    && cause::is_not_the_model(&a.cause) == cause::is_not_the_model(&b.cause)
            })
            .filter(|row| row.len() >= cause::IN_A_ROW && cause::is_not_the_model(&row[0].cause))
            .map(|row| {
                let last = &row[row.len() - 1];
                json!({"agent": last.agent, "runs": row.len(), "cause": last.cause,
                       "line": last.line, "first": row[0].ts, "last": last.ts,
                       "next": cause::next(&last.cause)})
            })
            .collect()
    }

    /// The problem `agent` is in now, when its newest run just made it one.
    pub fn just_now(&self, agent: &str) -> Option<Value> {
        let agent = agent_name(agent);
        let newest = self.ends.iter().rfind(|e| e.agent == agent)?;
        self.problems().into_iter().rfind(|p| {
            p["agent"] == agent.as_str()
                && p["last"] == newest.ts.as_str()
                && p["runs"] == cause::IN_A_ROW
        })
    }
}

/// One of [`Strikes::problems`] in a sentence.
pub fn problem(p: &Value) -> String {
    let text = |key: &str| p[key].as_str().unwrap_or_default();
    format!(
        "setup problem of {}: {} runs in a row ended by {}: {}. {}",
        text("agent"),
        p["runs"],
        text("cause"),
        text("line").trim_end_matches('.'),
        text("next")
    )
}

/// An empty `struck_run`, unless `conn` has one.
pub fn empty_table(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS struck_run (run_id TEXT PRIMARY KEY)")
}

/// The account reading in a balance event, without the run it was charged to.
fn reading(e: &mut Value) -> Option<Value> {
    let fields = e.as_object_mut()?;
    fields.remove("cost_usd");
    fields.remove("run_id");
    let has = fields
        .iter()
        .any(|(k, v)| k.starts_with("usd_") && v.is_number());
    has.then(|| e.take())
}

/// Why an attempt says nothing about the model, read from its kept cause or,
/// in an older result, from the end of its output.
fn spoiled(dir: &Path, id: &str, a: &Value) -> Option<&'static str> {
    let lost = matches!(
        a["harness"].as_str(),
        None | Some("cli" | "setup" | "permission" | "no_edits")
    );
    if a["pass"] == true || !lost {
        return None;
    }
    // A refused tool ends a run at any point, also after an edit.
    // The oldest results do not say whether anything was edited.
    let unchanged = a["empty_diff"].as_bool();
    let edited = unchanged == Some(false) || unchanged.is_none() && a["exit"] == 0;
    let told = |cause: &str| match cause {
        "permission" => Some("permission"),
        "setup" if !edited => Some("setup"),
        _ => None,
    };
    if let Some(cause) = text(a, "cause") {
        return told(cause);
    }
    // An ID is one folder name; a result cannot send the reader elsewhere.
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    if id.is_empty() || id.len() > 256 || id.starts_with('.') || !id.bytes().all(plain) {
        return None;
    }
    // A timed rating keeps each attempt in a pass folder of its own.
    let within = id.splitn(4, '-').take(3).collect::<Vec<_>>().join("-");
    let logs = [dir.join(id), dir.join(within).join(id)];
    let logs = logs.iter().find(|p| p.is_dir())?;
    let [stdout, stderr] =
        ["stdout.log", "stderr.log"].map(|name| crate::run::record::output_tail(logs, name));
    told(
        cause::of(&cause::Facts {
            exit: a["exit"].as_i64(),
            timed_out: a["timeout"] == true,
            output_bytes: Some((stdout.len() + stderr.len()) as u64),
            stdout: &stdout,
            stderr: &stderr,
            files_changed: unchanged.map(|same| u64::from(!same)),
            change_asked: unchanged.is_some(),
            ..Default::default()
        })
        .0,
    )
}

/// The state dir a benchmark or calibration folder belongs to.
pub fn state_of(dir: &Path) -> &Path {
    match dir.parent() {
        Some(state) if dir.ends_with("bench") || dir.ends_with("calibration") => state,
        _ => dir,
    }
}

/// What a figure left out: how many, whose and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Left {
    pub n: usize,
    why: BTreeMap<String, usize>,
    agents: BTreeMap<String, usize>,
    by: BTreeMap<String, usize>,
}

impl Left {
    pub fn add(&mut self, agent: &str, why: &str, by: &str) {
        self.n += 1;
        *self.by.entry(by.to_owned()).or_default() += 1;
        *self.why.entry(why.to_owned()).or_default() += 1;
        let agent = if agent.is_empty() { "unknown" } else { agent };
        *self.agents.entry(agent.to_owned()).or_default() += 1;
    }

    pub fn merge(&mut self, other: &Left) {
        self.n += other.n;
        for (to, from) in [
            (&mut self.why, &other.why),
            (&mut self.agents, &other.agents),
            (&mut self.by, &other.by),
        ] {
            for (k, n) in from {
                *to.entry(k.clone()).or_default() += n;
            }
        }
    }

    /// Those that [`Strikes::keep`] left out of `events`.
    pub fn of(events: &[Value]) -> Self {
        Self::when(events, |_| true)
    }

    /// Those of them whose run `counts`.
    pub fn when(events: &[Value], counts: impl Fn(&Value) -> bool) -> Self {
        let mut left = Self::default();
        for e in events.iter().filter(|e| e["event"] == LEFT && counts(e)) {
            let agent = text(e, "agent").map(agent_name).unwrap_or_default();
            let by = text(e, "decided_by").unwrap_or(AEON);
            left.add(&agent, text(e, "why").unwrap_or_default(), by);
        }
        left
    }

    /// Those [`Strikes::apply`] left out of a ledger.
    pub fn of_ledger(ledger: &crate::ledger::Ledger) -> Self {
        let mut left = Self::default();
        for row in ledger.struck.values() {
            let stages = row["stages"].as_object().into_iter().flatten();
            let agent = stages.filter_map(|(_, s)| text(s, "agent")).next();
            let agent = agent.map(agent_name).unwrap_or_default();
            let by = text(&row["strike"], "decided_by").unwrap_or(AEON);
            left.add(&agent, text(row, "why").unwrap_or_default(), by);
        }
        left
    }

    pub fn json(&self) -> Value {
        let mut reasons: Vec<_> = self.why.iter().collect();
        reasons.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        let ranked: Vec<_> = reasons
            .into_iter()
            .map(|(why, n)| json!({"reason":why,"runs":n}))
            .collect();
        json!({"runs": self.n, "why": self.why, "agents": self.agents, "reasons":ranked,
            "decided_by": self.by})
    }

    /// Group exclusions in one reporting period by agent, including those
    /// with no counted runs in the period.
    pub(crate) fn by_agent(
        events: &[Value],
        since: chrono::DateTime<chrono::Utc>,
        until: chrono::DateTime<chrono::Utc>,
    ) -> BTreeMap<String, Self> {
        let mut groups = BTreeMap::<String, Self>::new();
        for e in events {
            if e["event"] == LEFT
                && text(e, "at")
                    .and_then(crate::report::hourly::parse_time)
                    .is_some_and(|t| since <= t && t < until)
            {
                let a = text(e, "agent")
                    .map(agent_name)
                    .unwrap_or_else(|| "unknown".into());
                groups.entry(a.clone()).or_default().add(
                    &a,
                    text(e, "why").unwrap_or_default(),
                    text(e, "decided_by").unwrap_or(AEON),
                );
            }
        }
        groups
    }

    /// Add the exclusion summary when anything was left out.
    pub fn note(&self, doc: &mut Value) {
        if self.n > 0 {
            doc["left_out"] = self.json();
        }
    }
}

/// One line on a `left_out` object, None without one.
pub fn line(left: &Value) -> Option<String> {
    let n = left["runs"].as_u64().filter(|n| *n > 0)?;
    let mut pairs: Vec<_> = left["why"].as_object().into_iter().flatten().collect();
    pairs.sort_by_key(|(_, n)| std::cmp::Reverse(n.as_u64()));
    let why: Vec<_> = pairs
        .into_iter()
        .map(|(why, n)| format!("{n} {}", why.replace(char::is_control, " ")))
        .collect();
    let runs = if n == 1 { "run" } else { "runs" };
    let all = || left["decided_by"].as_object().into_iter().flatten();
    // Aeon's own findings say so by their cause.
    let by = match all().any(|(by, _)| by != AEON) {
        true => {
            let by = all().map(|(by, n)| format!("{} {n}", by.replace(char::is_control, " ")));
            format!("; decided by {}", by.collect::<Vec<_>>().join(", "))
        }
        false => String::new(),
    };
    Some(format!("left out {n} {runs}: {}{by}", why.join("; ")))
}

/// Every record of `root` and those of Aeon's own runs.
pub(crate) fn events(root: &Path) -> Result<Vec<Value>, Unread> {
    let rows = rows(root)?.into_iter();
    Ok(rows.map(crate::identity::bare).collect())
}

/// [`events`] with their place in the chain, for [`crate::identity`].
pub(crate) fn rows(root: &Path) -> Result<Vec<Value>, Unread> {
    let files = crate::ledger::archive::records(&crate::store::ledger_dir(root))?;
    let mut out = crate::identity::rows(&files);
    crate::ledger::own::add_records(&mut out, root);
    Ok(out)
}

/// Every ID a strike may name: runs of the records, of the event log and of
/// records.db, benchmark passes and their attempts. Then the attempts that
/// are void by what their CLI said alone.
fn known(
    root: &Path,
    events: &[Value],
    strikes: &mut Strikes,
) -> (BTreeSet<String>, BTreeMap<String, Strike>) {
    let mut void = BTreeMap::new();
    let mut ids: BTreeSet<String> = events
        .iter()
        .filter(|e| e["event"] != STRIKE && e["event"] != UNDO && e["event"] != "flag")
        .filter_map(|e| text(e, "run_id").map(str::to_owned))
        .collect();
    let db = crate::store::ledger_db(root);
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    if db.is_file()
        && let Ok(conn) = rusqlite::Connection::open_with_flags(&db, flags)
    {
        // Older installations can hold runs only in the built database.
        let sql = "SELECT d.run_id,d.agent,coalesce(r.model,d.model),d.task,d.sent,
                          r.effort,r.end,r.usd,l.run_id
                   FROM dispatch d LEFT JOIN run r USING(run_id)
                   LEFT JOIN landing l USING(run_id)";
        if let Ok(mut query) = conn.prepare(sql)
            && let Ok(rows) = query.query_map([], |row| {
                let col = |i| row.get::<_, String>(i).ok();
                let data = json!({
                    "event":"start", "agent":col(1), "model":col(2), "task":col(3),
                    "ts":col(4), "effort":col(5), "finished":col(6).is_some(),
                    "usd":row.get::<_,f64>(7).ok(), "landed":col(8).is_some()
                });
                Ok((row.get::<_, String>(0)?, data))
            })
        {
            for (id, e) in rows.flatten() {
                if !strikes.feedback.runs.contains_key(&id) {
                    strikes.feedback.observe(&id, &e);
                }
                if e["landed"] == true
                    && let Some(run) = strikes.feedback.runs.get_mut(&id)
                {
                    run["landed"] = true.into();
                }
            }
        }
        for table in ["dispatch", "run", "output"] {
            let read = || -> rusqlite::Result<Vec<String>> {
                conn.prepare(&format!("SELECT run_id FROM {table}"))?
                    .query_map([], |r| r.get(0))?
                    .collect()
            };
            ids.extend(read().unwrap_or_default());
        }
    }
    for dir in [crate::store::bench(root), crate::store::calibration(root)] {
        for pass in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            for file in ["result.json", "rating.json"] {
                let path = pass.path().join(file);
                let Ok(text) = crate::bounded::read_text(&path, crate::bounded::STATE_MAX) else {
                    continue;
                };
                ids.insert(pass.file_name().to_string_lossy().into_owned());
                let doc: Value = serde_json::from_str(&text).unwrap_or_default();
                for a in doc["attempts"].as_array().into_iter().flatten() {
                    let Some(id) = self::text(a, "run_id").map(str::to_owned) else {
                        continue;
                    };
                    if !strikes.has(&id)
                        && !strikes.restored.contains(&id)
                        && let Some(cause) = spoiled(&pass.path(), &id, a)
                    {
                        void.insert(id.clone(), told_by(cause, None));
                    }
                    let mut attempt = a.clone();
                    for k in ["agent", "model", "effort", "role", "ts"] {
                        if attempt[k].is_null() {
                            attempt[k] = doc[k].clone();
                        }
                    }
                    if attempt["ts"].is_null()
                        && let Some(t) = doc["timestamp"].as_i64()
                        && let Some(at) = chrono::DateTime::from_timestamp(t, 0)
                    {
                        attempt["ts"] = at.to_rfc3339().into();
                    }
                    attempt["event"] = "attempt".into();
                    strikes.feedback.observe(&id, &attempt);
                    ids.insert(id);
                }
            }
        }
    }
    (ids, void)
}

fn bad(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why.into())
}

fn said(doc: &Value) -> String {
    let mut lines = Vec::new();
    for (key, what) in [
        ("struck", "struck"),
        ("already", "was struck already"),
        ("restored", "counts again"),
        ("not_struck", "was not struck"),
    ] {
        for row in doc[key].as_array().into_iter().flatten() {
            lines.push(match row.as_str() {
                Some(id) => format!("{id} {what}"),
                None => format!(
                    "{}  {}  {}: {}{}",
                    row["run_id"].as_str().unwrap_or_default(),
                    row["ts"].as_str().unwrap_or("-"),
                    row["fault"].as_str().unwrap_or_default(),
                    row["reason"].as_str().unwrap_or_default(),
                    match (row["from"].as_str(), row["decided_by"].as_str()) {
                        (Some("strike"), Some(by)) => format!(" (by {by})"),
                        (Some("strike"), None) => String::new(),
                        (Some("unsigned"), _) => " (Aeon: signatures are asked for)".into(),
                        (from, _) => format!(" (from its {})", from.unwrap_or("record")),
                    }
                ),
            });
        }
    }
    match lines.is_empty() {
        true => "nothing is struck".into(),
        false => lines.join("\n"),
    }
}

#[cfg(test)]
#[path = "strike_tests.rs"]
mod tests;
