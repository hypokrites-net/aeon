// SPDX-License-Identifier: BSD-3-Clause
//! The agent tools of this computer in the ledger: which one, under which
//! account of the system, signed in to which account at its provider, and
//! since when. A record of the kind [`EVENT`] is written when something about
//! a tool is other than it was, never because it was looked at. Runs, plan
//! readings and targets carry two of its members, [`OS`] and [`ACCOUNT`], or
//! in the event log [`LOG_OS`] and [`LOG_ACCOUNT`].
//!
//! No record says who somebody is. An account of the system is a mark
//! ([`marks`]); one at a provider is the nickname that its owner chose
//! ([`names`]) and, where the tool states an ID by itself, a mark of that
//! too. What a tool answers is read in [`ask`] and goes no further.

mod ask;
mod marks;
mod names;
#[cfg(test)]
mod tests;

use crate::WRONG_WORDS;
use crate::discover::{CLIS, Installed, Runner};
use crate::ledger::archive::Unread;
use crate::names::agent_name;
use crate::sign::Keys;
use names::Names;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The event kind of a tool.
pub(crate) const EVENT: &str = "tool";
/// The member with the mark of the system account.
pub(crate) const OS: &str = "os_account";
/// The member that says which account at a provider: its nickname, or its
/// mark while it has none.
pub(crate) const ACCOUNT: &str = "account";
/// The same two in the event log, where names are those of CloudEvents.
pub(crate) const LOG_OS: &str = "lmosaccount";
pub(crate) const LOG_ACCOUNT: &str = "lmaccount";

const MARK: &str = "account_mark";
/// No CLI has that name: the account that pays for agents on OpenRouter.
const ROUTER: &str = "openrouter";
/// How long a tool may take to say whether it is signed in.
const LIMIT: Duration = Duration::from_secs(5);

/// The records that carry the two marks: runs, readings and targets.
const MARKED: &[&str] = &[
    "start",
    "end",
    "task-start",
    "task-end",
    "probe",
    "balance",
    crate::ledger::quota::EVENT,
    crate::ledger::quota::ERROR,
    crate::target::EVENT,
];

/// The mark of the system account that this program runs under, made by the
/// program `aeon` alone. None where it cannot be told.
pub(crate) fn me(root: &Path) -> Option<String> {
    marks::me(root, crate::host::watched())
}

/// The tool whose account the work of `agent` is counted to.
fn tool_of(agent: &str) -> Option<&'static str> {
    let agent = agent_name(agent);
    match agent.as_str() {
        "Gemini-CLI" => Some("gemini"),
        "Gemini-GPT" => Some("agy"),
        name if crate::agents::metered(name) => Some(ROUTER),
        name => Some(CLIS.iter().find(|c| agent_name(c.agent) == name)?.name),
    }
}

/// What the records call the account that `agent` uses under `me`.
fn account_of(root: &Path, me: &str, agent: &str) -> Option<String> {
    let tool = tool_of(agent)?;
    let rows = crate::discover::load(root);
    let row = rows.into_iter().find(|r| r.cli == tool);
    if row.as_ref().is_some_and(|r| r.signed_in == Some(false)) {
        return None;
    }
    let mark = row.and_then(|r| r.account_mark);
    let names = Names::load(root);
    let name = names.of(tool, me, mark.as_deref()).map(str::to_owned);
    name.or(mark)
}

/// Whether `value` may stand in the member `key` of a record: a mark or a
/// nickname, never something that names somebody.
pub(crate) fn allowed(key: &str, value: &Value) -> bool {
    let Some(text) = value.as_str() else {
        return false;
    };
    match key {
        OS | LOG_OS => marks::is(marks::Of::System, text),
        _ => is_mark(text) || names::check(text).is_ok(),
    }
}

/// Whether `text` is the mark of an account at a provider.
pub(crate) fn is_mark(text: &str) -> bool {
    marks::is(marks::Of::Provider, text)
}

/// Say in a run's record, a reading or a target under which accounts it was
/// made. One that says so itself, or that is signed, is not changed.
pub(crate) fn stamp(root: &Path, event: &mut Map<String, Value>) {
    let text = |key: &str| event.get(key).and_then(Value::as_str);
    let (os, account, marked) = match event.contains_key("specversion") {
        true => {
            let kind = text("type").unwrap_or_default();
            let run = [
                crate::protocol::a2a::STATUS_TYPE,
                crate::protocol::a2a::ARTIFACT_TYPE,
            ];
            (LOG_OS, LOG_ACCOUNT, run.contains(&kind))
        }
        false => (
            OS,
            ACCOUNT,
            text("event").is_some_and(|k| MARKED.contains(&k)),
        ),
    };
    if !marked || ["sig", os, account].iter().any(|k| event.contains_key(*k)) {
        return;
    }
    let Some(me) = me(root) else { return };
    let agent = text("agent").or_else(|| text("lmagent"));
    let named = agent.and_then(|agent| account_of(root, &me, agent));
    event.insert(os.into(), me.into());
    event.extend(named.map(|name| (account.to_owned(), name.into())));
}

/// Ask the tools that were found whether they are signed in, and to which
/// account: of that only a mark is kept.
pub(crate) fn ask(root: &Path, found: &mut [Installed], runner: &mut dyn Runner) {
    for row in found {
        let program = PathBuf::from(&row.path);
        let said = ask::ask(&row.cli, row.version.as_deref(), |args| {
            runner.all(&program, args, LIMIT)
        });
        row.signed_in = said.signed_in.or(row.signed_in);
        let id = said.id.as_deref();
        row.account_mark = id.and_then(|id| marks::provider(root, &row.provider, id));
    }
}

/// What a record says about the tool in `row` now.
fn state(row: &Installed, me: &str, names: &Names) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        out.extend(value.map(|v| (key.to_owned(), v)));
    };
    put("tool", Some(json!(row.cli)));
    put("provider", Some(json!(row.provider)));
    put(OS, Some(json!(me)));
    if !Path::new(&row.path).is_file() {
        put("gone", Some(json!(true)));
        return out;
    }
    put("version", row.version.as_ref().map(|v| json!(v)));
    let yes = |yes| if yes { "yes" } else { "no" };
    put("signed_in", row.signed_in.map(|y| json!(yes(y))));
    if row.signed_in != Some(false) {
        let mark = row.account_mark.as_deref();
        put(MARK, mark.map(|m| json!(m)));
        put(ACCOUNT, names.of(&row.cli, me, mark).map(|n| json!(n)));
    }
    out
}

/// What is other than it was. Nothing is news of a tool that is gone and that
/// no record ever spoke of.
fn changes(was: Option<&Map<String, Value>>, now: &Map<String, Value>) -> Vec<&'static str> {
    let gone = |of: &Map<String, Value>| of.contains_key("gone");
    match was {
        None if gone(now) => return Vec::new(),
        None => return vec!["first seen"],
        Some(was) if gone(was) && !gone(now) => return vec!["back"],
        Some(was) if gone(now) => return if gone(was) { vec![] } else { vec!["gone"] },
        Some(_) => {}
    }
    let differs = |key: &str| was.and_then(|was| was.get(key)) != now.get(key);
    let words = [
        ("version", "version"),
        ("signed_in", "sign-in"),
        (MARK, "account"),
        (ACCOUNT, "nickname"),
    ];
    let words = words.into_iter().filter(|(key, _)| differs(key));
    words.map(|(_, word)| word).collect()
}

/// Write a record for each tool of the account `me` that is other than the
/// ledger says. `rows` note what was written last, so that the ledger is read
/// only when something seems new.
pub(crate) fn record(
    root: &Path,
    keys: &dyn Keys,
    me: &str,
    rows: &mut [Installed],
    at: &str,
) -> Result<(), String> {
    for row in rows.iter() {
        if let Some(mark) = &row.account_mark {
            names::bind(root, &row.cli, me, mark)?;
        }
    }
    // Names that cannot be read are not names that were taken away.
    let names = names::load(root)?;
    let mut told = None;
    for row in rows.iter_mut() {
        let known = CLIS
            .iter()
            .any(|c| (c.name, c.provider) == (&row.cli, &row.provider));
        if !known || row.os_account.as_deref() != Some(me) {
            continue;
        }
        let now = state(row, me, &names);
        if row.recorded.as_ref() == Some(&now) {
            continue;
        }
        if told.is_none() {
            told = Some(last(&records(root)?));
        }
        let was = told
            .as_ref()
            .and_then(|all| all.get(&(me.into(), row.cli.clone())));
        let changes = changes(was, &now);
        if !changes.is_empty() {
            let mut event = now.clone();
            event.insert("event".into(), EVENT.into());
            event.insert("ts".into(), at.into());
            event.insert("change".into(), json!(changes));
            let book = crate::identity::Book::load(root, false)?;
            let machine = crate::identity::signing(&book, keys);
            crate::store::record::append_signed(root, event, machine.as_ref())
                .map_err(|e| e.to_string())?;
        }
        row.recorded = Some(now);
    }
    Ok(())
}

/// The records about tools, in the order of the chain, whatever the clocks
/// said, with only what such a record may say: a line that somebody else wrote
/// into the file is shown to nobody.
fn records(root: &Path) -> Result<Vec<Map<String, Value>>, Unread> {
    let files = crate::ledger::archive::records(&crate::store::ledger_dir(root))?;
    let lines = files.iter().flat_map(|(_, text)| text.lines());
    let kind = format!("\"event\":\"{EVENT}\"");
    let lines = lines.filter(|l| l.contains(&kind));
    let mut all: Vec<_> = lines
        .filter_map(|l| {
            let line: Map<String, Value> = serde_json::from_str(l).ok()?;
            Some((line.get("lmseq").and_then(Value::as_u64), clean(line)?))
        })
        .collect();
    all.sort_by_key(|(number, _)| *number);
    Ok(all.into_iter().map(|(_, record)| record).collect())
}

fn clean(record: Map<String, Value>) -> Option<Map<String, Value>> {
    let word = |v: &str| {
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        (1..=32).contains(&v.len()) && v.bytes().all(plain)
    };
    let good = |key: &str, value: &Value| match (key, value.as_str()) {
        ("event", Some(v)) => v == EVENT,
        ("tool" | "provider", Some(v)) => word(v),
        ("version", Some(v)) => crate::discover::parse_version(v).as_deref() == Some(v),
        ("signed_in", Some(v)) => matches!(v, "yes" | "no"),
        ("ts", Some(v)) => v.parse::<crate::clock::Time>().is_ok(),
        (MARK, Some(v)) => is_mark(v),
        (OS | ACCOUNT, _) => allowed(key, value),
        ("gone", None) => value == true,
        _ => false,
    };
    let mut record: Map<_, _> = record.into_iter().filter(|(k, v)| good(k, v)).collect();
    record.remove("event")?;
    let needed = ["tool", OS, "ts"].iter().all(|k| record.contains_key(*k));
    needed.then_some(record)
}

/// What the accounts in the records are called now. A nickname that somebody
/// changed since is still found by the mark that a record of the tool gives
/// with it.
pub(crate) struct Called {
    names: Names,
    /// The marks, by tool and nickname.
    marks: BTreeMap<(String, String), String>,
}

impl Called {
    pub fn read(root: &Path, records: &[Value]) -> Self {
        let tools = records.iter().filter(|r| r["event"] == EVENT);
        let tools = tools.filter_map(|r| clean(r.as_object()?.clone()));
        let marks = tools.filter_map(|r| {
            let text = |key: &str| r.get(key)?.as_str().map(str::to_owned);
            Some(((text("tool")?, text(ACCOUNT)?), text(MARK)?))
        });
        Self {
            marks: marks.collect(),
            names: Names::load(root),
        }
    }

    /// The account of `agent`, by the first of `said` that says one.
    pub fn account<const N: usize>(&self, agent: &str, said: [&Value; N]) -> Option<String> {
        let said = said.into_iter().find(|v| allowed(ACCOUNT, v))?.as_str()?;
        let key = (tool_of(agent).unwrap_or_default().into(), said.to_owned());
        let mark = self.marks.get(&key).map_or(said, String::as_str);
        Some(self.names.marked(mark).unwrap_or(mark).into())
    }

    /// The account of the system, paired ones as one.
    pub fn system<const N: usize>(&self, said: [&Value; N]) -> Option<String> {
        let said = said.into_iter().find(|v| allowed(OS, v))?.as_str()?;
        Some(self.names.one(said).into())
    }
}

/// By system account and tool.
type Tools<T> = BTreeMap<(String, String), T>;

fn key(record: &Map<String, Value>) -> (String, String) {
    let text = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
    (text(OS), text("tool"))
}

/// What the newest record says about each, without its time.
fn last(records: &[Map<String, Value>]) -> Tools<Map<String, Value>> {
    let mut out = Tools::new();
    for record in records {
        let mut state = record.clone();
        state.remove("ts");
        out.insert(key(record), state);
    }
    out
}

/// A tool that is there now.
#[derive(Clone, Debug, PartialEq)]
struct Tool {
    state: Map<String, Value>,
    first_seen: String,
    /// Since when it is signed in to this account, or is not.
    since: String,
    gone: bool,
}

/// The tools that are there, from the records.
fn there(records: &[Map<String, Value>]) -> Tools<Tool> {
    let mut out = Tools::<Tool>::new();
    for record in records {
        let ts = record["ts"].as_str().unwrap_or_default().to_owned();
        if record.contains_key("gone") {
            // It may come back with the account it had.
            if let Some(tool) = out.get_mut(&key(record)) {
                tool.gone = true;
            }
            continue;
        }
        let tool = out.entry(key(record)).or_insert_with(|| Tool {
            state: record.clone(),
            first_seen: ts.clone(),
            since: ts.clone(),
            gone: false,
        });
        tool.gone = false;
        // What it did not tell before is no other account.
        let other = |key: &str| {
            let two = tool.state.get(key).zip(record.get(key));
            two.is_some_and(|(was, is)| was != is)
        };
        let marked = tool.state.contains_key(MARK) && record.contains_key(MARK);
        if other("signed_in") || other(MARK) || !marked && other(ACCOUNT) {
            tool.since = ts;
        }
        tool.state = record.clone();
    }
    out.retain(|_, tool| !tool.gone);
    out
}

/// `aeon tools ARGS`.
pub fn execute(args: Vec<OsString>) -> Result<String, String> {
    answer(args, crate::identity::worker)
}

/// `worker` says whether this program was started inside a run.
fn answer(args: Vec<OsString>, worker: fn(&Path) -> bool) -> Result<String, String> {
    let (mut root, mut json, mut clear) = (None, false, false);
    let mut words = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--root") if root.is_none() => {
                root = Some(PathBuf::from(it.next().ok_or(WRONG_WORDS)?))
            }
            Some("--json") if !json => json = true,
            Some("--clear") if !clear => clear = true,
            Some(word) if !word.starts_with("--") => words.push(word.to_owned()),
            _ => return Err(WRONG_WORDS.into()),
        }
    }
    let root = root.unwrap_or_else(crate::store::default_root);
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let doc = match (&words[..], clear) {
        ([], false) => list(&root)?,
        _ if worker(&root) => {
            return Err("this runs inside a run of Aeon: only the owner names accounts".into());
        }
        (["name", tool, name], false) => name_it(&root, tool, Some(name))?,
        (["name", tool], true) => name_it(&root, tool, None)?,
        (["pair", other], false) => pair(&root, other, true)?,
        (["unpair", other], false) => pair(&root, other, false)?,
        _ => return Err(WRONG_WORDS.into()),
    };
    Ok(match json {
        true => crate::canonical::text(&doc),
        false => say(&doc),
    })
}

fn mine(root: &Path) -> Result<String, String> {
    me(root).ok_or_else(|| {
        "the mark of this system account cannot be made: the file account-salt in the state \
         folder cannot be read or written"
            .into()
    })
}

/// Give the account that `tool` uses now a nickname, or none. What was typed
/// is not said again when it is wrong: it may be an address.
pub(crate) fn name_it(root: &Path, tool: &str, name: Option<&str>) -> Result<Value, String> {
    let known = CLIS.iter().map(|c| c.name).chain([ROUTER]);
    let tool = known.clone().find(|t| *t == tool).ok_or_else(|| {
        let known: Vec<_> = known.collect();
        format!("the first word is a tool: one of {}", known.join(", "))
    })?;
    name.map_or(Ok(()), names::check)?;
    let me = mine(root)?;
    let rows = crate::discover::load(root);
    let row = rows.iter().find(|r| r.cli == tool);
    let mark = row.and_then(|r| r.account_mark.as_deref());
    let id = |name: &str| marks::provider(root, &row?.provider, name);
    if mark.is_some() && name.and_then(id).as_deref() == mark {
        return Err("this is the ID of the account: choose a word of your own".into());
    }
    names::set(root, tool, &me, mark, name)?;
    if row.is_some() {
        // The reason may name the folder of the user.
        crate::discover::settle(root)
            .map_err(|_| "the name is kept, but the ledger could not be told: aeon scan does it")?;
    }
    Ok(json!({"tool": tool, OS: me, ACCOUNT: name, "found": row.is_some() || tool == ROUTER}))
}

/// Count this system account and `other` as one, or no more.
pub(crate) fn pair(root: &Path, other: &str, one: bool) -> Result<Value, String> {
    if !marks::is(marks::Of::System, other) {
        return Err("a system account is named by its mark, as aeon tools shows it".into());
    }
    let me = mine(root)?;
    if other == me {
        return Err(format!("{other} is this system account"));
    }
    if one && !records(root)?.iter().any(|r| r[OS] == other) {
        return Err(format!(
            "no record speaks of {other}: run aeon scan under that account first"
        ));
    }
    names::pair(root, &me, other, one)?;
    let names = Names::load(root);
    let same = |a: &str| names.is_same(a);
    Ok(json!({OS: me, "other": other, "one": same(other) && same(&me)}))
}

fn list(root: &Path) -> Result<Value, String> {
    // It is only shown: none is made for that.
    let me = marks::me(root, false);
    let names = Names::load(root);
    let tools = there(&records(root)?);
    let row = |((os, _), tool): (&(String, String), &Tool)| {
        let get = |key: &str| tool.state.get(key).cloned().unwrap_or_default();
        let signed_in = tool.state.get("signed_in").cloned();
        json!({"tool": get("tool"), "version": get("version"), "provider": get("provider"),
            OS: os, "this_account": Some(os) == me.as_ref(),
            "one_with_this": me.as_ref().is_some_and(|me| names.one(me) == names.one(os)),
            ACCOUNT: get(ACCOUNT), MARK: get(MARK),
            "signed_in": signed_in.unwrap_or("unknown".into()),
            "since": tool.since, "first_seen": tool.first_seen})
    };
    let mut rows: Vec<_> = tools.iter().map(row).collect();
    rows.sort_by_key(|r| (r["this_account"] != true, r["one_with_this"] != true));
    Ok(json!({OS: me, "tools": rows}))
}

/// What a command did, in plain words.
fn say(doc: &Value) -> String {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    if let Some(one) = doc["one"].as_bool() {
        let (me, other) = (text(&doc[OS]), text(&doc["other"]));
        return match one {
            true => format!("{other} and this system account, {me}, count as one from now on"),
            false => format!("{other} and this system account, {me}, are two"),
        };
    }
    if let Some(found) = doc["found"].as_bool() {
        let (tool, me) = (text(&doc["tool"]), text(&doc[OS]));
        let mut line = match doc[ACCOUNT].as_str() {
            Some(name) => format!(
                "the account of {tool} under {me} is {name}: runs and readings say so from now \
                 on, old records stay as they are"
            ),
            None => format!("the account of {tool} under {me} has no nickname any more"),
        };
        if !found {
            line += &format!("\naeon scan did not find {tool} here yet");
        }
        return line;
    }
    let rows = doc["tools"].as_array().map_or(&[][..], Vec::as_slice);
    if rows.is_empty() {
        return "no tool is in the ledger yet: aeon scan looks for them".into();
    }
    let mut table = vec![
        [
            "TOOL",
            "VERSION",
            "SYSTEM ACCOUNT",
            "PROVIDER ACCOUNT",
            "SIGNED IN",
            "SINCE",
        ]
        .map(str::to_owned),
    ];
    let mut nameless = None;
    for row in rows {
        let os = text(&row[OS]);
        let os = match (row["this_account"] == true, row["one_with_this"] == true) {
            (true, _) => format!("{os} (this)"),
            (_, true) => format!("{os} (paired)"),
            _ => os,
        };
        let local = matches!(row["provider"].as_str(), Some("local" | "any"));
        let or = |key: &str, none: &str| row[key].as_str().unwrap_or(none).to_owned();
        let account = match row[ACCOUNT].as_str() {
            Some(name) => name.to_owned(),
            None if local || row["signed_in"] == "no" => "-".into(),
            None => {
                if row["this_account"] == true {
                    nameless = nameless.or(row["tool"].as_str());
                }
                or(MARK, "no nickname")
            }
        };
        let signed_in = match (local, row["signed_in"].as_str()) {
            (true, Some("unknown")) => "-".into(),
            _ => or("signed_in", "unknown"),
        };
        let since = text(&row["since"]).replace('T', " ");
        let since = format!("{} UTC", since.get(..16).unwrap_or(&since));
        table.push([
            or("tool", "?"),
            or("version", "?"),
            os,
            account,
            signed_in,
            since,
        ]);
    }
    let wide = |at: usize| table.iter().map(|r| r[at].len()).max().unwrap_or(0);
    let widths: Vec<_> = (0..table[0].len()).map(wide).collect();
    let line = |row: &[String; 6]| {
        let cells = row.iter().zip(&widths);
        let line: Vec<_> = cells.map(|(c, wide)| format!("{c:<wide$}")).collect();
        line.join("  ").trim_end().to_owned()
    };
    let mut lines: Vec<_> = table.iter().map(line).collect();
    if let Some(tool) = nameless {
        lines.push(format!(
            "\nGive an account a nickname of your own: aeon tools name {tool} {tool}-main"
        ));
    }
    lines.join("\n")
}
