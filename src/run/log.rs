// SPDX-License-Identifier: BSD-3-Clause
//! Schema 1 action log and the summary read back from it.
use crate::names::agent_name;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA: u32 = 1;
/// A command line recorded in the log is cut here, on a char boundary.
pub const MAX_COMMAND_BYTES: usize = 64 * 1024;
/// Summary stops reading an output log past this size and does not flag it.
const MAX_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_EVENTS: usize = 200_000;
pub(super) const MAX_LINE: usize = 1024 * 1024;

/// Case-insensitive substrings. A line is an API-error line when it contains one.
/// `run` stores the list it used; summary uses that list.
pub const DEFAULT_ERROR_PATTERNS: &[&str] = &[
    "api error",
    "api_error",
    "rate limit",
    "rate_limit",
    "overloaded_error",
    "model is overloaded",
    "insufficient_quota",
    "invalid_api_key",
    "invalid api key",
    "incorrect api key",
    "authentication_error",
    "permission_error",
    "billing_error",
    "exceeded your current quota",
    "error code: 429",
    "status 429",
    "http 429",
    "too many requests",
];

pub fn default_patterns() -> Vec<String> {
    DEFAULT_ERROR_PATTERNS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Defaults, then any extra patterns from the command line.
pub fn resolve_patterns(extra: &[String]) -> Vec<String> {
    add_patterns(default_patterns(), extra)
}

/// Empty extras and those the list has are ignored.
fn add_patterns(mut list: Vec<String>, extra: &[String]) -> Vec<String> {
    for pattern in extra.iter().map(|p| p.trim()) {
        if !pattern.is_empty() && !list.iter().any(|p| p.eq_ignore_ascii_case(pattern)) {
            list.push(pattern.to_string());
        }
    }
    list
}

pub fn bound_command(text: &str) -> String {
    if text.len() <= MAX_COMMAND_BYTES {
        return text.to_string();
    }
    let mut end = MAX_COMMAND_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

pub fn timestamp(time: SystemTime) -> String {
    stamp(epoch(time))
}

/// Milliseconds since 1970 as the time of a row; the last one of year 9999 at
/// most.
pub(crate) fn stamp(ms: u64) -> String {
    let time = chrono::DateTime::from_timestamp_millis(ms.min(253_402_300_799_999) as i64);
    crate::clock::millis(time.unwrap_or_default())
}

/// Back from a row's time.
pub(crate) fn millis(ts: &str) -> Option<u64> {
    let time = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    time.timestamp_millis().try_into().ok()
}

pub(crate) fn epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Reads the rows of a run log, and later those added since.
#[derive(Clone, Debug, Default)]
pub(super) struct Follow {
    /// How its first line begins: a log that was begun again has another.
    head: Vec<u8>,
    offset: u64,
    /// The number of the last line read.
    pub line: usize,
    /// In the middle of a line that is too long.
    skipping: bool,
}

impl Follow {
    /// The log in `dir`, and whether it is still the one read before; if not,
    /// it is read from its start.
    pub fn open(&mut self, dir: &Path) -> io::Result<(BufReader<File>, bool)> {
        let mut file = File::open(dir.join("actions.jsonl"))?;
        let mut head = vec![0; self.head.len()];
        let same = file.read_exact(&mut head).is_ok()
            && head == self.head
            && file.metadata()?.len() >= self.offset;
        if !same {
            *self = Self::default();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        Ok((BufReader::new(file), same))
    }

    /// The next row; None at the end, which a half written line is too. A
    /// line that is too long or no JSON is left out.
    pub fn next(&mut self, reader: &mut BufReader<File>) -> io::Result<Option<Value>> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let mut part = reader.by_ref().take(MAX_LINE as u64 + 1);
            let n = part.read_until(b'\n', &mut line)?;
            let whole = line.ends_with(b"\n");
            if n == 0 || !whole && n <= MAX_LINE && !self.skipping {
                return Ok(None);
            }
            self.offset += n as u64;
            self.line += usize::from(whole);
            if std::mem::replace(&mut self.skipping, !whole) || !whole {
                continue;
            }
            if self.head.is_empty() {
                self.head = line[..n.min(512)].to_vec();
            }
            if let Ok(row) = serde_json::from_slice(&line) {
                return Ok(Some(row));
            }
        }
    }

    /// Whether a log of this length has nothing more than what was read.
    pub fn at_end(&self, length: u64) -> bool {
        self.offset == length && !self.skipping
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub struct ActionLog {
    file: File,
    pub run_id: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stopped: bool,
    pub spawn_error: Option<String>,
    pub cpu_ms: u64,
    pub peak_memory: u64,
    pub io_bytes: u64,
    /// What the run used before it slept: processor time and bytes moved.
    pub before: (u64, u64),
    closed: bool,
}

impl ActionLog {
    pub fn create(path: &Path, run_id: &str) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(Self::of(File::create(path)?, run_id))
    }

    /// The log of a run that sleeps, to write on at its end. Half a line that
    /// a killed writer left stays a line of its own. The run still sleeps:
    /// this log gives it no end before [`Self::goes_on`].
    pub fn append(path: &Path, run_id: &str) -> io::Result<Self> {
        let mut file = File::options().read(true).append(true).open(path)?;
        if file.seek(SeekFrom::End(-1)).is_ok() {
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                file.write_all(b"\n")?;
            }
        }
        let mut log = Self::of(file, run_id);
        log.closed = true;
        Ok(log)
    }

    /// The run was woken: from now on it ends with this log.
    pub fn goes_on(&mut self) {
        self.closed = false;
    }

    fn of(file: File, run_id: &str) -> Self {
        Self {
            file,
            run_id: run_id.to_string(),
            exit_code: None,
            timed_out: false,
            stopped: false,
            spawn_error: None,
            cpu_ms: 0,
            peak_memory: 0,
            io_bytes: 0,
            before: (0, 0),
            closed: false,
        }
    }

    /// The processor time of the run, what it used before a sleep included.
    pub fn cpu(&self) -> u64 {
        self.before.0.saturating_add(self.cpu_ms)
    }

    /// The bytes it read and wrote, the same.
    pub fn io(&self) -> u64 {
        self.before.1.saturating_add(self.io_bytes)
    }

    /// The run sleeps: what it used so far, and no end. Nothing more is
    /// written by this `aeon run`.
    pub fn suspend(&mut self, fields: &str) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let resources = format!(
            "\"cpu_ms\":{},\"peak_memory\":{},\"io_bytes\":{}",
            self.cpu(),
            self.peak_memory,
            self.io()
        );
        self.line("resources", &resources)?;
        self.line("hibernated", fields)?;
        self.closed = true;
        Ok(())
    }

    pub fn line(&mut self, kind: &str, fields: &str) -> io::Result<()> {
        let ts = timestamp(SystemTime::now());
        let mut line = String::new();
        line.push_str("{\"schema\":");
        line.push_str(&SCHEMA.to_string());
        line.push_str(",\"ts\":");
        line.push_str(&escape(&ts));
        line.push_str(",\"type\":");
        line.push_str(&escape(kind));
        line.push_str(",\"run_id\":");
        line.push_str(&escape(&self.run_id));
        if !fields.is_empty() {
            line.push(',');
            line.push_str(fields);
        }
        line.push('}');
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.file.flush()
    }

    pub fn close_with(&mut self, duration_ms: u64) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let resources = format!(
            "\"cpu_ms\":{},\"peak_memory\":{},\"io_bytes\":{}",
            self.cpu(),
            self.peak_memory,
            self.io()
        );
        self.line("resources", &resources)?;
        let mut end = match self.exit_code {
            Some(code) => format!("\"exit_code\":{code}"),
            None => "\"exit_code\":null".to_string(),
        };
        end.push_str(",\"duration_ms\":");
        end.push_str(&duration_ms.to_string());
        end.push_str(",\"timed_out\":");
        end.push_str(if self.timed_out { "true" } else { "false" });
        end.push_str(",\"stopped\":");
        end.push_str(if self.stopped { "true" } else { "false" });
        if let Some(err) = &self.spawn_error {
            end.push_str(",\"spawn_error\":");
            end.push_str(&escape(err));
        }
        self.line("end", &end)?;
        self.closed = true;
        Ok(())
    }
}

impl Drop for ActionLog {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.close_with(0);
        }
    }
}

pub fn field_str(key: &str, value: &str) -> String {
    format!("\"{key}\":{}", escape(value))
}

pub fn field_u64(key: &str, value: u64) -> String {
    format!("\"{key}\":{value}")
}

pub fn field_i64(key: &str, value: i64) -> String {
    format!("\"{key}\":{value}")
}

pub fn field_strings(key: &str, values: &[String]) -> String {
    let mut out = format!("\"{key}\":[");
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escape(value));
    }
    out.push(']');
    out
}

pub fn join_fields(fields: &[String]) -> String {
    fields.join(",")
}

/// True when every non-empty line contains a pattern and at least one such line exists.
pub fn only_api_errors(stdout: &str, stderr: &str, patterns: &[String]) -> bool {
    let mut any = false;
    for line in stdout.lines().chain(stderr.lines()) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        any = true;
        if !line_matches(line, patterns) {
            return false;
        }
    }
    any
}

fn line_matches(line: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| !pattern.is_empty() && contains_ignore_ascii(line, pattern))
}

fn contains_ignore_ascii(hay: &str, needle: &str) -> bool {
    let hay = hay.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// The tee threads never wait for disk writes by the action log owner.
#[derive(Default)]
pub(super) struct ModelCalls(std::sync::Mutex<Vec<ModelCall>>);

impl ModelCalls {
    fn push(&self, call: ModelCall) {
        let mut calls = self.0.lock().unwrap();
        if calls.len() < MAX_EVENTS {
            calls.push(call);
        }
    }

    pub(super) fn flush(&self, log: &mut ActionLog) -> io::Result<()> {
        let calls = std::mem::take(&mut *self.0.lock().unwrap());
        for call in calls {
            call.write(log)?;
        }
        Ok(())
    }
}

struct ModelCall {
    provider: &'static str,
    model: Option<String>,
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    failed: bool,
}

impl ModelCall {
    fn write(self, log: &mut ActionLog) -> io::Result<()> {
        let fields = json!({
            "provider": self.provider, "model": self.model,
            "tokens_in": self.tokens_in, "tokens_out": self.tokens_out,
            "status": if self.failed {"failed"} else {"success"},
        })
        .to_string();
        log.line("model_call", &fields[1..fields.len() - 1])
    }
}

/// One decoder per pipe. Discard oversized records through their newline.
#[derive(Default)]
pub(super) struct ModelStream {
    line: Vec<u8>,
    oversized: bool,
    codex_model: Option<String>,
    expect_total: bool,
    assistant_seen: bool,
    last_message: Option<String>,
}

impl ModelStream {
    pub(super) fn feed(&mut self, bytes: &[u8], calls: &ModelCalls) {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            self.oversized |= self.line.len() + part.len() > MAX_LINE;
            if !self.oversized {
                self.line.extend_from_slice(part);
            }
            if part.ends_with(b"\n") {
                if !self.oversized
                    && let Some(call) = self.parse()
                {
                    calls.push(call);
                }
                self.line.clear();
                self.oversized = false;
            }
        }
    }

    fn parse(&mut self) -> Option<ModelCall> {
        let expect_total = std::mem::take(&mut self.expect_total);
        let line = std::str::from_utf8(&self.line).ok()?.trim();
        if let Some(model) = line.strip_prefix("model:") {
            self.codex_model = model
                .split_whitespace()
                .next()
                .filter(|s| s.len() <= 256)
                .map(str::to_owned);
            return None;
        }
        if line == "tokens used" {
            self.expect_total = true;
            return None;
        }
        if !line.starts_with('{') {
            let (tokens_in, tokens_out) = if let Some(usage) = line.strip_prefix("Token usage:") {
                let count = |key: &str| {
                    usage
                        .split_whitespace()
                        .find_map(|part| part.strip_prefix(key))
                        .and_then(token_count)
                };
                let counts = (count("input="), count("output="));
                if counts == (None, None) {
                    return None;
                }
                counts
            } else if expect_total && token_count(line).is_some() {
                // Codex prints a combined count without a breakdown.
                (None, None)
            } else {
                return None;
            };
            return Some(ModelCall {
                provider: "openai",
                model: self.codex_model.clone(),
                tokens_in,
                tokens_out,
                failed: false,
            });
        }
        let row: Value = serde_json::from_str(line).ok()?;
        let (provider, message, failed) = match row["type"].as_str()? {
            "turn.completed" => ("openai", &row, false),
            "turn.failed" => ("openai", &row, true),
            "assistant" => ("anthropic", &row["message"], !row["error"].is_null()),
            "result" => {
                // Claude's result totals include the assistant messages already emitted.
                if std::mem::take(&mut self.assistant_seen) {
                    self.last_message = None;
                    return None;
                }
                ("anthropic", &row, row["is_error"].as_bool()?)
            }
            _ => return None,
        };
        let usage = &message["usage"];
        let tokens_in = usage["input_tokens"].as_u64();
        let tokens_out = usage["output_tokens"].as_u64();
        if !failed && tokens_in.is_none() && tokens_out.is_none() {
            return None;
        }
        if row["type"] == "assistant" {
            let id = message["id"].as_str();
            if id.is_some() && id == self.last_message.as_deref() {
                return None;
            }
            self.last_message = id.map(str::to_owned);
            self.assistant_seen = true;
        }
        let model = message["model"]
            .as_str()
            .or_else(|| {
                if provider == "openai" {
                    self.codex_model.as_deref()
                } else {
                    None
                }
            })
            .or_else(|| {
                let models = row["modelUsage"].as_object()?;
                (models.len() == 1).then(|| models.keys().next().unwrap().as_str())
            })
            .filter(|s| !s.is_empty() && s.len() <= 256 && *s != "<synthetic>")
            .map(str::to_owned);
        Some(ModelCall {
            provider,
            model,
            tokens_in,
            tokens_out,
            failed,
        })
    }
}

fn token_count(text: &str) -> Option<u64> {
    let mut parts = text.split(',');
    let first = parts.next()?;
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut total = first.parse::<u64>().ok()?;
    for part in parts {
        if first.len() > 3 || part.len() != 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        total = total.checked_mul(1000)?.checked_add(part.parse().ok()?)?;
    }
    Some(total)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelTotals {
    pub model_calls: u64,
    pub failed_model_calls: u64,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
}

impl ModelTotals {
    /// Count this row, if it is a model call.
    pub(super) fn add(&mut self, row: &Value) {
        if row["type"] != "model_call" {
            return;
        }
        // Older rows have a boolean instead of the status.
        let failed = match &row["status"] {
            Value::Null => row["failed"] == true,
            status => status == "failed",
        };
        let first = self.model_calls == 0;
        let add = |total: Option<u64>, key: &str| {
            let n = row[key].as_u64()?;
            if first {
                Some(n)
            } else {
                total?.checked_add(n)
            }
        };
        self.tokens_in = add(self.tokens_in, "tokens_in");
        self.tokens_out = add(self.tokens_out, "tokens_out");
        self.model_calls += 1;
        self.failed_model_calls += u64::from(failed);
    }

    pub(super) fn only_errors(&self, dir: &Path, patterns: &[String]) -> io::Result<bool> {
        if self.model_calls > 0 {
            return Ok(self.failed_model_calls == self.model_calls);
        }
        legacy_output_errors(dir, patterns)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub models: ModelTotals,
    pub schema: u32,
    pub run_id: String,
    pub agent: String,
    pub task: String,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    pub process_count: u64,
    pub cpu_ms: u64,
    pub peak_memory: u64,
    pub io_bytes: u64,
    pub flags: Vec<String>,
    /// Why its watchdog stopped it.
    pub reason: Option<String>,
}

impl Summary {
    pub fn to_json(&self) -> String {
        let mut row = json!({
            "schema": self.schema,
            "run_id": self.run_id,
            "agent": self.agent,
            "task": self.task,
            "exit_code": self.exit_code,
            "duration_ms": self.duration_ms,
            "process_count": self.process_count,
            "totals": {
                "cpu_ms": self.cpu_ms,
                "peak_memory": self.peak_memory,
                "io_bytes": self.io_bytes,
                "model_calls": self.models.model_calls,
                "failed_model_calls": self.models.failed_model_calls,
                "tokens_in": self.models.tokens_in,
                "tokens_out": self.models.tokens_out,
            },
            "flags": self.flags,
        });
        if let Some(reason) = &self.reason {
            row["reason"] = reason.as_str().into();
        }
        row.to_string()
    }
}

/// `extra_patterns` are added to the list stored in the start event (or to the
/// defaults when the log has no list). They do not replace it.
pub fn summarize(dir: &Path, extra_patterns: &[String]) -> io::Result<Summary> {
    let mut log = Follow::default();
    let (mut reader, _) = log.open(dir).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => {
            let path = dir.join("actions.jsonl");
            io::Error::new(e.kind(), format!("no actions.jsonl in {}", path.display()))
        }
        _ => e,
    })?;
    let mut s = Summary {
        schema: SCHEMA,
        ..Summary::default()
    };
    let mut patterns = Vec::new();
    let (mut timed_out, mut stopped) = (false, false);
    let mut pids = BTreeSet::new();
    while let Some(row) = log.next(&mut reader)? {
        let put = |to: &mut String, key: &str| {
            if let Some(text) = row[key].as_str() {
                text.clone_into(to);
            }
        };
        if s.run_id.is_empty() {
            put(&mut s.run_id, "run_id");
        }
        match row["type"].as_str() {
            Some("start") => {
                put(&mut s.run_id, "run_id");
                put(&mut s.agent, "agent");
                put(&mut s.task, "task");
                patterns = texts(&row["error_patterns"]);
            }
            Some("proc_start") => pids.extend(row["pid"].as_u64()),
            Some("resources") => {
                for (to, key) in [
                    (&mut s.cpu_ms, "cpu_ms"),
                    (&mut s.peak_memory, "peak_memory"),
                    (&mut s.io_bytes, "io_bytes"),
                ] {
                    *to = row[key].as_u64().unwrap_or(*to);
                }
            }
            Some("end") => {
                s.exit_code = row["exit_code"].as_i64().map(|n| n as i32);
                s.duration_ms = row["duration_ms"].as_u64();
                timed_out = row["timed_out"] == true;
                stopped = row["stopped"] == true;
            }
            _ => s.models.add(&row),
        }
    }
    s.agent = agent_name(&s.agent);
    s.process_count = pids.len() as u64;
    if patterns.is_empty() {
        patterns = default_patterns();
    }
    let patterns = add_patterns(patterns, extra_patterns);
    for (is, flag) in [
        (timed_out, "timed_out"),
        (stopped, "stopped"),
        (
            s.models.only_errors(dir, &patterns)?,
            "all_model_calls_failed",
        ),
    ] {
        s.flags.extend(is.then(|| flag.to_string()));
    }
    if s.exit_code == Some(-1) {
        s.reason = end_reason(dir, &s.run_id);
    }
    Ok(s)
}

/// The texts of a list, the empty ones left out.
pub(super) fn texts(list: &Value) -> Vec<String> {
    let texts = list.as_array().into_iter().flatten();
    let texts = texts.filter_map(Value::as_str).filter(|s| !s.is_empty());
    texts.map(str::to_owned).collect()
}

/// Why the watchdog ended this run, from the last row of its ledger.
fn end_reason(dir: &Path, run_id: &str) -> Option<String> {
    let path = dir.join("ledger.jsonl");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let offset = file.metadata().ok()?.len().saturating_sub(8192);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut tail = Vec::new();
    file.take(8192).read_to_end(&mut tail).ok()?;
    let last = tail.rsplit(|b| *b == b'\n').find(|s| !s.is_empty())?;
    let row: Value = serde_json::from_slice(last).ok()?;
    if row["run_id"] == run_id && row["event"] == "end" && row["exit"] == -1 {
        return Some(row["reason"].as_str()?.to_owned());
    }
    None
}

fn legacy_output_errors(dir: &Path, patterns: &[String]) -> io::Result<bool> {
    let stdout = match read_output(&dir.join("stdout.log"))? {
        OutputText::Text(text) => text,
        OutputText::TooBig => return Ok(false),
    };
    let stderr = match read_output(&dir.join("stderr.log"))? {
        OutputText::Text(text) => text,
        OutputText::TooBig => return Ok(false),
    };
    Ok(only_api_errors(&stdout, &stderr, patterns))
}

enum OutputText {
    Text(String),
    TooBig,
}

fn read_output(path: &Path) -> io::Result<OutputText> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(OutputText::Text(String::new()));
        }
        Err(e) => return Err(e),
    };
    if file.metadata()?.len() > MAX_OUTPUT_BYTES {
        return Ok(OutputText::TooBig);
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(OutputText::Text(text))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::time::Duration;

    /// A `model_call` row as it is written.
    pub(in crate::run) fn a_model_call() -> Value {
        fixture("model-call", "model: m\ntokens used\n12\n").0[0].take()
    }

    fn fixture(name: &str, output: &str) -> (Vec<Value>, Value) {
        let dir = crate::scratch::test_dir(name);
        let path = dir.join("actions.jsonl");
        let mut log = ActionLog::create(&path, "r").unwrap();
        let mut stream = ModelStream::default();
        let calls = ModelCalls::default();
        for chunk in output.as_bytes().chunks(7) {
            stream.feed(chunk, &calls);
        }
        stream.feed(b"\n", &calls);
        calls.flush(&mut log).unwrap();
        calls.flush(&mut log).unwrap();
        drop(log);
        let events = fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .filter(|e| e["type"] == "model_call")
            .collect();
        let summary = summarize(&dir, &[]).unwrap();
        fs::remove_dir_all(dir).unwrap();
        (events, serde_json::from_str(&summary.to_json()).unwrap())
    }

    #[test]
    fn mixed_stream_preserves_unknown_and_skips_claude_rollup() {
        let (calls, s) = fixture(
            "mixed",
            r#"{"type":"turn.failed","error":{"message":"busy"}}
{"type":"turn.completed","model":"gpt-5","usage":{"input_tokens":4,"output_tokens":2}}
{"type":"assistant","message":{"id":"a","model":"claude-sonnet","usage":{"input_tokens":0,"output_tokens":7}}}
{"type":"result","is_error":false,"total_cost_usd":0.01,"usage":{"input_tokens":0,"output_tokens":7}}"#,
        );
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0]["provider"], "openai");
        assert_eq!(calls[0]["status"], "failed");
        assert!(calls[0]["model"].is_null());
        assert_eq!(calls[1]["model"], "gpt-5");
        assert_eq!(calls[1]["tokens_in"], 4);
        assert_eq!(calls[2]["provider"], "anthropic");
        assert_eq!(calls[2]["tokens_in"], 0);
        assert_eq!(calls[2]["tokens_out"], 7);
        assert!(s["totals"]["tokens_out"].is_null());
        assert_eq!(s["totals"]["failed_model_calls"], 1);
        assert_eq!(s["flags"], json!([]));
    }

    #[test]
    fn all_failed_despite_noise() {
        let (calls, s) = fixture(
            "failed",
            r#"ready
{"type":"turn.failed","error":{"message":"busy"}}
retry
{"type":"result","is_error":true,"usage":{"input_tokens":10}}"#,
        );
        assert_eq!(calls.len(), 2);
        assert_eq!(s["flags"], json!(["all_model_calls_failed"]));
    }

    #[test]
    fn codex_text_usage_and_claude_result() {
        let (calls, s) = fixture(
            "usage",
            r#"model: gpt-5
Token usage: total=1,201 input=1,200 (+ 512 cached) output=1
{"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.02,"modelUsage":{"claude-opus":{}},"usage":{"input_tokens":2,"output_tokens":3}}"#,
        );
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["model"], "gpt-5");
        assert_eq!(calls[1]["model"], "claude-opus");
        assert_eq!(s["totals"]["tokens_in"], 1202);
        assert_eq!(s["totals"]["tokens_out"], 4);
        let (calls, s) = fixture("combined", "tokens used\n1,201");
        assert_eq!(calls.len(), 1);
        assert!(s["totals"]["tokens_in"].is_null());
        assert!(s["totals"]["tokens_out"].is_null());
    }

    #[test]
    fn no_calls_or_malformed_usage() {
        for text in [
            "hello\n{\"type\":\"thread.started\"}",
            r#"{"type":"turn.completed",
{"type":"assistant","message":{"usage":{"input_tokens":-1,"output_tokens":"3"}}}
{"type":"result","usage":{}}"#,
        ] {
            let (calls, s) = fixture("none", text);
            assert!(calls.is_empty());
            assert_eq!(s["totals"]["model_calls"], 0);
            assert!(s["totals"]["tokens_in"].is_null());
            assert_eq!(s["flags"], json!([]));
        }
    }

    #[test]
    fn model_call_events_override_output_patterns() {
        // The second row has a fraction and an escaped pair.
        let dir = crate::scratch::test_dir("calls");
        let path = dir.join("actions.jsonl");
        fs::write(dir.join("stdout.log"), "starting up\n").unwrap();
        fs::write(
            &path,
            concat!(
                r#"{"type":"model_call","status":"failed","tokens_in":3,"tokens_out":0}"#,
                "\n"
            ),
        )
        .unwrap();
        let read =
            || serde_json::from_str::<Value>(&summarize(&dir, &[]).unwrap().to_json()).unwrap();
        assert_eq!(read()["flags"], json!(["all_model_calls_failed"]));
        fs::write(dir.join("stdout.log"), "API error\n").unwrap();
        let mut file = File::options().append(true).open(path).unwrap();
        writeln!(
            file,
            r#"{{"type":"model_call","status":"success","tokens_in":5,"tokens_out":7,"cost_usd":0.21,"note":"\ud83d\ude00"}}"#
        )
        .unwrap();
        let summary = read();
        assert_eq!(summary["flags"], json!([]));
        let totals = &summary["totals"];
        assert_eq!(totals["model_calls"], 2);
        assert_eq!(totals["failed_model_calls"], 1);
        assert_eq!(totals["tokens_in"], 8);
        assert_eq!(totals["tokens_out"], 7);
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_time_is_written_and_read_in_utc() {
        for (ms, text) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (86_401_000, "1970-01-02T00:00:01.000Z"),
            (1_609_459_200_001, "2021-01-01T00:00:00.001Z"),
        ] {
            assert_eq!(timestamp(UNIX_EPOCH + Duration::from_millis(ms)), text);
            assert_eq!(millis(text), Some(ms));
        }
        assert_eq!(stamp(u64::MAX), "9999-12-31T23:59:59.999Z");
        assert_eq!(millis("2021-01-01T01:00:00+01:00"), Some(1_609_459_200_000));
    }

    #[test]
    fn escape_round_trips_controls() {
        let raw = "a\"b\\c\n\u{0001}";
        let encoded = escape(raw);
        assert_eq!(serde_json::from_str::<String>(&encoded).unwrap(), raw);
    }

    #[test]
    fn a_log_is_read_on_and_anew_when_it_was_begun_again() {
        let dir = crate::scratch::test_dir("follow");
        let path = dir.join("actions.jsonl");
        let write = |text: &str| {
            let mut file = File::options().append(true).open(&path).unwrap();
            file.write_all(text.as_bytes()).unwrap();
        };
        let mut log = Follow::default();
        let mut read = || {
            let (mut reader, same) = log.open(&dir).unwrap();
            let mut rows = Vec::new();
            while let Some(row) = log.next(&mut reader).unwrap() {
                rows.push((log.line, row["n"].as_u64().unwrap()));
            }
            (same, rows)
        };
        fs::write(&path, "{\"n\":1}\nno row\n{\"n\":2}\n{\"n\"").unwrap();
        assert_eq!(read(), (true, vec![(1, 1), (3, 2)]));
        write(":3}\n");
        assert_eq!(read(), (true, vec![(4, 3)]));
        // The end of a line that is too long is no row either.
        write(&"x".repeat(MAX_LINE + 5));
        assert_eq!(read(), (true, vec![]));
        write("{\"n\":4}\n{\"n\":5}\n");
        assert_eq!(read(), (true, vec![(6, 5)]));
        fs::write(&path, "{\"n\":6}\n").unwrap();
        assert_eq!(read(), (false, vec![(1, 6)]));
    }

    #[test]
    fn empty_output_is_not_an_api_failure() {
        assert!(!only_api_errors("", "  \n", &default_patterns()));
    }

    #[test]
    fn only_error_lines_raise_the_flag_pattern() {
        let patterns = default_patterns();
        assert!(only_api_errors(
            "API error: insufficient_quota\n",
            "429 too many requests\n",
            &patterns
        ));
        assert!(!only_api_errors(
            "API error: insufficient_quota\nedited the file\n",
            "",
            &patterns
        ));
    }

    #[test]
    fn summary_totals_and_custom_pattern_come_from_the_log() {
        let dir = crate::scratch::test_dir("log");
        fs::write(
            dir.join("actions.jsonl"),
            concat!(
                "{\"schema\":1,\"ts\":\"2021-01-01T00:00:00.000Z\",\"type\":\"start\",\"run_id\":\"r\",\"agent\":\"Grok\",\"task\":\"T1\",\"error_patterns\":[\"ZZZ-FAIL\"]}\n",
                "{\"schema\":1,\"ts\":\"2021-01-01T00:00:00.000Z\",\"type\":\"proc_start\",\"run_id\":\"r\",\"pid\":4,\"ppid\":1,\"command\":\"a\"}\n",
                "{\"schema\":1,\"ts\":\"2021-01-01T00:00:00.000Z\",\"type\":\"proc_start\",\"run_id\":\"r\",\"pid\":5,\"ppid\":4,\"command\":\"b\"}\n",
                "{\"schema\":1,\"ts\":\"2021-01-01T00:00:01.000Z\",\"type\":\"resources\",\"run_id\":\"r\",\"cpu_ms\":12,\"peak_memory\":34,\"io_bytes\":56}\n",
                "{\"schema\":1,\"ts\":\"2021-01-01T00:00:01.000Z\",\"type\":\"end\",\"run_id\":\"r\",\"exit_code\":3,\"duration_ms\":1000,\"timed_out\":false,\"stopped\":false}\n",
            ),
        )
        .unwrap();
        fs::write(dir.join("stdout.log"), "ZZZ-FAIL\n").unwrap();
        fs::write(dir.join("stderr.log"), "\n").unwrap();
        let summary = summarize(&dir, &[]).unwrap();
        assert_eq!(summary.process_count, 2);
        assert_eq!(summary.exit_code, Some(3));
        assert_eq!(summary.duration_ms, Some(1000));
        assert_eq!(summary.cpu_ms, 12);
        assert_eq!(summary.peak_memory, 34);
        assert_eq!(summary.io_bytes, 56);
        assert_eq!(summary.flags, vec!["all_model_calls_failed".to_string()]);
        assert_eq!(summary.agent, "Grok");
        fs::write(dir.join("stdout.log"), "ZZZ-FAIL\nhello\n").unwrap();
        let summary = summarize(&dir, &[]).unwrap();
        assert!(summary.flags.is_empty());
    }

    #[test]
    fn bound_command_keeps_short_commands() {
        let short = "cargo test -q";
        assert_eq!(bound_command(short), short);
    }

    #[test]
    fn bound_command_bounds_long_commands_to_limit_without_marker() {
        let long = "x".repeat(MAX_COMMAND_BYTES + 10);
        let bounded = bound_command(&long);

        assert_eq!(bounded.len(), MAX_COMMAND_BYTES);
        assert_eq!(bounded, long[..MAX_COMMAND_BYTES]);
    }

    #[test]
    fn bound_command_cuts_multibyte_on_char_boundary() {
        let long = "あ".repeat(MAX_COMMAND_BYTES / 3 + 1);
        let bounded = bound_command(&long);

        assert!(bounded.len() <= MAX_COMMAND_BYTES);
        assert!(bounded.is_char_boundary(bounded.len()));
        assert!(long.starts_with(&bounded));
    }

    #[test]
    fn resolve_patterns_adds_extras_to_defaults() {
        assert_eq!(resolve_patterns(&[]), default_patterns());

        let resolved = resolve_patterns(&["x".to_string()]);
        assert_eq!(resolved.len(), default_patterns().len() + 1);
        assert_eq!(resolved.last(), Some(&"x".to_string()));
    }
}
