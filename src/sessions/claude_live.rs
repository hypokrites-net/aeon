// SPDX-License-Identifier: BSD-3-Clause
//! The Claude Code sessions running now and the subagents inside them
//! from Claude's own metadata files:
//!
//! - `sessions/<pid>.json`: one file per session process. Pids are reused,
//!   so a file counts only when its process start is the live process's;
//! - `projects/<slug>/<session>.jsonl`: the newest assistant record names
//!   the model and effort really in use;
//! - `projects/<slug>/<session>/subagents/agent-<id>.meta.json` and
//!   `.jsonl`: subagents run inside the session's process, so the OS shows
//!   nothing of them.
//!
//! A subagent is active when its meta file has no finish or stop mark, its
//! newest record does not end its turn, and its log was written after the
//! session's process started and within [`SILENT_S`]. Only the metadata
//! fields named here are deserialized; message text, prompts and tool
//! contents are skipped by the parser and never kept, shown or logged; only
//! [`super::words`] reads them, for the one row whose inspector is open.
//! Of what a session sends its working subagent later, the task IDs alone
//! are kept: they say what it works on now.
use super::{
    claude_usage,
    turn::{Clock, Kinds, Turn, claude_tool},
};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

type Time = DateTime<Utc>;

/// A subagent log silent this long is not listed: a tool call may well be
/// silent for ten minutes, an hour means nobody is writing any more.
pub const SILENT_S: i64 = 3600;
/// An agent that finished or fell silent is looked at again after so long,
/// or once its metadata changed.
const ASLEEP_S: i64 = 10;
/// Logs up to this size are read whole once (then only what was added), so
/// their tokens add up; larger ones are read from their tail.
const WHOLE: u64 = 32 << 20;
const TAILS: [u64; 2] = [256 << 10, 4 << 20];

/// A live process as the OS shows it: its start in the OS's own unit and
/// as a time.
#[derive(Clone, Copy, Debug)]
pub struct Process {
    pub start: u64,
    pub began: Option<Time>,
}

/// One running session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub pid: u32,
    pub name: Option<String>,
    pub status: Option<String>,
    pub began: Option<Time>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tokens: Option<(u64, u64)>,
    /// What its turn did; None when its log did not say.
    pub turn: Option<Turn>,
    /// Its time in turns since its process began; None when its log was
    /// not read from its first line.
    pub turns: Option<Clock>,
    pub agents: Vec<Subagent>,
    /// Its own log.
    pub log: Option<PathBuf>,
}

/// One active subagent of a session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subagent {
    pub id: String,
    pub depth: usize,
    pub description: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub began: Option<Time>,
    /// When its log was last written.
    pub wrote: Time,
    /// Fresh input and output so far.
    pub tokens: Option<(u64, u64)>,
    /// Its time in turns; None when its log was not read from its start.
    pub turns: Option<Clock>,
    /// The task its session gave it after the one it started with.
    pub task: Option<String>,
    /// The tasks in the last message of its session that named any, when
    /// that did not say which one is its own now.
    pub others: Vec<String>,
    pub log: Option<PathBuf>,
}

// Values, not typed fields: one field that changed its type must not hide
// the others. Fields not named here are skipped without being kept.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SessionFile {
    pid: Value,
    session_id: Value,
    cwd: Value,
    started_at: Value,
    proc_start: Value,
    name: Value,
    status: Value,
}
impl Default for SessionFile {
    fn default() -> Self {
        let n = || Value::Null;
        Self {
            pid: n(),
            session_id: n(),
            cwd: n(),
            started_at: n(),
            proc_start: n(),
            name: n(),
            status: n(),
        }
    }
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
struct Meta {
    description: Value,
    agent_type: Value,
    model: Value,
    effort: Value,
    spawn_depth: Value,
    finished: Value,
    stopped_by_user: Value,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Record {
    #[serde(rename = "type")]
    kind: Value,
    timestamp: Value,
    effort: Value,
    is_sidechain: Value,
    tool_ends_turn: Value,
    prompt_id: Value,
    origin: Origin,
    message: Option<Message>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Origin {
    kind: Value,
}

/// A record whose text is looked at for task IDs.
#[derive(Deserialize)]
struct Sent {
    message: SentText,
}

#[derive(Deserialize)]
struct SentText {
    content: Value,
}

/// The task a message hands over: the first ID on the line behind `next
/// task` or `new task`. Any other mention of a task may be about its
/// neighbour.
fn handed(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut at: Vec<_> = ["next task", "new task"]
        .iter()
        .flat_map(|w| lower.match_indices(w).map(|(i, w)| i + w.len()))
        .collect();
    at.sort_unstable();
    at.into_iter().rev().find_map(|i| {
        let line = text[i..].lines().next()?;
        crate::task_id(line.get(..line.floor_char_boundary(60))?)
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Message {
    id: Value,
    model: Value,
    stop_reason: Value,
    usage: Value,
    content: Kinds,
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn time(v: &Value) -> Option<Time> {
    v.as_str()?.parse().ok()
}

/// What a log said so far; [`Log::poll`] reads only what was added.
#[derive(Default)]
struct Log {
    offset: u64,
    /// Read from its first byte, so tokens and the first time are known.
    whole: bool,
    /// The next bytes continue a line whose start was not read.
    partial: bool,
    first: Option<Time>,
    model: Option<String>,
    effort: Option<String>,
    /// The newest user or assistant record ended the turn.
    ended: bool,
    /// What the turn did so far, and the prompt that began it.
    turn: Option<Turn>,
    prompt: Option<String>,
    /// The time in turns, counted from `since` on, and the time of the
    /// newest user or assistant record as it was written.
    clock: Clock,
    since: Option<Time>,
    newest: Value,
    tokens: (u64, u64),
    /// The newest message's id and its usage, already in `tokens`: one
    /// message is written as several records with the same id.
    message: (Option<String>, (u64, u64)),
    /// The task handed over last, and those the last message since named.
    task: Option<String>,
    others: Vec<String>,
}

impl Log {
    fn poll(&mut self, path: &Path, sidechain: bool, since: Option<Time>) -> io::Result<()> {
        let len = fs::metadata(path)?.len();
        if len < self.offset {
            *self = Self::default(); // replaced by a shorter file
        }
        // Another process took the log up: its turns count from that one.
        if since != self.since && self.offset > 0 {
            *self = Self::default();
        }
        self.since = since;
        if len == self.offset {
            return Ok(());
        }
        let mut file = fs::File::open(path)?;
        if self.offset == 0 && len > WHOLE {
            for tail in TAILS {
                self.offset = len - tail;
                self.partial = true;
                self.read(&mut file, sidechain)?;
                if self.model.is_some() {
                    break;
                }
            }
            return Ok(());
        }
        self.whole |= self.offset == 0;
        self.read(&mut file, sidechain)
    }

    fn read(&mut self, file: &mut fs::File, sidechain: bool) -> io::Result<()> {
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        file.take(WHOLE).read_to_end(&mut bytes)?;
        // An unfinished last line waits for the next refresh.
        let Some(end) = bytes.iter().rposition(|&b| b == b'\n') else {
            if bytes.len() as u64 == WHOLE {
                self.offset += WHOLE;
                self.partial = true;
            }
            return Ok(());
        };
        let skip = usize::from(std::mem::take(&mut self.partial));
        let mut fresh = false;
        for line in bytes[..end].split(|&b| b == b'\n').skip(skip) {
            if let Ok(record) = serde_json::from_slice::<Record>(line) {
                self.apply(&record, sidechain);
                if sidechain && record.origin.kind == "coordinator" {
                    self.told(line);
                }
                let own = sidechain || record.is_sidechain != true;
                if own && (record.kind == "user" || record.kind == "assistant") {
                    (self.newest, fresh) = (record.timestamp, true);
                }
            }
        }
        // Where an open turn stands while its process does not run.
        if fresh {
            self.clock.seen(time(&self.newest));
        }
        self.offset += end as u64 + 1;
        Ok(())
    }

    /// What the session wrote to its subagent while that worked.
    fn told(&mut self, line: &[u8]) {
        let Ok(sent) = serde_json::from_slice::<Sent>(line) else {
            return;
        };
        let content = sent.message.content;
        let parts = content.as_array().into_iter().flatten();
        let parts = parts.filter_map(|p| p["text"].as_str());
        for text in content.as_str().into_iter().chain(parts) {
            if let Some(id) = handed(text) {
                self.task = Some(id);
                continue;
            }
            // The last word counts: an earlier message is answered by it.
            let ids = crate::recognition::task_ids(text);
            if !ids.is_empty() {
                self.others = ids;
            }
        }
    }

    fn apply(&mut self, r: &Record, sidechain: bool) {
        // Background copied in from the parent keeps its own, older times:
        // the start is the first record of the subagent's own exchange.
        if self.first.is_none() && (r.kind == "user" || r.kind == "assistant") {
            self.first = time(&r.timestamp);
        }
        // Older versions wrote subagents into their session's own log.
        if !sidechain && r.is_sidechain == true {
            return;
        }
        match r.kind.as_str() {
            Some("user") => {
                let result = r
                    .message
                    .as_ref()
                    .is_some_and(|m| m.content.0.iter().any(|k| k.kind == "tool_result"));
                // A turn's records name its prompt; older logs do not, and
                // there a prompt after the end of a turn begins the next.
                let prompt = text(&r.prompt_id);
                let next = match &prompt {
                    Some(_) => prompt != self.prompt,
                    None => self.turn.is_none() && self.whole || self.ended,
                };
                if !result && next {
                    self.turn = Some(Turn::Chat);
                }
                self.prompt = prompt.or(self.prompt.take());
                self.ended = r.tool_ends_turn == true;
                self.timed(r, !result);
            }
            Some("assistant") => {
                let Some(m) = &r.message else { return };
                let did = m
                    .content
                    .0
                    .iter()
                    .filter(|k| k.kind == "tool_use")
                    .find_map(|k| claude_tool(k.name.as_str()?));
                self.turn = did.or(self.turn);
                self.ended = matches!(
                    m.stop_reason.as_str(),
                    Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
                );
                self.timed(r, false);
                // "<synthetic>" marks a record the client wrote itself.
                let Some(model) = text(&m.model).filter(|m| !m.starts_with('<')) else {
                    return;
                };
                self.model = Some(model);
                self.effort = text(&r.effort);
                let Some(usage) = claude_usage(&m.usage) else {
                    return;
                };
                let n = (
                    usage.input_tokens.unwrap_or(0),
                    usage.output_tokens.unwrap_or(0),
                );
                let id = text(&m.id);
                if id.is_none() || id != self.message.0 {
                    self.message.1 = (0, 0);
                }
                let old = self.message.1;
                self.tokens.0 = self.tokens.0.saturating_sub(old.0).saturating_add(n.0);
                self.tokens.1 = self.tokens.1.saturating_sub(old.1).saturating_add(n.1);
                self.message = (id, n);
            }
            _ => {}
        }
    }

    fn tokens(&self) -> Option<(u64, u64)> {
        (self.whole && self.model.is_some()).then_some(self.tokens)
    }

    /// A turn begins with the first record after a rest and ends with the
    /// one that ends it: only their times are read. `prompt` is a user
    /// record that is no tool's answer.
    fn timed(&mut self, r: &Record, prompt: bool) {
        // A prompt in an open turn: that one was broken off, or its process
        // ended in it. It ended with its newest record; what lay between
        // that and this prompt was no work.
        if prompt && !self.clock.rests() {
            self.clock.end(time(&self.newest), self.since);
        }
        match (self.clock.rests(), self.ended) {
            // One answer is written as several records: its end once more.
            (true, true) if !prompt => {}
            (true, _) => {
                self.clock.begin(time(&r.timestamp));
                if self.ended {
                    self.clock.end(time(&r.timestamp), self.since);
                }
            }
            (false, true) => self.clock.end(time(&r.timestamp), self.since),
            (false, false) => {}
        }
    }

    /// A log read from its tail leaves its earlier turns untold.
    fn turns(&self) -> Option<Clock> {
        (self.whole && self.clock.told()).then_some(self.clock)
    }
}

/// Reads one Claude home; what did not change is not read again.
pub struct Reader {
    home: PathBuf,
    logs: HashMap<PathBuf, Log>,
    metas: HashMap<PathBuf, ((SystemTime, u64), Meta)>,
    transcripts: HashMap<String, PathBuf>,
    /// The agents not at work: when that was seen, and by which metadata.
    asleep: HashMap<PathBuf, (Time, (SystemTime, u64))>,
}

impl Reader {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            logs: HashMap::new(),
            metas: HashMap::new(),
            transcripts: HashMap::new(),
            asleep: HashMap::new(),
        }
    }

    /// The sessions whose process is in `live`, by pid.
    pub fn read(&mut self, live: &BTreeMap<u32, Process>, now: Time) -> Vec<Live> {
        let mut out = Vec::new();
        let mut used = HashSet::new();
        let mut names = Vec::new();
        for entry in fs::read_dir(self.home.join("sessions"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let pid = path.file_stem().and_then(|s| s.to_str()?.parse().ok());
            let Some((pid, process)) = pid.and_then(|p: u32| Some((p, *live.get(&p)?))) else {
                continue;
            };
            let Some(file) = fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<SessionFile>(&b).ok())
            else {
                continue;
            };
            if file.pid == pid && same_process(&file, &process) {
                names.push((pid, process, file));
            }
        }
        for (pid, process, file) in names {
            let mut row = Live {
                pid,
                name: text(&file.name),
                status: text(&file.status),
                began: process.began.or_else(|| millis(&file.started_at)),
                ..Live::default()
            };
            if let Some(log) = self.transcript(&file) {
                let read = self.logs.entry(log.clone()).or_default();
                let _ = read.poll(&log, false, row.began);
                (row.model, row.effort) = (read.model.clone(), read.effort.clone());
                row.tokens = read.tokens();
                row.turns = read.turns();
                row.turn = read.turn;
                row.agents = self.subagents(&log.with_extension(""), row.began, now, &mut used);
                used.insert(log.clone());
                row.log = Some(log);
            }
            out.push(row);
        }
        self.logs.retain(|path, _| used.contains(path));
        out.sort_by_key(|s| s.pid);
        out
    }

    /// The session's own log: under the folder named after its directory,
    /// else wherever a project holds it.
    fn transcript(&mut self, file: &SessionFile) -> Option<PathBuf> {
        let id = text(&file.session_id)?;
        // The id becomes a file name.
        if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        if let Some(path) = self.transcripts.get(&id) {
            return Some(path.clone());
        }
        let projects = self.home.join("projects");
        let name = format!("{id}.jsonl");
        let slug: Option<String> = text(&file.cwd).map(|cwd| {
            cwd.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect()
        });
        let path = slug
            .map(|s| projects.join(s).join(&name))
            .filter(|p| p.is_file())
            .or_else(|| {
                fs::read_dir(&projects)
                    .ok()?
                    .flatten()
                    .map(|e| e.path().join(&name))
                    .find(|p| p.is_file())
            })?;
        self.transcripts.insert(id, path.clone());
        Some(path)
    }

    fn subagents(
        &mut self,
        session: &Path,
        began: Option<Time>,
        now: Time,
        used: &mut HashSet<PathBuf>,
    ) -> Vec<Subagent> {
        let root = session.join("subagents");
        // A workflow keeps its agents in a folder of its own.
        let day = now - Duration::days(1);
        let mut dirs: Vec<PathBuf> = fs::read_dir(root.join("workflows"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                e.metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| Time::from(t) > day)
            })
            .map(|e| e.path())
            .collect();
        dirs.push(root);
        let mut out = Vec::new();
        for dir in dirs {
            self.active(&dir, began, now, used, &mut out);
        }
        out.sort_by(|a, b| (a.began, &a.id).cmp(&(b.began, &b.id)));
        out
    }

    fn active(
        &mut self,
        dir: &Path,
        began: Option<Time>,
        now: Time,
        used: &mut HashSet<PathBuf>,
        out: &mut Vec<Subagent>,
    ) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|n| n.strip_prefix("agent-")?.strip_suffix(".meta.json"))
            else {
                continue;
            };
            let path = entry.path();
            let Ok(stat) = entry.metadata() else { continue };
            let Ok(marked) = stat.modified() else {
                continue;
            };
            let key = (marked, stat.len());
            if self.metas.get(&path).is_none_or(|(k, _)| *k != key) {
                // A file caught half written is read again next time.
                let Some(meta) = fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                else {
                    continue;
                };
                self.metas.insert(path.clone(), (key, meta));
            }
            let meta = self.metas[&path].1.clone();
            let log = dir.join(format!("agent-{id}.jsonl"));
            // A session keeps every agent it ever had, up to thousands.
            if let Some((at, of)) = self.asleep.get(&log)
                && *of == key
                && (0..ASLEEP_S).contains(&(now - *at).num_seconds())
            {
                continue;
            }
            self.asleep.insert(log.clone(), (now, key));
            let Ok(wrote) = fs::metadata(&log).and_then(|m| m.modified()) else {
                continue;
            };
            // Marked finished, unless it was resumed and wrote again.
            if (meta.finished == true || meta.stopped_by_user == true)
                && Time::from(wrote) <= Time::from(marked) + Duration::seconds(5)
            {
                continue;
            }
            let wrote = Time::from(wrote);
            if began.is_some_and(|t| wrote < t) || (now - wrote).num_seconds() >= SILENT_S {
                continue;
            }
            self.asleep.remove(&log);
            let read = self.logs.entry(log.clone()).or_default();
            let _ = read.poll(&log, true, None);
            used.insert(log.clone());
            if read.ended {
                continue;
            }
            out.push(Subagent {
                id: id.to_owned(),
                depth: meta.spawn_depth.as_u64().unwrap_or(1).clamp(1, 8) as usize,
                description: text(&meta.description).or_else(|| text(&meta.agent_type)),
                model: read.model.clone().or_else(|| text(&meta.model)),
                effort: read.effort.clone().or_else(|| text(&meta.effort)),
                began: read.first,
                wrote,
                tokens: read.tokens(),
                turns: read.turns(),
                task: read.task.clone(),
                others: read.others.clone(),
                log: Some(log),
            });
        }
    }
}

fn millis(v: &Value) -> Option<Time> {
    DateTime::from_timestamp_millis(v.as_i64()?)
}

/// `procStart` is the OS's own start value (a FILETIME, or clock ticks on
/// Linux). A file without a readable one is held to `startedAt`.
fn same_process(file: &SessionFile, process: &Process) -> bool {
    let start = match &file.proc_start {
        Value::String(s) => s.parse().ok(),
        v => v.as_u64(),
    };
    match (start, millis(&file.started_at), process.began) {
        (Some(start), _, _) => start == process.start,
        (None, Some(said), Some(began)) => (said - began).num_seconds().abs() <= 60,
        _ => false,
    }
}

#[cfg(test)]
#[path = "claude_live_tests.rs"]
mod tests;
