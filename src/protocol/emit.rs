// SPDX-License-Identifier: BSD-3-Clause
//! One run's (or one `aeon event`'s) events, in order, to every sink.
use super::a2a::{self, Task, TaskState};
use super::bus::Sink;
use super::cdevents::{self, Detail};
use super::cloudevent::{Route, envelope};
use serde_json::{Map, Value, json};
use std::io;
use std::path::Path;

/// Token usage and cost, as far as known. Unknown fields are left off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub model: Option<String>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub reasoning: Option<u64>,
    pub cost_usd: Option<f64>,
    /// exact, plan-share or api-estimate; the cost is left off without it.
    pub cost_kind: Option<String>,
    pub remarks: Option<String>,
    /// The command's exit code, on a run's final state only.
    pub exit: Option<i64>,
}

impl Usage {
    pub fn to_map(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if let Some(v) = &self.model {
            m.insert("gen_ai.request.model".into(), v.clone().into());
        }
        for (key, value) in [
            ("gen_ai.usage.input_tokens", self.input),
            ("gen_ai.usage.output_tokens", self.output),
            ("gen_ai.usage.cache_read.input_tokens", self.cache_read),
            ("gen_ai.usage.reasoning.output_tokens", self.reasoning),
        ] {
            if let Some(n) = value {
                m.insert(key.into(), n.into());
            }
        }
        if let (Some(usd), Some(kind)) = (self.cost_usd, self.cost_kind.as_deref())
            && super::COST_KINDS.contains(&kind)
            && usd.is_finite()
        {
            m.insert("liminal.cost.usd".into(), json!(usd));
            m.insert("liminal.cost.kind".into(), kind.into());
        }
        if let Some(r) = &self.remarks {
            m.insert("liminal.remarks".into(), r.clone().into());
        }
        if let Some(code) = self.exit {
            m.insert("liminal.exit".into(), code.into());
        }
        m
    }

    /// Read the `gen_ai.*` and `liminal.*` names from a JSON object (an
    /// adapter's `usage.json`); other keys are ignored.
    pub fn from_value(value: &Value) -> Usage {
        let n = |k: &str| value.get(k).and_then(Value::as_u64);
        let s = |k: &str| value.get(k).and_then(Value::as_str).map(str::to_owned);
        Usage {
            model: s("gen_ai.request.model"),
            input: n("gen_ai.usage.input_tokens"),
            output: n("gen_ai.usage.output_tokens"),
            cache_read: n("gen_ai.usage.cache_read.input_tokens"),
            reasoning: n("gen_ai.usage.reasoning.output_tokens"),
            cost_usd: value.get("liminal.cost.usd").and_then(Value::as_f64),
            cost_kind: s("liminal.cost.kind"),
            remarks: s("liminal.remarks"),
            exit: None,
        }
    }
}

pub type Clock = Box<dyn FnMut() -> String>;

pub struct Emitter {
    pub task: Task,
    pub route: Route,
    seq: u64,
    clock: Clock,
    sinks: Vec<Box<dyn Sink>>,
    state: Option<TaskState>,
    /// Event ids are `<id_base>-<seq>`: the run ID, else the task ID.
    pub id_base: String,
    /// Each sink's first failure, reported by the caller; publishing goes on.
    pub errors: Vec<io::Error>,
}

impl Emitter {
    pub fn new(task: Task, route: Route, clock: Clock, sinks: Vec<Box<dyn Sink>>) -> Emitter {
        let id_base = route.run.clone().unwrap_or_else(|| task.id.clone());
        Emitter {
            id_base,
            task,
            route,
            seq: 0,
            clock,
            sinks,
            state: None,
            errors: Vec::new(),
        }
    }

    pub fn state(&self) -> Option<TaskState> {
        self.state
    }

    fn send(&mut self, kind: &str, subject: &str, data: impl FnOnce(&str, &str) -> Value) -> Value {
        self.seq += 1;
        let id = format!("{}-{:04}", self.id_base, self.seq);
        let time = (self.clock)();
        let event = envelope(kind, &self.route, subject, &id, &time, data(&id, &time));
        for sink in &mut self.sinks {
            if let Err(e) = sink.publish(&event) {
                self.errors.push(e);
            }
        }
        event
    }

    /// A TaskStatusUpdateEvent, only when the state changes.
    pub fn status(&mut self, state: TaskState, usage: &Usage) -> Option<Value> {
        if self.state == Some(state) {
            return None;
        }
        self.state = Some(state);
        let task = self.task.clone();
        let metadata = usage.to_map();
        Some(self.send(a2a::STATUS_TYPE, &task.id, |_, time| {
            a2a::status_event(&task, state, time, metadata)
        }))
    }

    /// A paused run stays working with `liminal.paused` in its status
    /// metadata (A2A has no paused state); resuming sends it false.
    pub fn paused(&mut self, paused: bool, usage: &Usage) -> Value {
        self.state = Some(TaskState::Working);
        let task = self.task.clone();
        let mut metadata = usage.to_map();
        metadata.insert("liminal.paused".into(), paused.into());
        self.send(a2a::STATUS_TYPE, &task.id, |_, time| {
            a2a::status_event(&task, TaskState::Working, time, metadata)
        })
    }

    /// A run whose processes were ended to go on later (hibernated) stays
    /// working with `liminal.hibernated` in its status metadata; the Aeon
    /// that wakes it sends it false. It is the same run: no second start.
    pub fn hibernated(&mut self, asleep: bool, usage: &Usage) -> Value {
        self.state = Some(TaskState::Working);
        let task = self.task.clone();
        let mut metadata = usage.to_map();
        let key = crate::ledger::own::HIBERNATED;
        metadata.insert(key.into(), asleep.into());
        self.send(a2a::STATUS_TYPE, &task.id, |_, time| {
            a2a::status_event(&task, TaskState::Working, time, metadata)
        })
    }

    /// A TaskArtifactUpdateEvent: one chunk of `name`.
    pub fn artifact(
        &mut self,
        name: &str,
        parts: Vec<Value>,
        append: bool,
        last_chunk: bool,
    ) -> Value {
        let task = self.task.clone();
        self.send(a2a::ARTIFACT_TYPE, &task.id, |_, _| {
            a2a::artifact_event(&task, name, parts, append, last_chunk)
        })
    }

    /// A CDEvents stage event for this task.
    pub fn stage(&mut self, kind: &str, detail: &Detail, usage: &Usage) -> Result<Value, String> {
        cdevents::check(kind, detail)?;
        let task = self.task.id.clone();
        let source = self.route.source();
        let subject = detail.subject.clone().unwrap_or_else(|| task.clone());
        let custom = usage.to_map();
        Ok(self.send(kind, &subject, |id, time| {
            cdevents::body(kind, &task, id, &source, time, detail, &custom)
        }))
    }
}

/// How a run ended, as A2A sees it.
pub fn final_state(outcome: &crate::run::RunOutcome) -> TaskState {
    if outcome.stopped {
        TaskState::Canceled
    } else if outcome.spawn_failed || outcome.timed_out || outcome.exit_code != 0 {
        TaskState::Failed
    } else {
        TaskState::Completed
    }
}

/// The last SMF/1 block in an agent's output, as the `result` data part:
/// `{"format":"SMF/1","text":...,"fields":{...}}`.
pub fn smf_block(output: &str) -> Option<Value> {
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.iter().rposition(|l| l.trim() == "SMF/1")?;
    let mut text = String::from("SMF/1");
    let mut fields = Map::new();
    for line in &lines[start + 1..] {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() || trimmed.trim_start().starts_with("```") {
            break;
        }
        text.push('\n');
        text.push_str(trimmed);
        if let Some((key, value)) = trimmed.split_once(':')
            && !key.starts_with(' ')
        {
            fields.insert(key.trim().into(), value.trim().into());
        }
    }
    Some(json!({"format": "SMF/1", "text": text, "fields": fields}))
}

/// Whether a run in the event log of `root` already announced a change of
/// this task. Only a line that can say so is parsed: the log only grows.
pub fn is_rerun(root: &Path, task: &str) -> bool {
    use std::io::BufRead;
    let Ok(file) = crate::ledger::source::log(root, crate::chain::Log::Events) else {
        return false;
    };
    let mut lines = std::io::BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok);
    lines.any(|line| {
        String::from_utf8_lossy(&line).contains(cdevents::CHANGE_CREATED)
            && serde_json::from_slice::<Value>(&line)
                .is_ok_and(|e| e["lmtask"] == task && e["type"] == cdevents::CHANGE_CREATED)
    })
}

/// The last SMF/1 block of a log, read from its end: first a small part, then
/// more of it. Bytes that are not UTF-8 are replaced, never a reason to give
/// up.
pub(super) fn last_block(log: &Path) -> Option<Value> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(log).ok()?;
    let all = file.metadata().ok()?.len();
    let mut size: u64 = 256 << 10;
    loop {
        let from = all.saturating_sub(size);
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut bytes = Vec::new();
        (&mut file).take(size).read_to_end(&mut bytes).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        // The first line of a part may be the end of a longer one.
        let whole = match from {
            0 => &*text,
            _ => text.split_once('\n').map_or("", |(_, rest)| rest),
        };
        let found = smf_block(whole);
        if found.is_some() || from == 0 || size >= LARGEST_OUTPUT {
            return found;
        }
        size *= 16;
    }
}

/// How far back a result is looked for.
const LARGEST_OUTPUT: u64 = 64 << 20;

/// What a finished run leaves behind.
#[derive(Clone, Debug, Default)]
pub struct Finish {
    pub usage: Usage,
    pub remarks: Option<String>,
    /// SMF/1 data part (see [`smf_block`]).
    pub result: Option<Value>,
    /// Branch, base, commit, commits, lines added and removed, files.
    pub change: Option<Value>,
    /// What explains the run later ([`crate::run::record`]).
    pub record: Option<Value>,
    /// (path, media type) of each log, published as file parts.
    pub logs: Vec<(String, &'static str)>,
    /// The child waited on a terminal UI: input was required.
    pub input_required: bool,
    /// The exit code of a run that failed or was stopped.
    pub exit: Option<i64>,
}

fn file_url(path: &str) -> String {
    let p = path.replace('\\', "/");
    if p.starts_with('/') {
        format!("file://{p}")
    } else {
        format!("file:///{p}")
    }
}

fn log_parts(logs: &[(String, &'static str)]) -> Vec<Value> {
    logs.iter()
        .map(|(path, media)| {
            let name = Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            a2a::file_part(&file_url(path), &name, media)
        })
        .collect()
}

/// The start of a run: submitted, working, the first `logs` chunk.
pub fn start(emitter: &mut Emitter, logs: &[(String, &'static str)]) {
    emitter.status(TaskState::Submitted, &Usage::default());
    emitter.status(TaskState::Working, &Usage::default());
    if !logs.is_empty() {
        emitter.artifact("logs", log_parts(logs), false, false);
    }
}

/// The end of a run: artifacts, then the final state, then (completed with
/// commits) `change.created`, or `change.updated` on a rerun.
pub fn finish(emitter: &mut Emitter, state: TaskState, done: &Finish, rerun: bool) {
    if done.input_required {
        emitter.status(TaskState::InputRequired, &done.usage);
    }
    emitter.artifact("logs", log_parts(&done.logs), true, true);
    if let Some(remarks) = &done.remarks {
        emitter.artifact("remarks", vec![a2a::text_part(remarks)], false, true);
    }
    if let Some(result) = &done.result {
        emitter.artifact("result", vec![a2a::data_part(result.clone())], false, true);
    }
    if let Some(record) = &done.record {
        emitter.artifact("record", vec![a2a::data_part(record.clone())], false, true);
    }
    let commits = done
        .change
        .as_ref()
        .and_then(|c| c.get("commits"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if let Some(change) = &done.change {
        emitter.artifact("change", vec![a2a::data_part(change.clone())], false, true);
    }
    let last = Usage {
        exit: done.exit,
        ..done.usage.clone()
    };
    emitter.status(state, &last);
    if state == TaskState::Completed && commits > 0 {
        let change = done.change.clone().unwrap_or(Value::Null);
        let detail = Detail {
            subject: change
                .get("branch")
                .and_then(Value::as_str)
                .map(str::to_owned),
            repo: change
                .get("repo")
                .and_then(Value::as_str)
                .map(str::to_owned),
            change: Some(change),
            ..Detail::default()
        };
        let kind = if rerun {
            cdevents::CHANGE_UPDATED
        } else {
            cdevents::CHANGE_CREATED
        };
        let _ = emitter.stage(kind, &detail, &done.usage);
    }
}

/// The change a run left on its branch: commits since the merge base with the
/// branch that work lands on ([`crate::git::base_branch`]). `None` without
/// commits or outside git. Runs git.
pub fn git_change(cwd: &Path, repo: Option<&str>) -> Option<Value> {
    let git = |args: &[&str]| {
        let text = crate::git::text(cwd, args, crate::git::SHORT)?;
        Some(text.trim().to_owned())
    };
    change_of(git, repo)
}

pub(super) fn change_of(
    git: impl Fn(&[&str]) -> Option<String>,
    repo: Option<&str>,
) -> Option<Value> {
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    let commit = git(&["rev-parse", "HEAD"])?;
    let base = git(&["merge-base", "HEAD", &crate::git::base_branch(&git)?])?;
    let commits: u64 = git(&["rev-list", "--count", &format!("{base}..HEAD")])?
        .parse()
        .ok()?;
    if commits == 0 {
        return None;
    }
    let numstat = git(&["diff", "--numstat", &base, "HEAD"]).unwrap_or_default();
    Some(change_value(
        &branch, &base, &commit, commits, &numstat, repo,
    ))
}

/// The `change` artifact from git's answers (pure, for tests).
pub fn change_value(
    branch: &str,
    base: &str,
    commit: &str,
    commits: u64,
    numstat: &str,
    repo: Option<&str>,
) -> Value {
    let (mut added, mut removed, mut files) = (0u64, 0u64, Vec::new());
    for line in numstat.lines() {
        let mut cols = line.splitn(3, '\t');
        let (a, r, f) = (cols.next(), cols.next(), cols.next());
        added += a.and_then(|a| a.parse().ok()).unwrap_or(0);
        removed += r.and_then(|r| r.parse().ok()).unwrap_or(0);
        if let Some(f) = f {
            files.push(Value::from(f));
        }
    }
    let mut change = json!({
        "branch": branch,
        "base": base,
        "commit": commit,
        "commits": commits,
        "added": added,
        "removed": removed,
        "files": files,
    });
    if let Some(repo) = repo {
        change["repo"] = repo.into();
    }
    change
}
