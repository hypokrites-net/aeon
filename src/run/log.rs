// SPDX-License-Identifier: BSD-3-Clause
//! Schema 1 action log and the summary read back from it.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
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

/// Defaults, then any extra patterns from the command line. Empty extras are ignored.
pub fn resolve_patterns(extra: &[String]) -> Vec<String> {
    let mut out = default_patterns();
    for pattern in extra {
        let pattern = pattern.trim();
        if pattern.is_empty() || out.iter().any(|p| p.eq_ignore_ascii_case(pattern)) {
            continue;
        }
        out.push(pattern.to_string());
    }
    out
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
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let (year, month, day, hour, minute, second) = civil(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Howard Hinnant's `civil_from_days`, UTC.
fn civil(secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let hour = (tod / 3600) as u32;
    let minute = ((tod % 3600) / 60) as u32;
    let second = (tod % 60) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = (if month <= 2 { y + 1 } else { y }) as i32;
    (year, month, day, hour, minute, second)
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
    closed: bool,
}

impl ActionLog {
    pub fn create(path: &Path, run_id: &str) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        Ok(Self {
            file,
            run_id: run_id.to_string(),
            exit_code: None,
            timed_out: false,
            stopped: false,
            spawn_error: None,
            cpu_ms: 0,
            peak_memory: 0,
            io_bytes: 0,
            closed: false,
        })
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
            self.cpu_ms, self.peak_memory, self.io_bytes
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

pub fn field_bool(key: &str, value: bool) -> String {
    format!("\"{key}\":{}", if value { "true" } else { "false" })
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
        let fields = serde_json::json!({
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
        let row: serde_json::Value = serde_json::from_str(line).ok()?;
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
    fn from_events(events: &[Value]) -> Self {
        let mut totals = Self::default();
        for event in events {
            let Value::Object(obj) = event else { continue };
            if !matches!(obj.get("type"), Some(Value::String(kind)) if kind == "model_call") {
                continue;
            }
            // Existing extension events used a boolean instead of status.
            let failed = match obj.get("status") {
                Some(Value::String(status)) => status == "failed",
                None => matches!(obj.get("failed"), Some(Value::Bool(true))),
                _ => false,
            };
            let add = |total: Option<u64>, key: &str| {
                let n = obj.get(key)?.as_u64()?;
                if totals.model_calls == 0 {
                    Some(n)
                } else {
                    total?.checked_add(n)
                }
            };
            totals.tokens_in = add(totals.tokens_in, "tokens_in");
            totals.tokens_out = add(totals.tokens_out, "tokens_out");
            totals.model_calls += 1;
            totals.failed_model_calls += u64::from(failed);
        }
        totals
    }

    fn only_errors(&self, dir: &Path, patterns: &[String]) -> io::Result<bool> {
        if self.model_calls > 0 {
            return Ok(self.failed_model_calls == self.model_calls);
        }
        legacy_output_errors(dir, patterns)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
}

impl Summary {
    pub fn to_json(&self) -> String {
        serde_json::json!({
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
        })
        .to_string()
    }
}

/// `extra_patterns` are added to the list stored in the start event (or to the
/// defaults when the log has no list). They do not replace it.
pub fn summarize(dir: &Path, extra_patterns: &[String]) -> io::Result<Summary> {
    let events = read_events(&dir.join("actions.jsonl"))?;
    let mut run_id = String::new();
    let mut agent = String::new();
    let mut task = String::new();
    let mut stored_patterns: Option<Vec<String>> = None;
    let mut exit_code = None;
    let mut duration_ms = None;
    let mut timed_out = false;
    let mut stopped = false;
    let mut cpu_ms = 0_u64;
    let mut peak_memory = 0_u64;
    let mut io_bytes = 0_u64;
    let mut saw_resources = false;
    let mut pids = BTreeMap::<u64, ()>::new();

    for event in &events {
        let Value::Object(obj) = event else { continue };
        let kind = match obj.get("type") {
            Some(Value::String(s)) => s.as_str(),
            _ => continue,
        };
        match kind {
            "start" => {
                if let Some(Value::String(s)) = obj.get("run_id") {
                    run_id = s.clone();
                }
                if let Some(Value::String(s)) = obj.get("agent") {
                    agent = crate::agent_name(s).to_owned();
                }
                if let Some(Value::String(s)) = obj.get("task") {
                    task = s.clone();
                }
                if let Some(Value::Array(items)) = obj.get("error_patterns") {
                    let list = items
                        .iter()
                        .filter_map(|item| match item {
                            Value::String(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect();
                    stored_patterns = Some(list);
                }
            }
            "proc_start" => {
                if let Some(pid) = obj.get("pid").and_then(Value::as_u64) {
                    pids.insert(pid, ());
                }
            }
            "resources" => {
                saw_resources = true;
                if let Some(n) = obj.get("cpu_ms").and_then(Value::as_u64) {
                    cpu_ms = n;
                }
                if let Some(n) = obj.get("peak_memory").and_then(Value::as_u64) {
                    peak_memory = n;
                }
                if let Some(n) = obj.get("io_bytes").and_then(Value::as_u64) {
                    io_bytes = n;
                }
            }
            "end" => {
                exit_code = match obj.get("exit_code") {
                    Some(Value::Null) | None => None,
                    Some(v) => v.as_i64().map(|n| n as i32),
                };
                duration_ms = obj.get("duration_ms").and_then(Value::as_u64);
                timed_out = matches!(obj.get("timed_out"), Some(Value::Bool(true)));
                stopped = matches!(obj.get("stopped"), Some(Value::Bool(true)));
                if run_id.is_empty()
                    && let Some(Value::String(s)) = obj.get("run_id")
                {
                    run_id = s.clone();
                }
            }
            _ => {
                if run_id.is_empty()
                    && let Some(Value::String(s)) = obj.get("run_id")
                {
                    run_id = s.clone();
                }
            }
        }
    }
    if !saw_resources {
        cpu_ms = 0;
        peak_memory = 0;
        io_bytes = 0;
    }

    let patterns = match &stored_patterns {
        Some(list) if !list.is_empty() => resolve_added(list, extra_patterns),
        _ => resolve_patterns(extra_patterns),
    };
    let mut flags = Vec::new();
    if timed_out {
        flags.push("timed_out".to_string());
    }
    if stopped {
        flags.push("stopped".to_string());
    }
    let models = ModelTotals::from_events(&events);
    if models.only_errors(dir, &patterns)? {
        flags.push("all_model_calls_failed".to_string());
    }
    Ok(Summary {
        models,
        schema: SCHEMA,
        run_id,
        agent,
        task,
        exit_code,
        duration_ms,
        process_count: pids.len() as u64,
        cpu_ms,
        peak_memory,
        io_bytes,
        flags,
    })
}

fn resolve_added(stored: &[String], extra: &[String]) -> Vec<String> {
    let mut out = stored.to_vec();
    for pattern in extra {
        let pattern = pattern.trim();
        if pattern.is_empty() || out.iter().any(|p| p.eq_ignore_ascii_case(pattern)) {
            continue;
        }
        out.push(pattern.to_string());
    }
    out
}

pub(super) fn output_is_only_errors(dir: &Path, patterns: &[String]) -> io::Result<bool> {
    let events = read_events(&dir.join("actions.jsonl"))?;
    ModelTotals::from_events(&events).only_errors(dir, patterns)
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

fn read_events(path: &Path) -> io::Result<Vec<Value>> {
    let file = File::open(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no actions.jsonl in {}", path.display()),
            )
        } else {
            e
        }
    })?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if out.len() >= MAX_EVENTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "actions.jsonl exceeds the event cap",
            ));
        }
        if buf.len() > MAX_LINE {
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(value) = parse_json(line) {
            out.push(value);
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Null,
    Bool(bool),
    Number(i128),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

impl Value {
    pub(super) fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Number(n) if *n >= 0 && *n <= i128::from(u64::MAX) => Some(*n as u64),
            _ => None,
        }
    }
    pub(super) fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Number(n) if *n >= i128::from(i64::MIN) && *n <= i128::from(i64::MAX) => {
                Some(*n as i64)
            }
            _ => None,
        }
    }
}

pub(super) fn parse_json(input: &str) -> Option<Value> {
    let mut parser = Parser {
        s: input.as_bytes(),
        i: 0,
        depth: 0,
    };
    let value = parser.parse_value()?;
    parser.skip();
    if parser.i != parser.s.len() {
        return None;
    }
    Some(value)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    depth: u32,
}

impl<'a> Parser<'a> {
    fn parse_value(&mut self) -> Option<Value> {
        self.skip();
        match self.peek()? {
            b'n' => self.literal(b"null").then_some(Value::Null),
            b't' => self.literal(b"true").then_some(Value::Bool(true)),
            b'f' => self.literal(b"false").then_some(Value::Bool(false)),
            b'"' => self.string().map(Value::String),
            b'[' => self.array(),
            b'{' => self.object(),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn array(&mut self) -> Option<Value> {
        self.bump(b'[')?;
        self.enter()?;
        let mut items = Vec::new();
        self.skip();
        if self.peek() == Some(b']') {
            self.i += 1;
            self.depth -= 1;
            return Some(Value::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip();
            match self.peek()? {
                b']' => {
                    self.i += 1;
                    self.depth -= 1;
                    return Some(Value::Array(items));
                }
                b',' => self.i += 1,
                _ => return None,
            }
        }
    }

    fn object(&mut self) -> Option<Value> {
        self.bump(b'{')?;
        self.enter()?;
        let mut map = BTreeMap::new();
        self.skip();
        if self.peek() == Some(b'}') {
            self.i += 1;
            self.depth -= 1;
            return Some(Value::Object(map));
        }
        loop {
            self.skip();
            let key = self.string()?;
            self.skip();
            self.bump(b':')?;
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip();
            match self.peek()? {
                b'}' => {
                    self.i += 1;
                    self.depth -= 1;
                    return Some(Value::Object(map));
                }
                b',' => self.i += 1,
                _ => return None,
            }
        }
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        if self.peek() == Some(b'0') {
            self.i += 1;
        } else if matches!(self.peek(), Some(b'1'..=b'9')) {
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        } else {
            return None;
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return None;
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        Some(Value::Number(text.parse().ok()?))
    }

    fn string(&mut self) -> Option<String> {
        self.bump(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.i += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = self.peek()?;
                    self.i += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.i + 4 > self.s.len() {
                                return None;
                            }
                            let hex = std::str::from_utf8(&self.s[self.i..self.i + 4]).ok()?;
                            let code = u32::from_str_radix(hex, 16).ok()?;
                            out.push(char::from_u32(code)?);
                            self.i += 4;
                        }
                        _ => return None,
                    }
                }
                0..=31 => return None,
                32..=127 => out.push(b as char),
                _ => {
                    let n = match b {
                        0xc2..=0xdf => 2,
                        0xe0..=0xef => 3,
                        _ => 4,
                    };
                    let end = self.i - 1 + n;
                    out.push_str(std::str::from_utf8(self.s.get(self.i - 1..end)?).ok()?);
                    self.i = end;
                }
            }
        }
        None
    }

    fn literal(&mut self, word: &[u8]) -> bool {
        if self.s[self.i..].starts_with(word) {
            self.i += word.len();
            true
        } else {
            false
        }
    }

    fn bump(&mut self, expected: u8) -> Option<()> {
        if self.peek() == Some(expected) {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }

    fn enter(&mut self) -> Option<()> {
        if self.depth >= 8 {
            return None;
        }
        self.depth += 1;
        Some(())
    }

    fn skip(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fixture(name: &str, output: &str) -> (Vec<serde_json::Value>, serde_json::Value) {
        let dir = std::env::temp_dir().join(format!("aeon-{name}-{}", std::process::id()));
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
            .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
            .filter(|e| e["type"] == "model_call")
            .collect();
        let summary = summarize(&dir, &[]).unwrap();
        assert_eq!(
            output_is_only_errors(&dir, &[]).unwrap(),
            !summary.flags.is_empty()
        );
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
        assert_eq!(s["flags"], serde_json::json!([]));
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
        assert_eq!(s["flags"], serde_json::json!(["all_model_calls_failed"]));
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
            assert_eq!(s["flags"], serde_json::json!([]));
        }
    }

    #[test]
    fn model_call_events_override_output_patterns() {
        let dir = std::env::temp_dir().join(format!("aeon-calls-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("actions.jsonl");
        fs::write(dir.join("stdout.log"), "starting up\n").unwrap();
        fs::write(
            &path,
            r#"{"type":"model_call","status":"failed","tokens_in":3,"tokens_out":0}"#,
        )
        .unwrap();
        let read = || {
            serde_json::from_str::<serde_json::Value>(&summarize(&dir, &[]).unwrap().to_json())
                .unwrap()
        };
        assert_eq!(
            read()["flags"],
            serde_json::json!(["all_model_calls_failed"])
        );
        fs::write(dir.join("stdout.log"), "API error\n").unwrap();
        let mut file = File::options().append(true).open(path).unwrap();
        writeln!(
            file,
            "\n{{\"type\":\"model_call\",\"status\":\"success\",\"tokens_in\":5,\"tokens_out\":7}}"
        )
        .unwrap();
        let summary = read();
        assert_eq!(summary["flags"], serde_json::json!([]));
        let totals = &summary["totals"];
        assert_eq!(totals["model_calls"], 2);
        assert_eq!(totals["failed_model_calls"], 1);
        assert_eq!(totals["tokens_in"], 8);
        assert_eq!(totals["tokens_out"], 7);
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn civil_time_covers_epoch_and_a_known_date() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let known = UNIX_EPOCH + Duration::from_secs(1_609_459_200);
        assert_eq!(timestamp(known), "2021-01-01T00:00:00.000Z");
    }

    #[test]
    fn escape_round_trips_controls() {
        let raw = "a\"b\\c\n\u{0001}";
        let encoded = escape(raw);
        let parsed = parse_json(&encoded).unwrap();
        assert_eq!(parsed, Value::String(raw.to_string()));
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
        let dir = std::env::temp_dir().join(format!("aeon-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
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
        let _ = fs::remove_dir_all(&dir);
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
    fn timestamp_formats_epoch_and_next_day() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            timestamp(UNIX_EPOCH + Duration::from_secs(86_400 + 1)),
            "1970-01-02T00:00:01.000Z"
        );
    }

    #[test]
    fn resolve_patterns_adds_extras_to_defaults() {
        assert_eq!(resolve_patterns(&[]), default_patterns());

        let resolved = resolve_patterns(&["x".to_string()]);
        assert_eq!(resolved.len(), default_patterns().len() + 1);
        assert_eq!(resolved.last(), Some(&"x".to_string()));
    }
}
