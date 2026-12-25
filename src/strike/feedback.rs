// SPDX-License-Identifier: BSD-3-Clause
//! One selection, review and write path for the CLI, top, record and MCP.
//! A decision is written only for one who may make it, with their signature;
//! what anybody else says about a run waits for them as a flag.
use super::*;
use crate::identity::{self, DISPUTE, Kind};
use crate::names::agent_name;
use crate::report::hourly::parse_time;
use crate::sign::{Keys, system};
use crate::{wrong_line, wrong_words};

const FILTERS: [&str; 8] = [
    "agent", "model", "effort", "task", "since", "until", "cause", "match",
];

/// Why a run belongs to no provider.
pub(crate) const NO_AGENT: &str = "record incomplete: no agent named";

#[derive(Default, Debug, Clone)]
pub(crate) struct Index {
    pub runs: BTreeMap<String, Value>,
    pub pending: BTreeMap<String, Value>,
    decisions: BTreeMap<String, Value>,
    closed: BTreeSet<String>,
    problems: BTreeMap<(String, String), Value>,
    /// When each run ended; the live view asks for all of them, often.
    ends: BTreeMap<String, chrono::DateTime<chrono::Utc>>,
}

fn time(e: &Value) -> i64 {
    when(&e["ts"])
}

fn when(ts: &Value) -> i64 {
    ts.as_str()
        .map(str::trim)
        .and_then(parse_time)
        .map_or(i64::MIN, |t| t.timestamp_millis())
}

/// When a run ended: its end record says, else the first record made after it.
fn ended(r: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    let at = |key| text(r, key).and_then(parse_time);
    at("end").or_else(|| at("closed")).or_else(|| at("ts"))
}

fn signature(r: &Value) -> Option<(String, String)> {
    let cause = text(r, "cause")?;
    (cause != "ok" && r["landed"] != true).then_some(())?;
    Some((cause.into(), text(r, "cause_line")?.into()))
}

impl Index {
    pub(super) fn observe(&mut self, id: &str, e: &Value) {
        match text(e, "event") {
            Some("flag") => {
                if let Some(flag) = text(e, "flag_id") {
                    if e["status"] == "refused" {
                        self.closed.insert(flag.into());
                    } else {
                        self.pending.insert(flag.into(), e.clone());
                    }
                }
            }
            Some(STRIKE | UNDO) => {
                if let Some(flag) = text(e, "flag_id") {
                    self.closed.insert(flag.into());
                }
                let last = self.decisions.entry(id.into()).or_default();
                if time(last) <= time(e) {
                    *last = e.clone();
                }
            }
            Some(
                stage @ ("start" | "task-start" | "end" | "task-end" | "outcome" | "verdict"
                | "attempt"),
            ) => {
                let r = self
                    .runs
                    .entry(id.into())
                    .or_insert_with(|| json!({"run_id":id}));
                if r["ts"].is_null() || stage == "start" && !e["ts"].is_null() {
                    r["ts"] = e["ts"].clone();
                }
                if matches!(stage, "end" | "task-end" | "outcome" | "attempt")
                    || e["finished"] == true
                {
                    r["finished"] = true.into();
                    let key = if stage == "end" { "end" } else { "closed" };
                    // A landing hours later does not make it end again.
                    if e["ts"].is_string()
                        && (stage == "end" || r[key].is_null() || time(e) < when(&r[key]))
                    {
                        r[key] = e["ts"].clone();
                    }
                }
                if e["result"] == "landed" {
                    r["landed"] = true.into();
                }
                if stage == "end" {
                    // The word for how it ended, which the tables have too.
                    let how = text(e, "finish_reason").or(text(e, "reason"));
                    if how.is_some() || !r["how"].is_null() {
                        r["how"] = how.into();
                    }
                }
                // Its agent may be the one that was reviewed.
                let by: &[_] = match stage {
                    "verdict" => &["reviewer", "reviewed_by", "by"],
                    "outcome" => &["reviewer"],
                    _ => &[],
                };
                match by.iter().find_map(|key| text(e, key)) {
                    Some(by) => r["reviewed"] = by.into(),
                    None if stage == "verdict" && r["reviewed"].is_null() => {
                        r["reviewed"] = true.into();
                    }
                    None => {}
                }
                for k in [
                    "agent",
                    "task",
                    "title",
                    "model",
                    "effort",
                    "model_used",
                    "model_asked",
                    "effort_used",
                    "effort_asked",
                    "cause",
                    "cause_line",
                    "stderr_tail",
                    "stdout_tail",
                    "error",
                    "result",
                    "cost_usd",
                    "usd",
                    "duration_s",
                    "tokens",
                    "landed_added",
                    "landed_removed",
                    "pass",
                    "pid",
                    "role",
                    "exit",
                    "reported",
                ] {
                    // A name of blanks is none: a later record may still tell it.
                    let none = |v: &Value| v.as_str().map_or(v.is_null(), |s| s.trim().is_empty());
                    let v = match k {
                        "duration_s" => crate::profile::runs::seconds_field(e),
                        _ => &e[k],
                    };
                    if !none(v) && (r[k].is_null() || stage == "end") {
                        r[k] = v.clone();
                    }
                }
            }
            _ => {}
        }
    }
    /// For records made by hand.
    #[cfg(test)]
    pub(crate) fn settle(&mut self) {
        self.finish();
    }
    pub(super) fn finish(&mut self) {
        self.pending.retain(|id, _| !self.closed.contains(id));
        let ends = self.runs.iter();
        self.ends = ends
            .filter_map(|(id, r)| Some((id.clone(), ended(r)?)))
            .collect();
        for (id, d) in &self.decisions {
            if d["event"] == STRIKE
                && d["flag_id"].is_string()
                && let Some(r) = self.runs.get(id)
                && let Some(key) = signature(r)
            {
                let prev = self.problems.entry(key).or_default();
                if time(prev) <= time(d) {
                    *prev = d.clone();
                }
            }
        }
    }
    pub fn ended(&self, id: &str) -> Option<chrono::DateTime<chrono::Utc>> {
        self.ends.get(id).copied()
    }
    /// The runs whose records name no agent.
    pub fn nameless(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.runs.iter().filter(|(_, r)| text(r, "agent").is_none())
    }
    pub fn problem(&self, r: &Value) -> Option<String> {
        let d = self.problems.get(&signature(r)?)?;
        if d["run_id"] == r["run_id"] {
            return None;
        }
        let fix = text(d, "fix")
            .map(|s| format!("; fix: {s}"))
            .unwrap_or_default();
        Some(format!("Known problem: {}{fix}", text(d, "reason")?))
    }
}

/// A line that somebody gives with a record, without secrets.
pub(crate) fn checked(s: &str) -> io::Result<String> {
    if s.trim().is_empty() || s.chars().count() > 500 || s.chars().any(char::is_control) {
        return Err(wrong_words(
            "expected 1 to 500 characters without control characters",
        ));
    }
    Ok(crate::secrets::blank(s.trim()))
}

fn field<'a>(r: &'a Value, key: &str) -> Option<&'a str> {
    match key {
        "model" => text(r, "model_used")
            .or_else(|| text(r, "model"))
            .or_else(|| text(r, "model_asked")),
        "effort" => text(r, "effort_used")
            .or_else(|| text(r, "effort"))
            .or_else(|| text(r, "effort_asked")),
        _ => text(r, key),
    }
}

fn contains(r: &Value, s: &str) -> bool {
    ["cause_line", "stderr_tail", "stdout_tail", "error"]
        .iter()
        .any(|k| text(r, k).is_some_and(|t| t.contains(s)))
}

fn matches(r: &Value, args: &Value) -> bool {
    FILTERS.iter().all(|&k| {
        let Some(want) = text(args, k) else {
            return true;
        };
        match k {
            "match" => contains(r, want),
            "since" | "until" => text(r, "ts")
                .and_then(parse_time)
                .zip(parse_time(want))
                .is_some_and(|(t, bound)| {
                    if k == "since" {
                        t >= bound
                    } else if want.len() == 10 {
                        t.date_naive() <= bound.date_naive()
                    } else {
                        t <= bound
                    }
                }),
            "agent" => {
                field(r, k).is_some_and(|v| agent_name(v).eq_ignore_ascii_case(&agent_name(want)))
            }
            _ => field(r, k) == Some(want),
        }
    })
}

/// Who gives a command. A worker of Aeon never decides as the owner of the
/// machine, whatever name it gives.
#[derive(Default)]
pub(super) struct Caller {
    /// It runs inside a run, whose agent and model are these when known.
    pub worker: bool,
    pub agent: Option<String>,
    pub model: Option<String>,
}

impl Caller {
    fn here(root: &Path) -> Self {
        let named = |key| std::env::var(key).ok().filter(|s| !s.is_empty());
        Self {
            worker: identity::worker(root),
            agent: named("AEON_FEEDBACK_AGENT"),
            model: named("AEON_FEEDBACK_MODEL"),
        }
    }
}

/// Tells the caller for a state dir; tests hand in their own.
pub(super) type Who = fn(&Path) -> Caller;

/// `aeon strike` and `aeon invalidate`.
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    cli(args, false, Caller::here)
}
pub fn flag(args: Vec<OsString>) -> io::Result<String> {
    cli(args, true, Caller::here)
}

/// The words of a command: run IDs, its flags, the state dir and `--json`.
type Words = (Vec<String>, Map<String, Value>, PathBuf, bool);

/// `takes` are the flags with a value, `switches` those without one.
fn words(args: Vec<OsString>, takes: &[&str], switches: &[&str]) -> io::Result<Words> {
    let (mut ids, mut opts, mut root, mut json) = (vec![], Map::new(), None, false);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let word = arg.to_str().ok_or_else(wrong_line)?;
        match word {
            "--root" if root.is_none() => {
                root = Some(PathBuf::from(it.next().ok_or_else(wrong_line)?));
            }
            "--json" if !json => json = true,
            _ if !word.starts_with("--") => ids.push(word.to_owned()),
            _ => {
                let value = if switches.contains(&word) {
                    json!(true)
                } else {
                    let value = it.next().filter(|_| takes.contains(&word));
                    let value = value.and_then(|v| v.into_string().ok());
                    value.ok_or_else(wrong_line)?.into()
                };
                if opts.insert(word[2..].replace('-', "_"), value).is_some() {
                    return Err(wrong_line());
                }
            }
        }
    }
    let root = root.unwrap_or_else(crate::store::default_root);
    Ok((ids, opts, root, json))
}

fn shown(doc: &Value, json: bool) -> String {
    match json {
        true => crate::canonical::text(doc),
        false => describe(doc),
    }
}

/// `aeon validate`: the run counts, whatever was said about it.
pub fn validate(args: Vec<OsString>) -> io::Result<String> {
    validate_as(args, Caller::here)
}

pub(super) fn validate_as(args: Vec<OsString>, who: Who) -> io::Result<String> {
    let (ids, mut opts, root, json) = words(args, &["--reason", "--by"], &[])?;
    if ids.is_empty() {
        return Err(wrong_line());
    }
    opts.insert("run_ids".into(), json!(ids));
    let args = Value::Object(opts);
    let doc = apply(&root, VALIDATE, args, false, &*system(&root), &who(&root))?;
    Ok(shown(&doc, json))
}

/// `aeon dispute`: anybody says that a decision is wrong; the administrator
/// settles it.
pub fn dispute(args: Vec<OsString>) -> io::Result<String> {
    dispute_as(args, Caller::here)
}

pub(super) fn dispute_as(args: Vec<OsString>, who: Who) -> io::Result<String> {
    let takes = ["--reason", "--evidence", "--by", "--settle", "--fault"];
    let (ids, mut opts, root, json) = words(args, &takes, &["--list"])?;
    let settle = opts.remove("settle");
    let list = opts.remove("list").is_some();
    if list != ids.is_empty() || ids.len() > 1 || list && (!opts.is_empty() || settle.is_some()) {
        return Err(wrong_line());
    }
    if list {
        let disputes = Strikes::load(&root)?.book.disputes.clone();
        if disputes.is_empty() && !json {
            return Ok("no open dispute".into());
        }
        let doc = json!({"disputes": disputes.values().collect::<Vec<_>>()});
        return Ok(shown(&doc, json));
    }
    if text(&json!(opts), "reason").is_none() {
        return Err(wrong_line());
    }
    let keys = system(&root);
    let Some(settle) = settle.as_ref().and_then(Value::as_str) else {
        let doc = open_dispute(&root, &ids[0], &opts, &*keys)?;
        return Ok(shown(&doc, json));
    };
    let action = match settle {
        "valid" if !opts.contains_key("fault") => VALIDATE,
        "invalid" => STRIKE,
        _ => return Err(wrong_line()),
    };
    if opts.contains_key("by") || opts.contains_key("evidence") {
        return Err(wrong_line());
    }
    let mut args = Value::Object(opts);
    args["run_ids"] = json!(ids);
    args["include_landed"] = (action == STRIKE).into();
    args["settles"] = true.into();
    let doc = apply(&root, action, args, false, &*keys, &who(&root))?;
    Ok(shown(&doc, json))
}

fn open_dispute(
    root: &Path,
    id: &str,
    opts: &Map<String, Value>,
    keys: &dyn Keys,
) -> io::Result<Value> {
    if opts.contains_key("fault") {
        return Err(wrong_line());
    }
    let source = events(root)?;
    if !known(root, &source, &mut Strikes::from_events(&source))
        .0
        .contains(id)
    {
        return Err(unknown(id));
    }
    let mut event = Map::new();
    for (key, value) in opts {
        event.insert(
            key.clone(),
            checked(value.as_str().unwrap_or_default())?.into(),
        );
    }
    event.insert("event".into(), DISPUTE.into());
    event.insert("run_id".into(), id.into());
    event.insert("ts".into(), crate::clock::stamp().into());
    // An orchestrator of this account signs it, as that asks nobody.
    let book = Strikes::load(root)?.book.clone();
    let name = event.get("by").and_then(Value::as_str).map(str::to_owned);
    let signer = name
        .as_ref()
        .and_then(|name| identity::mine(&book, keys, Kind::Orchestrator, Some(name)));
    if name.is_none() {
        let me = crate::discover::dispatch::me();
        event.insert(
            "by".into(),
            if me.is_empty() {
                "owner".into()
            } else {
                me.into()
            },
        );
    }
    let (mut signed, mut machine) = (None, None);
    if let Some(at) = signer {
        let mut event = event.clone();
        machine = identity::working_machine(root, keys);
        signed = identity::bind(root, &mut event, machine.as_ref())
            .and_then(|()| identity::sign_all(keys, &book.all[at], vec![event]))
            .ok()
            .and_then(|mut all| all.pop());
    }
    crate::store::record::append_signed(root, signed.unwrap_or(event), machine.as_ref())?;
    let disputes = Strikes::load(root)?.book.disputes.clone();
    Ok(json!({"disputes": disputes.get(id)}))
}

/// The action of `aeon validate`: written also when the run counts already,
/// so that no lower one leaves it out afterwards.
const VALIDATE: &str = "validate";

pub(super) fn cli(args: Vec<OsString>, flag: bool, who: Who) -> io::Result<String> {
    let takes = [
        "--reason",
        "--fault",
        "--by",
        "--evidence",
        "--fix",
        "--agent",
        "--model",
        "--task",
        "--effort",
        "--cause",
        "--match",
        "--since",
        "--until",
    ];
    let mut switches = vec!["--where", "--yes", "--list", "--include-landed"];
    switches.extend(match flag {
        true => &["--accept", "--refuse"][..],
        false => &["--undo"],
    });
    let (ids, mut opts, root, json) = words(args, &takes, &switches)?;
    let yes = opts.remove("yes").is_some();
    let batch = opts.remove("where").is_some();
    if batch != FILTERS.iter().any(|k| opts.contains_key(*k)) || (batch && !ids.is_empty()) {
        return Err(wrong_line());
    }
    let mut action = if flag { "flag" } else { STRIKE };
    for key in ["undo", "list", "accept", "refuse"] {
        if opts.remove(key).is_some() {
            if !matches!(action, "flag" | STRIKE) {
                return Err(wrong_line());
            }
            action = if key == "undo" { UNDO } else { key };
        }
    }
    let says = !matches!(action, "flag" | STRIKE) || opts.contains_key("reason");
    let named = action != "flag" || opts.contains_key("by");
    if !says || !named || !picks(action, batch, ids.len()) {
        return Err(wrong_line());
    }
    opts.insert("run_ids".into(), json!(ids));
    let args = Value::Object(opts);
    let dry = batch && !yes;
    let doc = apply(&root, action, args, dry, &*system(&root), &who(&root))?;
    Ok(shown(&doc, json))
}

/// Whether a command names what it is about: runs or conditions, one flag, or
/// at most one batch to list.
fn picks(action: &str, selecting: bool, ids: usize) -> bool {
    match action {
        "list" => !selecting && ids <= 1,
        "accept" | "refuse" => !selecting && ids == 1,
        _ => selecting == (ids == 0),
    }
}

/// Program input never supplies owner status, review decisions or a state path.
pub(crate) fn program(
    root: &Path,
    action: &str,
    mut args: Map<String, Value>,
) -> io::Result<Value> {
    if !matches!(action, "flag" | STRIKE | UNDO) || !args.contains_key("by") {
        return Err(bad("feedback needs by"));
    }
    let dry = args
        .remove("dry_run")
        .map_or(Some(true), |v| v.as_bool())
        .ok_or_else(|| bad("dry_run is true or false"))?;
    if let Some(id) = args.remove("run_id")
        && args.insert("run_ids".into(), json!([id])).is_some()
    {
        return Err(bad("give run_id or run_ids, not both"));
    }
    let (args, who) = (Value::Object(args), Caller::here(root));
    apply(root, action, args, dry, &*system(root), &who)
}

pub(crate) fn screen(root: &Path, action: &str, args: Value, keys: &dyn Keys) -> io::Result<Value> {
    apply(root, action, args, false, keys, &Caller::here(root))
}

fn list(
    strikes: &Strikes,
    void: &BTreeMap<String, Strike>,
    batch: Option<&str>,
) -> io::Result<Value> {
    let mut rows = Vec::new();
    let mut batches = BTreeMap::<String, Value>::new();
    let index = &strikes.feedback;
    for (id, s) in strikes.left.iter().chain(void) {
        let mut row = s.json(id);
        if let Some(decision) = index.decisions.get(id).filter(|_| s.from == STRIKE) {
            for key in ["batch", "evidence", "fix", "flag_id", "proposed_by"] {
                if !decision[key].is_null() {
                    row[key] = decision[key].clone();
                }
            }
        }
        if let Some(key) = text(&row, "batch")
            && batch.is_none()
        {
            let group = batches.entry(key.into()).or_insert_with(
                || json!({"batch":key,"runs":0,"reason":s.reason,"fault":s.fault,"by":s.by}),
            );
            group["runs"] = json!(group["runs"].as_u64().unwrap_or_default() + 1);
        } else if batch.is_none() || text(&row, "batch") == batch {
            rows.push(row);
        }
    }
    if batch.is_some() && rows.is_empty() {
        return Err(bad("no such active batch"));
    }
    let pending: Vec<_> = index.pending.values().filter(|_| batch.is_none()).collect();
    let incomplete: Vec<_> = index
        .nameless()
        .filter(|_| batch.is_none())
        .map(|(id, r)| json!({"run_id":id,"task":r["task"],"ts":r["ts"],"why":NO_AGENT}))
        .collect();
    let refused = strikes.book.refused.iter().filter(|_| batch.is_none());
    let refused: Vec<_> = refused.map(|r| r.json()).collect();
    let disputes = strikes.book.disputes.values().filter(|_| batch.is_none());
    let disputes: Vec<_> = disputes.collect();
    Ok(
        json!({"struck":rows,"batches":batches.into_values().collect::<Vec<_>>(),"pending":pending,
        "incomplete":incomplete,"refused_decisions":refused,"disputes":disputes}),
    )
}

fn stamp() -> String {
    format!(
        "{:x}-{:x}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    )
}

/// Who makes the decisions of one command.
enum Decider {
    /// The identity whose key signs them.
    One(usize),
    /// A person without a key yet: it is made when they decide.
    New,
    /// Somebody who may only flag, and why.
    Nobody(String),
}

/// What a command asks for, checked before anything is read.
struct Request<'a> {
    action: &'a str,
    args: Value,
    ids: BTreeSet<String>,
    /// The runs are given by conditions, not by their IDs.
    selecting: bool,
    dry: bool,
    /// Written also about a run that counts already.
    confirm: bool,
    settles: bool,
    who: &'a Caller,
    /// The owner of the machine asks, under no other name.
    owner: bool,
    by: String,
}

impl<'a> Request<'a> {
    fn check(action: &'a str, mut args: Value, dry: bool, who: &'a Caller) -> io::Result<Self> {
        let confirm = action == VALIDATE;
        let action = if confirm { UNDO } else { action };
        let selecting = FILTERS.iter().any(|k| args.get(*k).is_some());
        let ids = args.get("run_ids").cloned().unwrap_or(json!([]));
        let ids: BTreeSet<String> =
            serde_json::from_value(ids).map_err(|_| wrong_words("run_ids is a list of texts"))?;
        if !picks(action, selecting, ids.len()) {
            return Err(wrong_words(
                "give run IDs, or conditions that pick the runs",
            ));
        }
        for (k, v) in args.as_object_mut().into_iter().flatten() {
            match k.as_str() {
                "run_ids" => continue,
                "include_landed" | "settles" if v.is_boolean() => continue,
                "by" => {}
                "reason" | "fault" | "fix" | "evidence" if matches!(action, "flag" | STRIKE) => {}
                "reason" if confirm => {}
                k if FILTERS.contains(&k) => {}
                _ => return Err(wrong_words(format!("{action} takes no {k}"))),
            }
            let text = v
                .as_str()
                .ok_or_else(|| wrong_words(format!("{k} is a text")))?;
            *v = checked(text)?.into();
            if matches!(k.as_str(), "since" | "until") && v.as_str().and_then(parse_time).is_none()
            {
                return Err(wrong_words("expected an ISO date or timestamp"));
            }
        }
        if text(&args, "fault").is_some_and(|fault| !FAULTS.contains(&fault)) {
            return Err(wrong_words("--fault is setup, provider or record"));
        }
        if matches!(action, STRIKE | "flag") && text(&args, "reason").is_none() {
            return Err(wrong_words("feedback needs --reason TEXT"));
        }
        let me = crate::discover::dispatch::me();
        let by = text(&args, "by")
            .or(who.agent.as_deref())
            .or(who.worker.then_some("a worker"))
            .unwrap_or(if me.is_empty() { "owner" } else { &me });
        Ok(Self {
            action,
            ids,
            selecting,
            dry,
            confirm,
            settles: args["settles"] == true,
            who,
            owner: text(&args, "by").is_none() && !who.worker,
            by: by.to_owned(),
            args,
        })
    }

    /// Whether it decides on a flag.
    fn reviews(&self) -> bool {
        matches!(self.action, "accept" | "refuse")
    }

    /// The runs it is about, and the flag that it decides on.
    fn select<'i>(
        &self,
        index: &'i Index,
        known: &BTreeSet<String>,
    ) -> io::Result<(BTreeSet<String>, Option<&'i Value>)> {
        let mut ids = BTreeSet::new();
        let mut flag = None;
        if self.reviews() {
            let id = self.ids.first().and_then(|id| index.pending.get(id));
            let found = id.ok_or_else(|| bad("no such pending flag"))?;
            ids.insert(
                text(found, "run_id")
                    .ok_or_else(|| bad("the flag names no run"))?
                    .into(),
            );
            flag = Some(found);
        } else if self.selecting {
            let runs = index.runs.iter().filter(|(_, r)| matches(r, &self.args));
            ids.extend(runs.map(|(id, _)| id.clone()));
        } else {
            for id in &self.ids {
                // An undo also takes the name of a batch.
                let of = |e: &Value| e["batch"] == id.as_str() && e["event"] == STRIKE;
                let batch = index.decisions.iter().filter(|(_, e)| of(e));
                let old = ids.len();
                if self.action == UNDO && !known.contains(id) {
                    ids.extend(batch.map(|(run, _)| run.clone()));
                    if ids.len() == old {
                        return Err(bad("no such run or active batch"));
                    }
                } else {
                    ids.insert(id.clone());
                }
            }
        }
        match ids.iter().find(|id| !known.contains(*id)) {
            Some(id) => Err(unknown(id)),
            None => Ok((ids, flag)),
        }
    }

    fn decider(&self, book: &Book, keys: &dyn Keys) -> Decider {
        let kind = match self.action {
            "flag" => return Decider::Nobody(String::new()),
            _ if self.owner => (Kind::Person, None),
            _ => (Kind::Orchestrator, Some(self.by.as_str())),
        };
        match identity::mine(book, keys, kind.0, kind.1) {
            Some(at) => Decider::One(at),
            None if self.owner && book.persons().next().is_none() => Decider::New,
            None if self.owner => Decider::Nobody(identity::no_person(book)),
            None => Decider::Nobody(format!(
                "{} is no orchestrator whose key this account has",
                self.by
            )),
        }
    }
}

fn unknown(id: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("no run or benchmark attempt {id}: nothing was written"),
    )
}

/// A request with what it is decided from.
struct Case<'a> {
    ask: &'a Request<'a>,
    strikes: &'a Strikes,
    /// Attempts that are void by what their CLI said.
    void: &'a BTreeMap<String, Strike>,
    ids: &'a BTreeSet<String>,
    /// The flag that is decided on.
    flag: Option<&'a Value>,
    decider: Decider,
    /// One word for all that this command writes.
    token: String,
    /// The name of the batch, for several runs.
    batch: Option<String>,
}

/// What becomes of the runs.
#[derive(Default)]
struct Outcome {
    writes: Vec<Value>,
    done: BTreeSet<String>,
    already: Vec<String>,
    skipped: Vec<String>,
    refused: Vec<String>,
    pending: Vec<Value>,
    why_not: BTreeMap<String, String>,
    /// Other runs that ended in the same way.
    similar: BTreeSet<String>,
}

impl Case<'_> {
    /// Where the reason and the fault stand.
    fn fields(&self) -> &Value {
        self.flag.unwrap_or(&self.ask.args)
    }

    fn fault(&self) -> &str {
        text(self.fields(), "fault").unwrap_or("record")
    }

    fn may(&self, id: &str) -> Result<(), String> {
        let (who, book) = (self.ask.who, &self.strikes.book);
        let names = who.agent.iter().chain(&who.model).map(String::as_str);
        match &self.decider {
            Decider::Nobody(why) => Err(why.clone()),
            // A worker does not judge under another name either.
            _ if !self.ask.owner && book.worked(id, &names.collect::<Vec<_>>()) => {
                Err("the worker does not judge its own run".into())
            }
            Decider::New if self.ask.settles => Err("there is no open dispute about it".into()),
            Decider::New => Ok(()),
            Decider::One(at) => book.may(id, *at, self.ask.settles).map(drop),
        }
    }

    /// Decide on the run `id`, the `n`th: what is written about it, or why
    /// nothing is.
    fn decide(&self, n: usize, id: &str, out: &mut Outcome) -> io::Result<()> {
        let (ask, index) = (self.ask, &self.strikes.feedback);
        let (undo, reviews) = (ask.action == UNDO, ask.reviews());
        let run = index.runs.get(id).unwrap_or(&Value::Null);
        let was = self.strikes.get(id).or_else(|| self.void.get(id));
        if !reviews && !undo && run["landed"] == true && ask.args["include_landed"] != true {
            out.skipped.push(id.into());
            return Ok(());
        }
        let right = self.may(id);
        let wait = right.is_err();
        if let Err(why) = right {
            if reviews || ask.settles {
                // One run was asked about: that is the answer.
                return Err(bad(format!("not decided: {why}")));
            }
            if !why.is_empty() {
                out.why_not.insert(id.into(), why);
            }
            // Only a new flag can wait for somebody else.
            if undo {
                out.skipped.push(id.into());
                return Ok(());
            }
        }
        let same = match undo {
            true => was.is_none(),
            false => was.is_some_and(|s| s.from == STRIKE),
        };
        if same && !(wait || reviews || ask.confirm || ask.settles) {
            out.already.push(id.into());
            return Ok(());
        }
        let mut e = self.event(id, was)?;
        if wait {
            e["event"] = "flag".into();
            e["status"] = "pending".into();
            e["flag_id"] = format!("flag-{}-{n}", self.token).into();
            out.pending.push(e.clone());
        } else if ask.action == "refuse" {
            e["event"] = "flag".into();
            e["status"] = "refused".into();
            out.refused.push(id.into());
        } else {
            out.done.insert(id.into());
            if let Some(batch) = self.batch.as_ref().filter(|_| !undo) {
                e["batch"] = batch.as_str().into();
            }
            if e["flag_id"].is_string()
                && let Some(sig) = signature(run)
            {
                let left = |id: &str| self.strikes.get(id).is_some_and(|s| s.from == STRIKE);
                let others = index.runs.iter().filter(|(other, r)| {
                    !self.ids.contains(*other)
                        && !left(other)
                        && signature(r).as_ref() == Some(&sig)
                });
                out.similar.extend(others.map(|(other, _)| other.clone()));
            }
        }
        out.writes.push(e);
        Ok(())
    }

    /// The decision as a record, later than the one before it.
    fn event(&self, id: &str, was: Option<&Strike>) -> io::Result<Value> {
        let ask = self.ask;
        let now = crate::clock::now().timestamp_millis();
        let decided = self.strikes.feedback.decisions.get(id);
        let left = was.and_then(|s| parse_time(s.ts.as_deref()?));
        let prior = decided
            .map_or(i64::MIN, time)
            .max(left.map_or(i64::MIN, |t| t.timestamp_millis()));
        let ts = chrono::DateTime::from_timestamp_millis(now.max(prior.saturating_add(1)))
            .ok_or_else(|| bad("invalid record time"))?;
        let ts = crate::clock::millis(ts);
        let mut e = json!({"run_id":id,"by":ask.by,"owner":ask.owner,"event":STRIKE,"ts":ts});
        if ask.settles {
            e["settles"] = true.into();
        }
        let undo = ask.action == UNDO;
        let keys: &[&str] = match undo {
            true => &["reason"],
            false => &["reason", "evidence", "fix", "flag_id"],
        };
        for k in keys {
            if !self.fields()[k].is_null() {
                e[k] = self.fields()[k].clone();
            }
        }
        if undo {
            e["event"] = UNDO.into();
        } else {
            e["fault"] = self.fault().into();
        }
        if let Some(flag) = self.flag {
            e["proposed_by"] = flag["by"].clone();
        }
        Ok(e)
    }

    /// The figures of the ledger before and after.
    fn preview(&self, root: &Path, rows: &[Value], out: &Outcome) -> io::Result<Value> {
        let book = &self.strikes.book;
        let mut doc = figures(self.strikes, &out.done, self.ask.action == UNDO);
        if out.done.is_empty() {
            return Ok(doc);
        }
        let (name, role) = match &self.decider {
            Decider::One(at) => (&book.all[*at].name, book.all[*at].role()),
            _ => (&self.ask.by, "administrator"),
        };
        let by = identity::By {
            name: name.clone(),
            role: role.into(),
        };
        let new = out.writes.iter().filter(|e| e["status"] != "pending");
        let new: Vec<_> = new.map(|e| (e.clone(), by.clone())).collect();
        let after = Strikes::of(rows, Marks::read(root, book.requires())?, &new);
        compare(root, self.strikes, &after, &mut doc);
        Ok(doc)
    }

    /// Write what was decided, and say what it was.
    fn write(
        &self,
        root: &Path,
        keys: &dyn Keys,
        guard: Option<std::fs::File>,
        mut out: Outcome,
        doc: &mut Value,
    ) -> io::Result<()> {
        let again = self.ask.confirm || self.ask.settles;
        let (late, made) = write(root, keys, &self.decider, out.writes, guard, again)?;
        if let Some(new) = made {
            doc["identity"] = new;
        }
        out.done.retain(|id| !late.contains(id));
        out.already.extend(late);
        doc["count"] = out.done.len().into();
        let none = out.done.is_empty();
        let priced = none || crate::ledger::cost::reprice(root, &out.done).is_ok();
        doc["costs_updated"] = priced.into();
        let (word, rest) = match self.ask.action {
            UNDO => ("restored", "not_struck"),
            _ => ("struck", "already"),
        };
        if let Some(batch) = self.batch.as_ref().filter(|_| !none && word == "struck") {
            doc["batch"] = batch.as_str().into();
        }
        doc[word] = json!(out.done);
        doc[rest] = json!(out.already);
        Ok(())
    }
}

fn apply(
    root: &Path,
    action: &str,
    args: Value,
    dry: bool,
    keys: &dyn Keys,
    who: &Caller,
) -> io::Result<Value> {
    let ask = Request::check(action, args, dry, who)?;
    // Serialize the complete read/decide/append/reprice operation across processes.
    let guard = match dry || action == "list" {
        true => None,
        false => Some(identity::deciding(root)?),
    };
    let (mut strikes, rows) = Strikes::now(root)?;
    let source: Vec<_> = rows.iter().cloned().map(identity::bare).collect();
    let (known, void) = known(root, &source, &mut strikes);
    if action == "list" {
        return list(&strikes, &void, ask.ids.first().map(String::as_str));
    }
    let (ids, flag) = ask.select(&strikes.feedback, &known)?;
    let token = stamp();
    let case = Case {
        decider: ask.decider(&strikes.book, keys),
        batch: (ask.selecting || ids.len() > 1).then(|| format!("batch-{token}")),
        ask: &ask,
        strikes: &strikes,
        void: &void,
        ids: &ids,
        flag,
        token,
    };
    let mut out = Outcome::default();
    for (n, id) in ids.iter().enumerate() {
        case.decide(n, id, &mut out)?;
    }
    let mut doc = json!({"dry_run":ask.dry,"count":out.done.len(),
        "sample":out.done.iter().take(20).collect::<Vec<_>>(),"pending":out.pending,
        "skipped":out.skipped,"refused":out.refused,"similar":out.similar,"why_not":out.why_not});
    if case.batch.is_some() || ask.dry {
        doc["figures"] = case.preview(root, &rows, &out)?;
    }
    if !out.similar.is_empty() {
        let reason = &case.fields()["reason"];
        doc["offer"] = json!({"run_ids":out.similar,"reason":reason,"fault":case.fault()});
    }
    if !ask.dry {
        case.write(root, keys, guard, out, &mut doc)?;
    }
    Ok(doc)
}

// Totals for the whole selection and for each affected slice of the ledger.
fn figures(strikes: &Strikes, ids: &BTreeSet<String>, undo: bool) -> Value {
    let mut totals = BTreeMap::<String, [Value; 2]>::new();
    for (id, r) in &strikes.feedback.runs {
        let before = !strikes.has(id);
        let after = if ids.contains(id) { undo } else { before };
        let groups = ["agent", "model", "effort", "task", "role"]
            .into_iter()
            .filter_map(|k| Some(format!("{k} {}", field(r, k)?)));
        for group in std::iter::once("all".into()).chain(groups) {
            let pair = totals
                .entry(group)
                .or_insert_with(|| [json!({"runs":0,"landed":0}), json!({"runs":0,"landed":0})]);
            for (sum, count) in pair.iter_mut().zip([before, after]) {
                if !count {
                    continue;
                }
                sum["runs"] = json!(sum["runs"].as_u64().unwrap_or_default() + 1);
                let passed = r["landed"] == true || r["pass"] == true;
                sum["landed"] =
                    json!(sum["landed"].as_u64().unwrap_or_default() + u64::from(passed));
                for (key, value) in [
                    ("usd", r["cost_usd"].as_f64().or_else(|| r["usd"].as_f64())),
                    ("seconds", r["duration_s"].as_f64()),
                    ("tokens_in", r["tokens"]["in"].as_f64()),
                    ("tokens_out", r["tokens"]["out"].as_f64()),
                    ("added", r["landed_added"].as_f64()),
                    ("removed", r["landed_removed"].as_f64()),
                ] {
                    if let Some(x) = value {
                        sum[key] = json!(sum[key].as_f64().unwrap_or_default() + x);
                    }
                }
            }
        }
    }
    Value::Object(
        totals
            .into_iter()
            .filter(|(_, p)| p[0] != p[1])
            .map(|(name, [before, after])| (name, json!({"before":before,"after":after})))
            .collect(),
    )
}

/// Write flags as they are and decisions with the signature of `decider`. A
/// person is asked before anything is written, and while nothing is locked.
/// Returns the runs that somebody else decided the same way in the meantime,
/// which get no second record unless `again`, and the identity of a person
/// whose key was made for this.
fn write(
    root: &Path,
    keys: &dyn Keys,
    decider: &Decider,
    writes: Vec<Value>,
    guard: Option<std::fs::File>,
    again: bool,
) -> io::Result<(BTreeSet<String>, Option<Value>)> {
    let (waits, decided): (Vec<_>, Vec<_>) = writes
        .into_iter()
        .filter_map(|e| match e {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .partition(|e| e.get("status").is_some_and(|s| s == "pending"));
    let mut signed = Vec::new();
    let mut machine = None;
    let mut made = None;
    // Taken again below: nobody waits for a person.
    drop(guard);
    if !decided.is_empty() {
        let unsigned = |why: String| {
            io::Error::other(format!(
                "nothing was written, as a decision counts only with a signature: {why}"
            ))
        };
        if let Decider::New = decider {
            made = identity::first_person(root, keys).map_err(unsigned)?;
        }
        let book = identity::Book::load(root, false)?;
        let who = match decider {
            Decider::One(at) => book.all.get(*at),
            _ => identity::mine(&book, keys, Kind::Person, None).map(|at| &book.all[at]),
        };
        let who = who.ok_or_else(|| unsigned("this account has no key for it".into()))?;
        machine = identity::working_machine(root, keys);
        let mut events = decided;
        // Each would have to follow one and the same record.
        if machine.is_none() && events.len() > 1 {
            return Err(unsigned(identity::one_at_a_time(&book, keys)));
        }
        for event in &mut events {
            event.insert("by".into(), who.name.as_str().into());
            identity::bind(root, event, machine.as_ref()).map_err(unsigned)?;
        }
        signed = identity::sign_all(keys, who, events).map_err(unsigned)?;
    }
    let _guard = identity::deciding(root)?;
    let mut late = BTreeSet::new();
    if !signed.is_empty() && !again {
        let now = Strikes::load(root)?;
        signed.retain(|e| {
            let id = e["run_id"].as_str().unwrap_or_default();
            let struck = now.get(id).is_some_and(|s| s.from == STRIKE);
            let same = e["event"] == STRIKE && struck || e["event"] == UNDO && !now.has(id);
            let same = same && now.book.decided(id);
            if same {
                late.insert(id.to_owned());
            }
            !same
        });
    }
    let words: Vec<_> = signed.iter().map(|e| e["nonce"].clone()).collect();
    for event in waits {
        crate::store::record::append(root, event)?;
    }
    for event in signed {
        crate::store::record::append_signed(root, event, machine.as_ref())?;
    }
    if !words.is_empty() {
        let book = identity::Book::load(root, false)?;
        for word in &words {
            let taken = book.taken(word.as_str().unwrap_or_default());
            taken.map_err(|why| io::Error::other(format!("kept, but it does not count: {why}")))?;
        }
    }
    Ok((late, made))
}

fn describe(doc: &Value) -> String {
    let mut lines = vec![];
    if doc["dry_run"] == true {
        lines.push(format!(
            "Preview: {} runs. Use --yes to write.",
            doc["count"]
        ));
        for id in doc["sample"].as_array().into_iter().flatten() {
            lines.push(id.as_str().unwrap_or_default().into());
        }
        for (name, d) in doc["figures"].as_object().into_iter().flatten() {
            lines.push(format!("{name}: {} -> {}", d["before"], d["after"]));
        }
    } else {
        if let Some(batch) = text(doc, "batch") {
            lines.push(format!("{batch}  {} runs", doc["count"]));
        }
        for b in doc["batches"].as_array().into_iter().flatten() {
            lines.push(format!(
                "{}  {} runs  {}: {} (by {})",
                b["batch"].as_str().unwrap_or_default(),
                b["runs"],
                b["fault"].as_str().unwrap_or_default(),
                b["reason"].as_str().unwrap_or_default(),
                b["by"].as_str().unwrap_or_default()
            ));
        }
        let result = said(doc);
        if result != "nothing is struck" {
            lines.push(result);
        }
    }
    if let Some(name) = text(&doc["identity"], "name") {
        let get = |key| text(&doc["identity"], key).unwrap_or_default();
        let kept = crate::sign::keys::kept(get("keeping"));
        let said = doc["identity"]["said"].as_array().into_iter().flatten();
        let said: String = said
            .filter_map(|line| Some(format!(" ({})", line.as_str()?)))
            .collect();
        lines.push(format!(
            "made the signing key of {name}, a {kept}: {}{said}. aeon identity recovery --file FILE makes a second one for the day it is lost",
            get("fingerprint")
        ));
    }
    for row in doc["pending"].as_array().into_iter().flatten() {
        let get = |k| text(row, k).unwrap_or_default();
        lines.push(format!(
            "{}  {}  to review: {} (by {})",
            get("flag_id"),
            get("run_id"),
            get("reason"),
            get("by")
        ));
    }
    for row in doc["incomplete"].as_array().into_iter().flatten() {
        let get = |k| text(row, k).unwrap_or("-");
        lines.push(format!("{}  {}  {}", get("run_id"), get("ts"), get("why")));
    }
    for d in doc["disputes"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(doc["disputes"].is_object().then_some(&doc["disputes"]))
    {
        let get = |k| text(d, k).unwrap_or_default();
        let by = if d["signed"] == true {
            ""
        } else {
            ", unsigned"
        };
        lines.push(format!(
            "{}  disputed: {} (by {}{by})",
            get("run_id"),
            get("reason"),
            get("by")
        ));
    }
    for r in doc["refused_decisions"].as_array().into_iter().flatten() {
        let get = |k| text(r, k).unwrap_or("?");
        lines.push(format!(
            "{}  {} by {} does not count: {}",
            get("run_id"),
            get("event"),
            get("by"),
            get("why")
        ));
    }
    for (id, why) in doc["why_not"].as_object().into_iter().flatten() {
        lines.push(format!(
            "{id}  not decided: {}",
            why.as_str().unwrap_or_default()
        ));
    }
    for k in ["refused", "skipped", "similar"] {
        let ids: Vec<_> = doc[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !ids.is_empty() {
            let label = if k == "similar" {
                "Same problem, offer as a batch: aeon strike"
            } else {
                k
            };
            if k == "similar" {
                lines.push(format!(
                    "{label} {} --reason TEXT --fault {}",
                    ids.join(" "),
                    text(&doc["offer"], "fault").unwrap_or("record")
                ));
            } else {
                lines.push(format!("{label} {}", ids.join(" ")));
            }
        }
    }
    if doc["costs_updated"] == false {
        lines.push("Run aeon ledger build to update costs".into());
    }
    if lines.is_empty() {
        return "nothing is struck".into();
    }
    lines
        .into_iter()
        .map(|l| l.replace(char::is_control, " "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Recompute the same measures the commands use. Both prices and derived
/// tables live only in an in-memory database, even on the confirmation pass.
fn compare(root: &Path, before: &Strikes, after: &Strikes, out: &mut Value) {
    use crate::{
        ledger::{cost, report},
        report::hourly,
    };
    let now = crate::clock::now();
    let records = hourly::read_records(root)
        .ok()
        .flatten()
        .unwrap_or_default();
    let mut db = crate::mcp::snapshot(root).ok().or_else(|| {
        let mut db = rusqlite::Connection::open_in_memory().ok()?;
        crate::ledger::db::import(&mut db, &crate::store::ledger_dir(root)).ok()?;
        Some(db)
    });
    let mut measure = |strikes: &Strikes| {
        let events = strikes.keep(records.clone());
        let mut rows = BTreeMap::new();
        for ((agent, model), work) in crate::profile::layer3(&events, None) {
            rows.insert(format!("profile {agent} {model}"), work);
        }
        for days in [1, 7] {
            rows.insert(
                format!("report {days}d"),
                hourly::window(&events, now - chrono::Duration::days(days), now),
            );
        }
        if let Ok(doc) =
            crate::bench::rating::read_with(root, now.timestamp(), None, None, false, strikes)
        {
            for row in doc["ratings"].as_array().into_iter().flatten() {
                let mut metrics = row.clone();
                let fields = metrics.as_object_mut().unwrap();
                let unit = fields.remove("unit").unwrap_or_default();
                fields.remove("suggestion");
                fields.remove("left_out");
                // Display at rating precision so elapsed seconds between a
                // preview and its confirmation do not change the comparison.
                for key in ["test", "work", "combined"] {
                    let part = &metrics[key];
                    let score = part["score"].as_f64().map(|n| format!("{n:.2}"));
                    metrics[key] =
                        json!({"tasks":part["tasks"],"unclear":part["unclear"],"score":score});
                }
                rows.insert(format!("rating {unit}"), metrics);
            }
        }
        if let Some(db) = &mut db
            && let Ok(tx) = db.transaction()
            && let Ok(costs) = cost::apply_in(&tx, root, strikes)
        {
            for row in costs.to_json()["tasks"].as_array().into_iter().flatten() {
                rows.insert(format!("cost {}", row["task"]), row.clone());
            }
            if let Ok(doc) = report::compute(&tx, cost::market(root).as_ref(), strikes) {
                for k in ["agents", "models", "tasks"] {
                    for row in doc[k].as_array().into_iter().flatten() {
                        rows.insert(
                            format!("ledger {k} {}", row[&k[..k.len() - 1]]),
                            row.clone(),
                        );
                    }
                }
            }
        }
        rows
    };
    let mut old = measure(before);
    let mut new = measure(after);
    let keys: BTreeSet<_> = old.keys().chain(new.keys()).cloned().collect();
    for k in keys {
        let a = old.remove(&k);
        let b = new.remove(&k);
        if a != b {
            out[k] = json!({"before":a,"after":b});
        }
    }
}
