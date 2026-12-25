// SPDX-License-Identifier: BSD-3-Clause
//! Where an agent's share of its plan is to be by a date: `aeon target`,
//! `aeon sign` and `aeon apply`. A target is a record of what somebody wants,
//! never a reading: the provider's own reset and share stay as they are read,
//! and Aeon presses nothing at a provider.
//!
//! The account that owns the state dir may set one. From anywhere else it
//! comes in a signed envelope ([`crate::envelope`]). A program inside a run
//! may do neither.

use crate::envelope::{self, Check, Checked, Envelope, Refused, object, only};
use crate::identity::{Book, deciding, hidden, signing};
use crate::ledger::Ledger;
use crate::names::agent_name;
use crate::sign::keys::Keys;
use crate::zone::{self, At};
use chrono::{DateTime, Duration, FixedOffset, SecondsFormat, Utc};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

type Time = DateTime<Utc>;
type Fields = Map<String, Value>;

/// The kind of its record, and of the message.
pub(crate) const EVENT: &str = "target";

/// The farthest a target may lie ahead.
const FARTHEST: Duration = Duration::days(60);
const LETTERS: usize = 200;
/// Two readings of one window can round its reset differently.
const ROUNDED: Duration = Duration::minutes(1);

/// So much is to be used by then.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Goal {
    ends: DateTime<FixedOffset>,
    used: f64,
}

/// A message: a goal for an agent, or none any more.
#[derive(Clone, Debug, PartialEq)]
struct Order {
    agent: String,
    goal: Option<Goal>,
    why: String,
}

fn form<T>(why: impl Into<String>) -> Checked<T> {
    Err(Refused(Check::Form, why.into()))
}

impl Order {
    fn read(map: &Fields) -> Checked<Self> {
        only(map, &["kind", "agent", "ends", "use", "clear", "why"])?;
        if map.get("kind").is_none_or(|k| k != EVENT) {
            return form("its kind is not known here: target is");
        }
        let text = |key: &str| match map.get(key).and_then(Value::as_str).map(str::trim) {
            Some("") | None => form(format!("it does not say {key}")),
            Some(text) if text.chars().any(hidden) => {
                form(format!("{key} has letters that do not show"))
            }
            Some(text) if text.chars().count() > LETTERS => {
                form(format!("{key} is longer than {LETTERS} characters"))
            }
            Some(text) => Ok(text.to_owned()),
        };
        let agent = text("agent")?;
        let why = text("why")?;
        let goal = match map.get("clear") {
            None => {
                let used = map.get("use").map_or(Some(100.), Value::as_f64);
                Some(Goal {
                    ends: DateTime::parse_from_rfc3339(&text("ends")?)
                        .or_else(|_| form("ends is no time with a zone"))?,
                    used: match used.filter(|n| (1. ..=100.).contains(n)) {
                        Some(used) => used,
                        None => return form("use is a percentage from 1 to 100"),
                    },
                })
            }
            Some(Value::Bool(true)) if !map.contains_key("ends") && !map.contains_key("use") => {
                None
            }
            Some(_) => return form("clear is true and stands without ends and use"),
        };
        Ok(Self { agent, goal, why })
    }

    fn timely(&self, now: Time) -> Checked<()> {
        let Some(goal) = &self.goal else {
            return Ok(());
        };
        let left = goal.ends.to_utc() - now;
        if left <= Duration::zero() {
            return Err(Refused(Check::Time, "its end has passed".into()));
        }
        if left > FARTHEST {
            let why = format!("its end is more than {} days ahead", FARTHEST.num_days());
            return Err(Refused(Check::Time, why));
        }
        Ok(())
    }

    /// The members that a message and a record share.
    fn fields(&self) -> Fields {
        let mut out = Fields::new();
        out.insert("agent".into(), self.agent.as_str().into());
        out.insert("why".into(), self.why.as_str().into());
        match &self.goal {
            Some(goal) => {
                let ends = goal.ends.to_rfc3339_opts(SecondsFormat::AutoSi, true);
                out.insert("ends".into(), ends.into());
                out.insert("use".into(), number(goal.used));
            }
            None => drop(out.insert("clear".into(), true.into())),
        }
        out
    }
}

/// 100 and not 100.0.
fn number(n: f64) -> Value {
    match n.fract() == 0. {
        true => json!(n as u64),
        false => json!(n),
    }
}

/// A record of the kind `target`.
#[derive(Clone, Debug)]
pub(crate) struct Said {
    order: Order,
    by: String,
    /// When it was said, and when it was recorded.
    made: Time,
    ts: Time,
}

impl Said {
    /// From a record; None for one that is none.
    pub fn read(row: &Fields) -> Option<Self> {
        let mut message = Fields::new();
        message.insert("kind".into(), EVENT.into());
        for key in ["agent", "ends", "use", "clear", "why"] {
            message.extend(row.get(key).map(|v| (key.to_owned(), v.clone())));
        }
        let mut order = Order::read(&message).ok()?;
        order.agent = agent_name(&order.agent);
        let time = |of: &Value| of.as_str()?.parse::<Time>().ok();
        let ts = time(row.get("ts")?)?;
        let envelope = row.get("envelope").filter(|e| e.is_object());
        // The machine's signature stands for the account.
        let signed = envelope.is_some()
            || row
                .get("lmsig")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.starts_with("none"));
        let by = row.get("by").and_then(Value::as_str);
        Some(Self {
            order,
            by: by.filter(|_| signed).unwrap_or("unsigned").to_owned(),
            // Nobody makes one that is newer than what comes after it.
            made: envelope
                .and_then(|e| time(&e["made"]))
                .map_or(ts, |t| t.min(ts)),
            ts,
        })
    }
}

/// A target that holds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Standing {
    pub ends: Time,
    /// The earlier of that and the provider's reset.
    pub ends_effective: Time,
    /// The percent to have used by then.
    pub used: f64,
    pub by: String,
    pub why: String,
}

impl Standing {
    pub fn json(&self) -> Value {
        json!({"ends": crate::clock::seconds(self.ends), "ends_effective": crate::clock::seconds(self.ends_effective),
            "use": number(self.used), "by": self.by, "why": self.why})
    }

    /// `100% until Thu 23:00 PST, set by NAME: WHY`.
    pub fn say(&self, now: Time) -> String {
        self.line(&zone::short(self.ends, now, &zone::here))
    }

    fn line(&self, until: &str) -> String {
        let used = crate::agents::usage::percent(self.used);
        format!("{used}% until {until}, set by {}: {}", self.by, self.why)
    }
}

impl Serialize for Standing {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        self.json().serialize(to)
    }
}

/// The targets that hold at `now`, by agent: the one that was said last,
/// until its time has passed or its provider's window began anew.
pub(crate) fn holding(ledger: &Ledger, now: Time) -> BTreeMap<String, Standing> {
    let mut last = BTreeMap::<&str, &Said>::new();
    for said in ledger.targets.iter().filter(|s| s.ts <= now) {
        let known = last.entry(&said.order.agent).or_insert(said);
        if said.made >= known.made {
            *known = said;
        }
    }
    if last.is_empty() {
        return BTreeMap::new();
    }
    let newest = crate::ledger::newest::newest(ledger, now);
    let hold = |(agent, said): (&str, &Said)| {
        let goal = said.order.goal?;
        let ends = goal.ends.to_utc();
        let week = newest.get(&(agent.to_owned(), "weekly".to_owned()));
        let reset = week.and_then(|w| w.good.as_ref()?.reset);
        // After a reset that nobody read yet, the next week runs already.
        let began = reset.map(|t| if t > now { t - Duration::weeks(1) } else { t });
        if ends <= now || began.is_some_and(|t| t > said.made + ROUNDED) {
            return None;
        }
        let standing = Standing {
            ends,
            ends_effective: reset.filter(|t| *t > now).map_or(ends, |t| t.min(ends)),
            used: goal.used,
            by: said.by.clone(),
            why: said.order.why.clone(),
        };
        Some((agent.to_owned(), standing))
    };
    last.into_iter().filter_map(hold).collect()
}

/// The agent or provider that `name` means, among those Aeon knows.
fn known(name: &str, home: &Path, ledger: &Ledger) -> Checked<String> {
    let mut names: BTreeSet<String> = crate::agents::registry::builtins().into_keys().collect();
    if let Ok(book) = crate::agents::registry::Book::open(home) {
        names.extend(book.agents.into_keys());
    }
    names.extend(ledger.probes.keys().map(|p| p.agent.clone()));
    names.extend(ledger.balances.keys().cloned());
    names.insert("OpenRouter".into());
    let names: BTreeSet<_> = names.iter().map(|n| agent_name(n)).collect();
    // The screen says `Claude (Anthropic)`.
    let plain = name.split(" (").next().unwrap_or(name);
    let of = |name: &str| {
        let name = agent_name(name);
        names.iter().find(|n| n.eq_ignore_ascii_case(&name))
    };
    let company = || {
        let mut all = crate::discover::CLIS.iter();
        let one = all.find(|c| c.provider.eq_ignore_ascii_case(plain) && c.provider != "any")?;
        of(one.agent)
    };
    match of(name).or_else(|| of(plain)).or_else(company) {
        Some(name) => Ok(name.clone()),
        None => {
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            form(format!(
                "no agent or provider {name:?} is known; there are {}",
                names.join(", ")
            ))
        }
    }
}

/// Where a command runs, and what it may ask.
struct Here<'a> {
    root: &'a Path,
    /// The folder of the agent registry.
    home: &'a Path,
    keys: &'a dyn Keys,
    now: Time,
    at: At<'a>,
    /// Whether this program was started by a run.
    inside: &'a dyn Fn() -> bool,
    /// Whether this account is the one that Aeon belongs to.
    owner: &'a dyn Fn() -> bool,
    /// What stands in a file, or on standard input for `-`.
    read: &'a dyn Fn(&str) -> Result<String, String>,
}

/// Why a command was not carried out, with its exit code.
#[derive(Debug, PartialEq)]
struct Fail {
    code: i32,
    check: Option<Check>,
    why: String,
}

const RIGHT: i32 = 4;

impl Fail {
    fn right(why: &str) -> Self {
        Self {
            code: RIGHT,
            check: None,
            why: why.into(),
        }
    }

    fn say(&self) -> String {
        match (self.check, self.code) {
            (Some(check), _) => format!("refused, {}: {}", check.name(), self.why),
            (None, RIGHT) => format!("refused: {}", self.why),
            _ => self.why.clone(),
        }
    }
}

impl From<Refused> for Fail {
    fn from(Refused(check, why): Refused) -> Self {
        Self {
            code: check as i32,
            check: Some(check),
            why,
        }
    }
}

impl From<String> for Fail {
    fn from(why: String) -> Self {
        Self {
            code: 1,
            check: None,
            why,
        }
    }
}

/// The words of a command: its flags and what is left.
#[derive(Default)]
struct Args {
    words: Vec<String>,
    values: BTreeMap<&'static str, String>,
    switches: BTreeSet<&'static str>,
}

impl Args {
    fn parse(verb: &str, args: Vec<OsString>) -> Option<Self> {
        let (values, switches): (&[&'static str], &[&'static str]) = match verb {
            "target" => (&["--by", "--why", "--root"], &["--clear", "--json"]),
            "sign" => (&["--as", "--for", "--ledger", "--root"], &[]),
            "apply" => (&["--root"], &["--dry-run", "--json"]),
            _ => return None,
        };
        let mut out = Self::default();
        let mut args = args.into_iter().map(|a| a.into_string().ok());
        while let Some(arg) = args.next() {
            let arg = arg?;
            if let Some(flag) = values.iter().find(|f| **f == arg) {
                if out.values.insert(flag, args.next()??).is_some() {
                    return None;
                }
            } else if let Some(flag) = switches.iter().find(|f| **f == arg) {
                out.switches.insert(flag);
            } else if arg.starts_with("--") {
                return None;
            } else {
                out.words.push(arg);
            }
        }
        Some(out)
    }

    fn on(&self, flag: &str) -> bool {
        self.switches.contains(flag)
    }

    fn get(&self, flag: &str) -> Option<&str> {
        self.values.get(flag).map(String::as_str)
    }
}

/// What a command prints, what it says beside that, and its exit code.
pub type Told = (String, Option<String>, i32);

/// `aeon target`, `aeon sign` or `aeon apply`. None: the command line is
/// wrong.
pub fn execute(verb: &str, args: Vec<OsString>) -> Option<Told> {
    let args = Args::parse(verb, args)?;
    let root = args.get("--root").map(PathBuf::from);
    let root = root.unwrap_or_else(crate::store::default_root);
    let read = |file: &str| {
        let mut text = String::new();
        let most = envelope::MOST as u64 + 1;
        let done = match file {
            "-" => std::io::stdin().take(most).read_to_string(&mut text),
            _ => std::fs::File::open(file).and_then(|f| f.take(most).read_to_string(&mut text)),
        };
        done.map_err(|e| format!("{file}: {e}"))?;
        Ok(text)
    };
    let here = Here {
        root: &root,
        home: &crate::agents::registry::home(),
        keys: &*crate::sign::system(&root),
        now: crate::clock::now(),
        at: &zone::here,
        inside: &|| crate::run::control::inside(&root),
        owner: &|| crate::sign::owned(&root).unwrap_or(false),
        read: &read,
    };
    here.run(verb, &args)
}

impl Here<'_> {
    fn run(&self, verb: &str, args: &Args) -> Option<Told> {
        let done = match verb {
            "target" => self.target(args)?,
            "sign" => self.sign(args)?,
            _ => self.apply(args)?,
        };
        Some(match done {
            Ok(said) => (said, None, 0),
            Err(fail) => {
                let doc = args.on("--json").then(|| {
                    let check = fail.check.map(Check::name);
                    crate::canonical::text(&json!({"refused": fail.why, "check": check}))
                });
                (doc.unwrap_or_default(), Some(fail.say()), fail.code)
            }
        })
    }

    fn ledger(&self) -> Ledger {
        crate::history::storage::read_ledger_lossy(self.root)
    }

    fn target(&self, args: &Args) -> Option<Result<String, Fail>> {
        let (agent, percent) = match &args.words[..] {
            [] if args.get("--by").or(args.get("--why")).is_none() && !args.on("--clear") => {
                return Some(Ok(self.list(args.on("--json"))));
            }
            [agent] => (agent, None),
            [agent, percent] => {
                let percent = percent.strip_suffix('%').unwrap_or(percent);
                (agent, Some(percent.parse::<f64>().ok()?))
            }
            _ => return None,
        };
        let mut message = json!({"kind": EVENT, "agent": agent, "why": args.get("--why")?});
        match (args.get("--by"), args.on("--clear")) {
            (Some(by), false) => {
                message["ends"] = match zone::parse(by, self.now, self.at) {
                    Ok(t) => t.to_rfc3339_opts(SecondsFormat::AutoSi, true).into(),
                    Err(why) => return Some(Err(Refused(Check::Form, why).into())),
                };
                message["use"] = percent.map_or(json!(100), number);
            }
            (None, true) if percent.is_none() => message["clear"] = true.into(),
            _ => return None,
        }
        let Value::Object(message) = message else {
            return None;
        };
        Some(self.carry(message, false, args.on("--json")))
    }

    fn list(&self, as_json: bool) -> String {
        let all = holding(&self.ledger(), self.now);
        if as_json {
            let all = all.iter().map(|(agent, t)| {
                let mut row = t.json();
                row["agent"] = agent.as_str().into();
                row
            });
            return crate::canonical::text(&Value::Array(all.collect()));
        }
        let lines: Vec<_> = all.iter().map(|(a, t)| self.line(a, Some(t))).collect();
        match lines.is_empty() {
            true => "No target holds: every agent counts to its provider's reset".into(),
            false => lines.join("\n"),
        }
    }

    fn line(&self, agent: &str, target: Option<&Standing>) -> String {
        match target {
            Some(t) => format!("{agent}: {}", t.line(&zone::full(t.ends, self.at))),
            None => format!("{agent}: no target, it counts to its provider's reset"),
        }
    }

    fn sign(&self, args: &Args) -> Option<Result<String, Fail>> {
        let file = one(&args.words)?;
        let lasts = match args.get("--for") {
            Some(text) => lasts(text)?,
            None => Duration::hours(1),
        };
        let sign = || {
            if (self.inside)() {
                return Err(Fail::right(INSIDE));
            }
            if lasts > envelope::LONGEST {
                return Err(Refused(Check::Time, "it may count for a week at most".into()).into());
            }
            let message = object(&(self.read)(file)?, envelope::MESSAGE)?;
            Order::read(&message)?.timely(self.now)?;
            let order = envelope::Order {
                who: args.get("--as"),
                ledger: args.get("--ledger"),
                lasts,
            };
            let made = envelope::seal(self.root, self.keys, message, &order, self.now)?;
            Ok(crate::canonical::text(&made))
        };
        Some(sign())
    }

    fn apply(&self, args: &Args) -> Option<Result<String, Fail>> {
        let file = one(&args.words)?;
        let (dry, as_json) = (args.on("--dry-run"), args.on("--json"));
        let apply = || self.carry(object(&(self.read)(file)?, envelope::MOST)?, dry, as_json);
        Some(apply())
    }

    /// Carry out a message, plain or in its envelope.
    fn carry(&self, map: Fields, dry: bool, as_json: bool) -> Result<String, Fail> {
        if (self.inside)() {
            return Err(Fail::right(INSIDE));
        }
        let envelope = match map.contains_key("message") {
            true => Some(Envelope::read(map.clone())?),
            false if crate::canonical::text(&json!(map)).len() > envelope::MESSAGE => {
                return Err(Refused(Check::Form, "it is longer than 4096 bytes".into()).into());
            }
            false => None,
        };
        let mut order = Order::read(envelope.as_ref().map_or(&map, |e| &e.message))?;
        let before = self.ledger();
        order.agent = known(&order.agent, self.home, &before)?;
        // Each look reads the records anew.
        let look = || match &envelope {
            Some(e) => Ok(Some(
                e.check(self.root, self.now, || order.timely(self.now))?,
            )),
            None if !(self.owner)() => Err(Fail::right(ELSEWHERE)),
            None => Ok(order.timely(self.now).map(|()| None)?),
        };
        let first = look()?;
        let was = holding(&before, self.now).remove(&order.agent);
        if dry {
            return Ok(self.told(&order, first.map(|(by, _)| by), was, None, as_json));
        }
        // One at a time: of two that bring the same envelope one is late.
        let held = deciding(self.root).map_err(|e| e.to_string())?;
        let (by, book) = match first {
            Some(_) => look()?.unzip(),
            None => (None, None),
        };
        let book = book.map_or_else(|| Book::load(self.root, false), Ok);
        let book = book.map_err(String::from)?;
        let machine = signing(&book, self.keys);
        let mut event = order.fields();
        event.insert("event".into(), EVENT.into());
        event.insert("ts".into(), crate::clock::seconds(self.now).into());
        let who = match (&by, &machine) {
            (Some(by), _) => by.clone(),
            (None, Some(machine)) => {
                let of = machine.fingerprint();
                let me = book.all.iter().find(|i| i.fingerprint == of);
                me.map_or("unsigned".into(), |i| i.name.clone())
            }
            (None, None) => "unsigned".into(),
        };
        event.insert("by".into(), who.into());
        let way = if envelope.is_some() {
            "signed"
        } else {
            "local"
        };
        event.insert("way".into(), way.into());
        if let Some(envelope) = envelope {
            event.insert("envelope".into(), envelope.into_json());
        }
        crate::store::record::append_signed(self.root, event, machine.as_ref())
            .map_err(|e| e.to_string())?;
        drop(held);
        let now = holding(&self.ledger(), self.now).remove(&order.agent);
        Ok(self.told(&order, by, was, Some(now), as_json))
    }

    /// What was done, or in a trial (`now` is None) would be.
    fn told(
        &self,
        order: &Order,
        by: Option<String>,
        was: Option<Standing>,
        now: Option<Option<Standing>>,
        as_json: bool,
    ) -> String {
        let dry = now.is_none();
        let asked = |t: &Standing| {
            let goal = order.goal.as_ref();
            goal.is_some_and(|g| g.ends == t.ends && g.used == t.used) && order.why == t.why
        };
        let holds = match &now {
            Some(now) => now.as_ref().map_or(order.goal.is_none(), asked),
            None => true,
        };
        if as_json {
            let json = |t: &Option<Standing>| t.as_ref().map(Standing::json);
            return crate::canonical::text(&json!({"agent": order.agent, "dry_run": dry,
                "message": order.fields(), "signed_by": by, "holds": holds,
                "target": now.as_ref().map(json), "was": json(&was)}));
        }
        let was = match was {
            Some(t) => format!(" (was {})", t.line(&zone::full(t.ends, self.at))),
            None => String::new(),
        };
        match now {
            None => {
                let what = match &order.goal {
                    Some(goal) => format!(
                        "{}% until {}",
                        crate::agents::usage::percent(goal.used),
                        zone::full(goal.ends.to_utc(), self.at)
                    ),
                    None => "no target".into(),
                };
                let by = by.map_or(String::new(), |by| format!(", signed by {by}"));
                format!(
                    "Would set {}: {what}{by}{was}. Nothing was changed",
                    order.agent
                )
            }
            Some(now) if holds => self.line(&order.agent, now.as_ref()) + &was,
            Some(now) => format!(
                "Recorded, but it does not hold: something newer was said, or the week began anew since.\n{}",
                self.line(&order.agent, now.as_ref())
            ),
        }
    }
}

const INSIDE: &str = "a run may not command: this runs inside a run of Aeon";
const ELSEWHERE: &str = "only the account that this Aeon belongs to commands without a signature: put the message in an envelope with aeon sign";

/// The one file that is named, else standard input.
fn one(words: &[String]) -> Option<&str> {
    match words {
        [] => Some("-"),
        [file] => Some(file),
        _ => None,
    }
}

/// `90m`, `12h` or `7d`.
fn lasts(text: &str) -> Option<Duration> {
    let days = |n: &str| {
        n.parse::<u64>()
            .ok()
            .map(|n| format!("{}h", n.saturating_mul(24)))
    };
    let text = match text.strip_suffix('d') {
        Some(n) => days(n)?,
        None => text.to_owned(),
    };
    let ms = crate::run::pause::duration(&text)?;
    Duration::try_milliseconds(ms.try_into().ok()?)
}

#[cfg(test)]
mod tests;
